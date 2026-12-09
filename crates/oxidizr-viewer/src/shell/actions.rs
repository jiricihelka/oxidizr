//! The eframe shell's action legs: the editing-command funnel and
//! history, workspace save/export, the source-watch reload cycle, the
//! layout runs + layout window and the icon-atlas upload. The App wiring
//! in the parent fires them; every geometry mutation lands in
//! `edit_current_view` (editor rule).

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use crate::{commands, export, icons, layout, paint, reload, scene};
use eframe::egui;
use oxidizr_api::{ApiOptions, Input, Opened};
use oxidizr_core::Id as ModelId;
use oxidizr_core::Workspace;
use oxidizr_core::views::{AutomaticLayout, RankDirection, View};

use super::widgets::{direction_label, summarize_log};
use super::{Viewer, newest_by_mtime};

/// The status-bar line every model op shows when the source is not a
/// plain `.json` (the DSL text is never rewritten, so its workspace
/// stays model read-only — gate: [`commands::model_editing_allowed`]).
const MODEL_BLOCKED: &str =
    "model editing needs a plain .json source — the DSL file is never rewritten";

impl Viewer {
    /// Run one editing command on the current view: apply through the
    /// SESSION history (the step carries the view), mark the view
    /// dirty, repaint. EVERY geometry mutation in the shell lands here
    /// (editor rule).
    pub(super) fn edit_current_view(&mut self, command: commands::Command) {
        let view_key = self.view_key.clone().unwrap_or_default();
        self.history
            .run_geometry(&mut self.overlays, &view_key, command);
        self.dirty.insert(view_key);
        self.rebuild_scene();
    }

    /// Whether the open workspace may be MODEL-edited: a plain `.json`
    /// source with no DSL sibling (gate: [`commands::model_editing_allowed`]).
    /// Blocked affordances do not appear: no port dots, and Del on an
    /// edge lands on the status note instead of a delete.
    pub(super) fn can_edit_model(&self) -> bool {
        self.workspace.is_some() && commands::model_editing_allowed(&self.display)
    }

    /// Run one headless MODEL factory and land its result as ONE
    /// undoable step on the session stack (the model twin of
    /// [`Self::edit_current_view`]): gate first (a blocked source only
    /// sees [`MODEL_BLOCKED`]), then apply through [`commands::History::run_model`],
    /// set `model_dirty` (the save rule follows it), repaint. A created
    /// edge LANDS SELECTED — the route kit is on it immediately. A
    /// `None` command (guard refused, nothing changes) leaves the scene
    /// untouched and says nothing (the callers explain refusals).
    pub(super) fn run_model_edit(
        &mut self,
        make: impl FnOnce(
            &Workspace,
            &HashMap<String, commands::LayoutOverlay>,
        ) -> Option<commands::ModelCommand>,
    ) -> bool {
        self.model_note = None;
        if !self.can_edit_model() {
            self.model_note = Some(MODEL_BLOCKED.to_owned());
            return false;
        }
        let command = match (&self.workspace, &self.overlays) {
            (Some(workspace), overlays) => make(workspace, overlays),
            (None, _) => None,
        };
        let Some(command) = command else {
            return false;
        };
        let created = match &command {
            commands::ModelCommand::CreateRelationship { relationship } => {
                Some(relationship.id.clone())
            }
            _ => None,
        };
        if let Some(workspace) = &mut self.workspace {
            self.history
                .run_model(workspace, &mut self.overlays, command);
        }
        self.model_dirty = true;
        if let Some(id) = created {
            self.selection = Some(paint::Selection::Edge(id));
            self.grabbed = None;
        }
        self.rebuild_scene();
        true
    }

    /// Delete: remove the selected relationship from the model
    /// (row + efferent list + every view row + overlay routes — the
    /// factory's snapshot makes Ctrl+Z restore every position). A
    /// blocked source only sees the status note; the selection and any
    /// waypoint grab die with the edge.
    pub(super) fn delete_selected_edge(&mut self) {
        let Some(paint::Selection::Edge(id)) = self.selection.clone() else {
            return;
        };
        let done = self.run_model_edit(move |workspace, overlays| {
            commands::delete_relationship(workspace, overlays, &id)
        });
        if done {
            self.selection = None;
            self.grabbed = None;
        }
    }

    /// Save every dirty view's overlay into the workspace's stored
    /// geometry and write the JSON: the target comes from
    /// [`commands::save_target`] (opened `.json` in place, `<stem>.json`
    /// sidecar for DSL sources — the DSL text is never rewritten,
    ///), the bytes from the SHARED `oxidizr_json` writer through
    /// [`commands::write_workspace`] (temp+rename, posture). The
    /// current view being FILTERED blocks a GEOMETRY-only save: a
    /// filtered view has no content of its own, its base view owns the
    /// layout (a silent save there would write the wrong geometry or
    /// nothing) — a MODEL edit is view-independent, so a save carrying
    /// one goes through from any view. A failed
    /// write keeps `dirty` — the note explains, the edit survives.
    pub(super) fn save_workspace(&mut self) {
        self.save_note = None;
        let Some(workspace) = &self.workspace else {
            self.save_note = Some("nothing to save — open a workspace first".to_owned());
            return;
        };
        if !self.model_dirty && self.current_view_filtered() {
            self.save_note =
                Some("save blocked: a filtered view has no layout of its own".to_owned());
            return;
        }
        let Some(target) = commands::save_target(&self.display) else {
            self.save_note = Some("save blocked: stdin has no file to write".to_owned());
            return;
        };
        let keys: Vec<String> = self
            .dirty
            .iter()
            .filter(|key| self.overlays.contains_key(key.as_str()))
            .cloned()
            .collect();
        if keys.is_empty() && !self.model_dirty {
            self.save_note = Some("nothing to save — no edits".to_owned());
            return;
        }
        let mut applied = workspace.clone();
        for key in &keys {
            let Some(overlay) = self.overlays.get(key) else {
                continue;
            };
            //: a view that opened un-laid-out DISPLAYS engine
            // geometry — save persists what the user saw: seed the ids
            // the overlay does not cover with that geometry, so the
            // written JSON renders exactly like the screen did.
            let seeded = layout::seed_overlay(workspace, key, overlay);
            applied = commands::apply_overlay(&applied, key, seeded.as_ref().unwrap_or(overlay));
        }
        match commands::write_workspace(&target, &applied) {
            Ok(()) => {
                self.dirty.clear();
                self.model_dirty = false;
                self.save_note = Some(format!("saved {}", target.display()));
                // Re-baseline the reload watch on the bytes we just
                // wrote (and adopt the sidecar the save may have
                // created): the rename events our save fired hash-match
                // against the fresh baseline, so saving never
                // self-triggers a reload .
                self.restart_watch();
            }
            Err(error) => self.save_note = Some(error.to_string()),
        }
    }

    ///: export the CURRENT view as `<stem>.svg` + `<stem>.png`
    /// beside the save target (the `export.jspf` analogue) — the scene
    /// exactly as painted plus the key band; the selection is never
    /// exported. Writes are atomic (the temp+rename: neither file
    /// name is in the watch set, so exporting cannot self-trigger a
    /// reload). Dialog-free (V8 posture): success/blocked/failed rides
    /// the status note.
    pub(super) fn export_files(&mut self) {
        self.save_note = None;
        let Some(base) = commands::save_target(&self.display) else {
            self.save_note = Some("export blocked: stdin has no file to write".to_owned());
            return;
        };
        let Some(ctx) = self.repaint_ctx.clone() else {
            return;
        };
        let rendered = self.scene.as_ref().map(|scene| {
            ctx.fonts_mut(|fonts| {
                let composed = export::compose(scene, fonts);
                let svg = export::shapes_to_svg(&composed.shapes, composed.size);
                export::svg_to_png(&svg).map(|png| (svg, png))
            })
        });
        let rendered = match rendered {
            Some(Ok(rendered)) => rendered,
            Some(Err(error)) => {
                self.save_note = Some(format!("export failed: {error}"));
                return;
            }
            None => {
                self.save_note = Some("export blocked: no view is shown".to_owned());
                return;
            }
        };
        let svg_path = base.with_extension("svg");
        let png_path = base.with_extension("png");
        let written = commands::write_atomic(&svg_path, rendered.0.as_bytes())
            .and_then(|()| commands::write_atomic(&png_path, &rendered.1));
        match written {
            Ok(()) => {
                self.save_note = Some(format!(
                    "exported {} + {}",
                    svg_path.display(),
                    png_path.display()
                ));
            }
            Err(error) => self.save_note = Some(format!("export failed: {error}")),
        }
    }

    /// Whether the CURRENT view is a `FilteredView` (no content slot —
    /// the save guard).
    fn current_view_filtered(&self) -> bool {
        self.view_key.as_deref().is_some_and(|key| {
            self.workspace.as_ref().is_some_and(|workspace| {
                workspace
                    .views
                    .all_views()
                    .iter()
                    .any(|view| view.key() == key && matches!(view, View::Filtered(_)))
            })
        })
    }

    /// The reload watch closure: the display file, the
    /// sidecar once one EXISTS (the save may have created it),
    /// and the DSL `!include` set. stdin has no files. The driver
    /// canonicalizes and filters parent-dir events to exactly these
    /// paths, so the `.{pid}.tmp` siblings our saves churn can never
    /// match.
    fn watch_set(&self) -> Vec<PathBuf> {
        if self.display == "-" {
            return Vec::new();
        }
        let display = PathBuf::from(&self.display);
        let mut set = vec![display.clone()];
        if let Some(sidecar) = commands::save_target(&self.display)
            && sidecar != display
            && sidecar.exists()
        {
            set.push(sidecar);
        }
        // The source DSL of an opened sidecar stays watched:
        // text edits must reach the window even while the sidecar is
        // the display.
        set.extend(commands::companion_dsl(&self.display));
        set.extend(self.includes.iter().map(PathBuf::from));
        set
    }

    /// Which file a reload re-opens: the NEWEST of display,
    /// sidecar and companion DSL — "sidecar preferred": once a save
    /// wrote the sidecar it holds the freshest model AND layout, so it
    /// wins until the source DSL is edited again. Ties keep the
    /// display (a reload re-reads what it already shows).
    fn reload_source(&self) -> PathBuf {
        let display = PathBuf::from(&self.display);
        let mut candidates = vec![display.clone()];
        if let Some(sidecar) = commands::save_target(&self.display)
            && sidecar != display
        {
            candidates.push(sidecar);
        }
        candidates.extend(commands::companion_dsl(&self.display));
        newest_by_mtime(&candidates).unwrap_or(display)
    }

    /// (Re-)arm the reload watch on the current source set: RESET the
    /// live driver (re-baseline — the bytes a save just wrote are
    /// truth and the rename events they fired hash-match, so no
    /// self-triggered reload), or build a fresh one (an adopt
    /// dropped the old, taking its dir watches with it). Failure
    /// degrades to "no reload for this open", never worse.
    pub(super) fn restart_watch(&mut self) {
        let Some(ctx) = self.repaint_ctx.clone() else {
            return; // before the first frame: the frame guard retries
        };
        let set = self.watch_set();
        if set.is_empty() {
            self.reload = None;
            return;
        }
        if let Some(driver) = &self.reload {
            driver.reset(&set);
            return;
        }
        let wake: reload::Wake = Arc::new(move || ctx.request_repaint());
        match reload::ReloadDriver::watch(&set, wake) {
            Ok(driver) => self.reload = Some(driver),
            Err(error) => {
                self.reload_disabled = true;
                self.reload_note = Some(format!("reload watch failed: {error}"));
            }
        }
    }

    /// Live reload: re-open the display file, fold the session
    /// overlays into the layout side and remap through the SHARED
    /// `oxidizr-api::reconcile` engine. Surviving views keep their
    /// on-screen geometry — overlays re-key onto the new ids from the
    /// report's remap lists (uncontested pairs only: ambiguous ids are
    /// NEVER guessed, so their entries drop, R-3). Histories reset (a
    /// command's `from` values name pre-reload ids), `dirty` clears
    /// (the geometry lands baked into the reconciled workspace). A
    /// failed reparse keeps the last-good workspace on screen: the
    /// driver's hashes already advanced with the change, so the note
    /// tells the story and the window stays open (no retry storm).
    pub(super) fn reload_from_disk(&mut self) {
        let source = self.reload_source();
        let opened = match oxidizr_api::open(&Input::File(source), &ApiOptions::default()) {
            Ok(opened) => opened,
            Err(outcome) => {
                self.reload_note = Some(format!(
                    "reload failed — last-good kept: {}",
                    summarize_log(&outcome.log, "open failed")
                ));
                return;
            }
        };
        // The CURRENT on-screen layout is reconcile's layout side:
        // stored geometry plus every session overlay.
        let Some(current) = self.workspace.clone() else {
            return;
        };
        let mut layout = current;
        for (key, overlay) in &self.overlays {
            layout = commands::apply_overlay(&layout, key, overlay);
        }
        let (reconciled, report) = oxidizr_api::reconcile::reconcile(&layout, &opened.workspace);
        // Re-key the overlays onto the new ids. Element and
        // relationship id spaces OVERLAP (both mint "1", "2", …), so
        // each kind looks up in its OWN list; views that died take
        // their overlays with them.
        let view_keys: BTreeSet<&str> = opened
            .workspace
            .views
            .all_views()
            .iter()
            .map(|view| view.key())
            .collect();
        let remap = |pairs: &[(ModelId, ModelId)], old: &ModelId| {
            pairs
                .binary_search_by(|(from, _)| from.cmp(old))
                .ok()
                .map(|index| pairs[index].1.clone())
        };
        let mut restored: HashMap<String, commands::LayoutOverlay> = HashMap::new();
        for (key, overlay) in &self.overlays {
            if !view_keys.contains(key.as_str()) {
                continue;
            }
            let mut next = commands::LayoutOverlay::for_view(&overlay.view_key);
            for (old, at) in &overlay.elements {
                if let Some(new) = remap(&report.remapped_elements, old) {
                    next.elements.insert(new, *at);
                }
            }
            for (old, points) in &overlay.relationships {
                if let Some(new) = remap(&report.remapped_relationships, old) {
                    next.relationships.insert(new, points.clone());
                }
            }
            next.dimensions = overlay.dimensions;
            restored.insert(key.clone(), next);
        }
        let note = format!(
            "reloaded — {} · {} ambiguous",
            report.summary(),
            report.ambiguous.len()
        );
        // a reload keeps the user's view — adopt
        // otherwise falls back to the FIRST view (pending_view is empty
        // after startup), which would strand the remembered camera of
        // the view actually on screen.
        self.pending_view = self.view_key.clone();
        self.adopt(Opened {
            workspace: reconciled,
            ..opened
        });
        self.overlays = restored;
        self.rebuild_scene();
        self.reload_note = Some(note);
    }

    /// Undo/redo one SESSION step (Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y). The
    /// step carries what it moved: a geometry step names its view (that
    /// view is marked dirty), a MODEL step repaints every view (the
    /// scene shows the model; the save rule follows with the canvas
    /// model ops). Undoing can move a view the user has switched away
    /// from — the dirty dots in the view list tell the rest.
    pub(super) fn step_history(&mut self, forward: bool) {
        let Some(workspace) = self.workspace.as_mut() else {
            return;
        };
        let moved = if forward {
            self.history.redo(workspace, &mut self.overlays)
        } else {
            self.history.undo(workspace, &mut self.overlays)
        };
        match moved {
            Some(commands::Stepped::Geometry(view_key)) => {
                self.dirty.insert(view_key);
                self.rebuild_scene();
            }
            Some(commands::Stepped::Model) => {
                // Stepping the model (forward or back) re-diverges it
                // from the file: the save is owed either way.
                self.model_dirty = true;
                self.rebuild_scene();
            }
            None => {}
        }
    }

    /// One headless engine run over the current scene:
    /// [`layout::apply_pinned`] plus [`commands::apply_layout`] — the
    /// result lands as ONE undoable command (positions + routes revert
    /// together), then a refit. The session overlay's element entries
    /// ARE the pins (they hold exactly; a non-empty pin map switches
    /// the run to the built-in engine, whose coordinate pass clamps
    /// them). `ignore_pins` is the dialog's escape hatch: the chosen
    /// engine lays out everything fresh. A failing engine keeps the
    /// previous geometry and lands in [`Self::layout_error`] — errors
    /// as values (P3 charter).
    fn run_layout(&mut self, params: AutomaticLayout, ignore_pins: bool) {
        let overlay = self.overlay_for().clone();
        let applied = self.scene.as_ref().map(|scene| {
            if ignore_pins {
                layout::apply_with(self.layout_engine, scene, &params)
            } else {
                layout::apply_pinned(self.layout_engine, scene, &params, &overlay.elements)
            }
        });
        match applied {
            Some(Ok(overrides)) => {
                self.layout_error = None;
                let command = self
                    .scene
                    .as_ref()
                    .and_then(|scene| commands::apply_layout(scene, &overlay, &overrides));
                if let Some(command) = command {
                    self.edit_current_view(command);
                    self.latches.needs_fit = true;
                }
            }
            Some(Err(error)) => self.layout_error = Some(error.to_string()),
            None => {}
        }
    }

    /// Run one headless editing factory against the current scene and
    /// overlay and land its result as ONE undoable edit; a
    /// `None` command (nothing moves) is silently ignored.
    // The factory signature IS the seam between the dialog buttons and
    // the `commands` factories — factoring it out would only name it.
    #[allow(clippy::type_complexity)]
    fn run_edit(
        &mut self,
        make: impl FnOnce(&scene::Scene, &commands::LayoutOverlay) -> Option<commands::Command>,
    ) {
        let overlay = self.overlay_for().clone();
        let command = self.scene.as_ref().and_then(|scene| make(scene, &overlay));
        if let Some(command) = command {
            self.edit_current_view(command);
        }
    }

    /// The the official UI editor's parity row for the layout dialog
    ///: align/distribute cues for a multi-select, plus the
    /// footer's two magnet buttons — bring-back and remove-all-vertices.
    /// Every button runs its `commands` factory through [`Self::run_edit`]
    /// (session overlay only, one undoable step each).
    fn editing_buttons(&mut self, ui: &mut egui::Ui) {
        let ids: Vec<ModelId> = match &self.selection {
            Some(paint::Selection::Items(ids)) => ids.clone(),
            _ => Vec::new(),
        };
        ui.horizontal(|ui| {
            ui.label("Align:");
            for (label, tip, edge) in [
                ("L", "common left edges", commands::AlignEdge::Left),
                (
                    "Cx",
                    "common vertical centres",
                    commands::AlignEdge::CenterX,
                ),
                ("R", "common right edges", commands::AlignEdge::Right),
                ("T", "common top edges", commands::AlignEdge::Top),
                (
                    "Cy",
                    "common horizontal centres",
                    commands::AlignEdge::CenterY,
                ),
                ("B", "common bottom edges", commands::AlignEdge::Bottom),
            ] {
                let enabled = ids.len() >= 2;
                if ui
                    .add_enabled(enabled, egui::Button::new(label))
                    .on_hover_text(tip)
                    .on_disabled_hover_text("select at least two boxes")
                    .clicked()
                {
                    let ids = ids.clone();
                    self.run_edit(move |scene, overlay| {
                        commands::align(scene, overlay, &ids, edge)
                    });
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("Space:");
            for (label, tip, axis) in [
                ("↔", "even horizontal gaps", commands::Axis::Horizontal),
                ("↕", "even vertical gaps", commands::Axis::Vertical),
            ] {
                let enabled = ids.len() >= 3;
                if ui
                    .add_enabled(enabled, egui::Button::new(label))
                    .on_hover_text(tip)
                    .on_disabled_hover_text("select at least three boxes")
                    .clicked()
                {
                    let ids = ids.clone();
                    self.run_edit(move |scene, overlay| {
                        commands::distribute(scene, overlay, &ids, axis)
                    });
                }
            }
            if ui
                .button("Centre")
                .on_hover_text("centre the selection in the view")
                .clicked()
            {
                let ids = ids.clone();
                self.run_edit(move |scene, overlay| commands::centre_view(scene, overlay, &ids));
            }
        });
        ui.horizontal(|ui| {
            if ui
                .button("Bring back")
                .on_hover_text(
                    "pull off-canvas elements onto the visible page (official UI: magnet)",
                )
                .clicked()
            {
                let page = self.canvas_page();
                self.run_edit(move |scene, overlay| {
                    page.and_then(|page| commands::bring_back(scene, overlay, page))
                });
            }
            if ui
                .button("Remove vertices")
                .on_hover_text(
                    "straighten every routed relationship (official UI: remove all vertices)",
                )
                .clicked()
            {
                self.run_edit(commands::remove_all_vertices);
            }
        });
    }

    /// The visible canvas as a WORLD rect — the "page" the official UI’s
    /// bring-back button pulls off-canvas boxes onto .
    fn canvas_page(&self) -> Option<scene::Rect> {
        let rect = self.last_rect?;
        let min = self
            .viewport
            .screen_to_world((f64::from(rect.min.x), f64::from(rect.min.y)));
        let max = self
            .viewport
            .screen_to_world((f64::from(rect.max.x), f64::from(rect.max.y)));
        Some(scene::Rect {
            x: min.0,
            y: min.1,
            width: max.0 - min.0,
            height: max.1 - min.1,
        })
    }

    /// The auto-layout dialog — mirrors the official layout dialog
    /// (direction, rank/node/edge separation, route vertices). `Apply`
    /// runs the engine on the CURRENT scene; `Reset` drops the session
    /// geometry. Parameters are PER VIEW: they re-seed with the view
    /// (the stored `automaticLayout` first, then the per-view cache,
    /// then the legacy entry, then the defaults) and persist in the
    /// viewer cache; "Remember in view" writes the five standard
    /// fields back into the STORED view — one undoable model step
    /// through the same gate every other model edit rides.
    #[allow(clippy::too_many_lines)] // the dialog: one flat block per visible row
    pub(super) fn layout_window(&mut self, ctx: &egui::Context) {
        if !self.toggles.layout {
            return;
        }
        let mut open = true;
        egui::Window::new("Automatic layout")
            .open(&mut open)
            .resizable(false)
            .default_pos([420.0, 120.0])
            .show(ctx, |ui| {
                let mut params = self.layout_params;
                let engines = layout::Engine::available();
                if engines.len() > 1 {
                    // The choice appears exactly when a second engine
                    // CAN run (compiled feature; graphviz additionally
                    // needs $OXIDZR_DOT_BIN).
                    ui.horizontal(|ui| {
                        ui.label("Engine:");
                        egui::ComboBox::from_id_salt("layout-engine")
                            .selected_text(self.layout_engine.label())
                            .show_ui(ui, |ui| {
                                for engine in engines {
                                    ui.selectable_value(
                                        &mut self.layout_engine,
                                        engine,
                                        engine.label(),
                                    );
                                }
                            });
                    });
                }
                ui.horizontal(|ui| {
                    ui.label("Direction:");
                    egui::ComboBox::from_id_salt("layout-direction")
                        .selected_text(direction_label(params.rank_direction))
                        .show_ui(ui, |ui| {
                            for direction in [
                                RankDirection::TopBottom,
                                RankDirection::BottomTop,
                                RankDirection::LeftRight,
                                RankDirection::RightLeft,
                            ] {
                                ui.selectable_value(
                                    &mut params.rank_direction,
                                    Some(direction),
                                    direction_label(Some(direction)),
                                );
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("Rank sep:");
                    integer_drag(ui, "rank", &mut params.rank_separation);
                    ui.label("Node sep:");
                    integer_drag(ui, "node", &mut params.node_separation);
                    ui.label("Edge sep:");
                    integer_drag(ui, "edge", &mut params.edge_separation);
                });
                ui.checkbox(&mut params.vertices, "Route vertices").on_hover_text(
                    "checked: the engine routes the arrows too, adding \
                     bend points so they avoid the boxes; unchecked: \
                     only the boxes are placed and the arrows stay \
                     straight",
                );
                //: Edits land in the SESSION dialog state AT ONCE: the
                // next frame re-reads `self.layout_params`, so without this
                // write-back every edit is undone by the re-seed — and for
                // the `DragValue`s the re-seed also invalidates their edit
                // buffer (value mismatch), so a typed DIGIT vanished
                // keystroke by keystroke while a non-digit (no parse, no
                // update, no mismatch) sat in the field: the reported
                // "anything but numbers" (issue #3). Apply and "Remember in
                // view" below stay the moments that RUN the engine and
                // PERSIST to the per-view cache / the stored view.
                self.layout_params = params;
                // Pins are the session overlay's element positions; a
                // pinned run holds them exactly and can only run on
                // the built-in engine (its coordinate pass is the one
                // that clamps), so the dialog says so.
                let pins = self.pinned_ids();
                if !pins.is_empty() {
                    ui.separator();
                    let engine_switches = self.layout_engine != layout::Engine::Layered;
                    ui.label(format!(
                        "{} pinned — Apply holds the pinned boxes exactly.",
                        pins.len()
                    ));
                    ui.weak(if engine_switches {
                        "Shift-click a box to toggle a pin; a pinned run runs on the built-in engine."
                    } else {
                        "Shift-click a box to toggle a pin."
                    });
                }
                ui.horizontal(|ui| {
                    if ui.button("Apply").clicked() {
                        self.cache_layout_params(params);
                        self.run_layout(params, false);
                    }
                    if !pins.is_empty() && ui.button("Apply (ignore pins)").clicked() {
                        self.cache_layout_params(params);
                        self.run_layout(params, true);
                    }
                    if ui.button("Reset").clicked() {
                        let command = commands::clear_view(self.overlay_for());
                        self.edit_current_view(command);
                        self.layout_error = None;
                    }
                });
                ui.horizontal(|ui| {
                    self.remember_in_view_row(ui, params);
                });
                ui.separator();
                self.editing_buttons(ui);
                if let Some(error) = &self.layout_error {
                    ui.colored_label(egui::Color32::DARK_RED, error);
                }
                ui.weak("Session geometry — not saved to the workspace.");
            });
        self.toggles.layout = open;
    }

    /// The "Remember in view" row — the dialog state written into the
    /// STORED view as ONE undoable model step through the same gate
    /// every other model edit rides: a DSL source, a stdin source or
    /// a `.json` with a DSL sibling keeps the button disabled, with
    /// the reason on hover. A run whose fields already match the
    /// block produces no command, hence no step.
    fn remember_in_view_row(&mut self, ui: &mut egui::Ui, params: AutomaticLayout) {
        let view = self.view_key.clone();
        let response = ui.add_enabled(
            view.is_some() && self.can_edit_model(),
            egui::Button::new("Remember in view"),
        );
        let response = if view.is_none() {
            response.on_disabled_hover_text("open a view first")
        } else {
            response.on_disabled_hover_text(MODEL_BLOCKED)
        };
        if response.clicked()
            && let Some(key) = view
        {
            self.cache_layout_params(params);
            self.run_model_edit(move |workspace, _overlays| {
                commands::set_automatic_layout(workspace, &key, Some(params))
            });
        }
        ui.weak("stores the five fields in the view");
    }

    /// Rebuild the icon atlas when the scene changed: rasterize
    /// headlessly with [`icons::build_atlas`], re-upload the single
    /// texture only when its pixels actually changed, and remap the
    /// per-icon uv rects (inset half a pixel against LINEAR bleed).
    /// Failures land in [`Self::icon_errors`] — the canvas keeps the
    /// dashed placeholder for exactly those icons.
    #[allow(clippy::cast_precision_loss)]
    // Atlas caps are 1024×2048 px — every u32 here is exactly f32.
    pub(super) fn sync_icons(&mut self, ctx: &egui::Context) {
        if !self.latches.icons_dirty {
            return;
        }
        self.latches.icons_dirty = false;
        self.icon_uv.clear();
        self.icon_errors.clear();
        let scheme = icons::scheme_code(self.scheme);
        let keys: BTreeSet<icons::IconKey> = self
            .scene
            .iter()
            .flat_map(|scene| scene.items.iter())
            .filter_map(|item| item.icon.clone())
            .map(|icon| icons::IconKey {
                icon,
                size: icons::ICON_RASTER_PX,
                scheme,
            })
            .collect();
        if keys.is_empty() {
            return;
        }
        let atlas = icons::build_atlas(keys, self.base_dir.as_deref());
        atlas.errors.clone_into(&mut self.icon_errors);
        if atlas.width > 0 && (self.icon_texture.is_none() || self.icon_pixels != atlas.pixels) {
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [
                    usize::try_from(atlas.width).unwrap_or(0),
                    usize::try_from(atlas.height).unwrap_or(0),
                ],
                &atlas.pixels,
            );
            self.icon_texture =
                Some(ctx.load_texture("oxidizr-icons", image, egui::TextureOptions::LINEAR));
            self.icon_pixels.clone_from(&atlas.pixels);
        }
        let (w, h) = (atlas.width as f32, atlas.height as f32);
        for (key, entry) in &atlas.entries {
            if entry.width == 0 || entry.height == 0 || w == 0.0 || h == 0.0 {
                continue;
            }
            self.icon_uv.insert(
                key.icon.clone(),
                egui::Rect::from_min_max(
                    egui::pos2((entry.x as f32 + 0.5) / w, (entry.y as f32 + 0.5) / h),
                    egui::pos2(
                        ((entry.x + entry.width) as f32 - 0.5) / w,
                        ((entry.y + entry.height) as f32 - 0.5) / h,
                    ),
                ),
            );
        }
    }
}

/// The layout dialog's count fields: a `DragValue` (drag + click to edit,
/// clamped to 0-1000) whose text-edit phase accepts DIGITS ONLY — the
/// issue #3 ask that any other character be forbidden. egui's `TextEdit`
/// consumes the text events DURING its own pass, so the raw stream is
/// filtered BEFORE the widget, gated on the PREVIOUS frame's focus (a
/// field clicked into this frame has no keystroke to lose yet; the flag
/// rides `ui.data` under a global `salt`-keyed id). Paste is egui's own
/// event — filtering typed text alone would let `-abc` walk straight in.
/// Backspace/arrows/Tab and the drag itself flow through untouched.
fn integer_drag(ui: &mut egui::Ui, salt: &str, value: &mut i32) -> egui::Response {
    let editing = egui::Id::unique(("integer-drag", salt));
    if ui
        .data(|data| data.get_temp::<bool>(editing))
        .unwrap_or(false)
    {
        ui.input_mut(|input| input.events.retain(accepts_integer_edit));
    }
    let response = ui.add(egui::DragValue::new(value).range(0..=1000));
    // Read the focus OUTSIDE the data lock: Response::has_focus reaches
    // for the context too, and egui's context lock is not re-entrant
    // (the nested write deadlocks — paid in this test's first run).
    let focused = response.has_focus();
    ui.data_mut(|data| data.insert_temp(editing, focused));
    response
}

/// The gate [`integer_drag`] applies to the raw event stream: typed text
/// must be all ASCII digits (no sign, no decimal point — the value is a
/// count), a paste must be all digits too (empty passes: it changes
/// nothing), and every other event — keys, modifiers, pointer — flows
/// through untouched.
fn accepts_integer_edit(event: &egui::Event) -> bool {
    match event {
        egui::Event::Text(text) | egui::Event::Paste(text) => {
            text.chars().all(|c| c.is_ascii_digit())
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::{accepts_integer_edit, integer_drag};
    use eframe::egui;
    use std::cell::Cell;

    #[test]
    fn integer_edit_takes_digits_and_refuses_the_rest() {
        let typed = |s: &str| egui::Event::Text(s.to_string());
        assert!(accepts_integer_edit(&typed("4")));
        assert!(accepts_integer_edit(&typed("1000")));
        // The empty Text event (IME dead keys) changes nothing: passes.
        assert!(accepts_integer_edit(&typed("")));
        for bad in ["a", "4a", "-4", "4.2", "1 0", "e5", "٣"] {
            assert!(
                !accepts_integer_edit(&typed(bad)),
                "{bad:?} must not reach the count field"
            );
        }
        // Paste: digits pass, anything else is refused whole.
        assert!(accepts_integer_edit(&egui::Event::Paste("100".to_string())));
        assert!(!accepts_integer_edit(&egui::Event::Paste(
            "42px".to_string()
        )));
        // Keys (backspace, tab, arrows) and pointers are never filtered.
        assert!(accepts_integer_edit(&egui::Event::Key {
            key: egui::Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }));
    }

    /// Recurse a (possibly nested) shape tree into the galley texts it
    /// paints — the headless evidence of what the field's buffer holds.
    fn galley_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_string()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    galley_texts(shape, out);
                }
            }
            _ => {}
        }
    }

    /// End-to-end over the REAL widget (headless `egui::Context`, no
    /// window): a focused field fed keystrokes — digits edit the live
    /// value, letters never enter the buffer. Issue #3 both ways: numbers
    /// must work, everything else must not.
    #[allow(clippy::unwrap_used)]
    #[test]
    fn integer_drag_types_digits_and_eats_letters() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(400.0, 200.0));
        let mut value = 100_i32;
        let widget: Cell<Option<egui::Id>> = Cell::new(None);
        // One frame: run `integer_drag` with `events`, return its painted
        // galley texts, and capture the widget id (focus = a click landed).
        let frame = |value: &mut i32, events: Vec<egui::Event>| -> Vec<String> {
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = integer_drag(ui, "rank", value);
                    widget.set(widget.get().or(Some(response.id)));
                },
            );
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                galley_texts(&clipped.shape, &mut texts);
            }
            // 0.37 passes must be closed explicitly, or their deltas keep
            // the context locked for the next frame.
            output.drop_without_applying_deltas();
            texts
        };
        frame(&mut value, vec![]);
        let id = widget.get().unwrap();
        ctx.memory_mut(|memory| memory.request_focus(id));
        // Headless focus carries no select-all (a click would add one), so
        // clear the buffer the way a user would: Backspaces flow through
        // the filter untouched.
        let backspace = || egui::Event::Key {
            key: egui::Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut value, vec![backspace(), backspace(), backspace()]);
        // Digits edit the live value ("4", then "2" -> 42).
        let texts = frame(&mut value, vec![egui::Event::Text("4".to_string())]);
        assert!(texts.iter().any(|t| t == "4"), "texts: {texts:?}");
        assert_eq!(value, 4, "update_while_editing feeds the value");
        assert!(
            frame(&mut value, vec![egui::Event::Text("2".to_string())])
                .iter()
                .any(|t| t == "42")
        );
        assert_eq!(value, 42);
        // Letters are refused: the buffer never holds one, and the value
        // stays put — the reported "I can write anything" is now false.
        let texts = frame(
            &mut value,
            vec![
                egui::Event::Text("a".to_string()),
                egui::Event::Paste("9x".to_string()),
            ],
        );
        assert!(
            !texts.iter().any(|t| t.contains('a') || t.contains('x')),
            "letters entered the field: {texts:?}"
        );
        assert!(texts.iter().any(|t| t == "42"), "buffer lost: {texts:?}");
        assert_eq!(value, 42, "refused input changes nothing");
    }
}
