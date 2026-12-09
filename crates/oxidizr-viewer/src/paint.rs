//! The paint step: [`Scene`] + [`Viewport`] → one frame's canvas
//! as an inert [`epaint::Shape`] list — 's "build once, paint cheap"
//! transform: no workspace access, no state, no windowing.
//!
//! `epaint` is allowed in the lib core (the R-2 boundary guard forbids
//! only the windowing/GPU stack): it is pure software raster geometry
//! and text layout, and [`paint_scene`] merely returns data — the shell
//! draws the list verbatim, so the whole paint path is testable
//! headlessly (Category A).
//!
//! Visual-parity approximations (out of contract per recorded on
//! the row):
//!
//! - Opacity becomes an alpha byte on the fill, stroke and text colors
//!   (the official UI composites whole boxes via canvas group opacity).
//! - `Dashed`/`Dotted` strokes expand to dash segments — `epaint` 0.37
//!   has no dashed stroke style, `Shape::dashed_line_many` is the
//!   mechanism; dash periods are our screen-pixel constants.
//! - Text is the name / metadata / description stack centred in the
//!   box; the official UI’s bold name falls back to the same bundled
//!   face (: bundled fonts only, no bold variant).
//! - Element glyphs are polygon approximations of the official UI SVG
//!   paths (arcs sampled at `ARC_SEGMENTS` points); arrowheads are
//!   filled triangles at the destination end.
//! - Below `MIN_TEXT_PX` text is skipped, and anything outside the
//!   painted screen rect is culled — cheap paints at any zoom.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use epaint::emath::Align2;
use epaint::text::{FontId, FontsView};
use epaint::{Color32, PathShape, Pos2, Rect as ERect, Shape, Stroke, Vec2, pos2};

use crate::hit::Viewport;
use crate::scene::{Boundary, Edge, Item, Rect, Scene};
use oxidizr_core::Id;
use oxidizr_core::views::{IconPosition, LineStyle, Shape as ElementShape};

/// Selection accent outline color (ours — the official UI uses its CSS
/// accent; visual parity is out of contract).
pub(crate) const SELECTION_COLOR: Color32 = Color32::from_rgb(0, 150, 215);
/// Pin badge fill (the layout dialog marks pinned boxes with it).
pub(crate) const PIN_COLOR: Color32 = Color32::from_rgb(210, 60, 60);
/// Text below this many SCREEN pixels is not painted at all (zoomed-out
/// culling; shapes stay, runs vanish).
pub(crate) const MIN_TEXT_PX: f32 = 5.0;
/// `Dashed` dash length in screen px (period constant of ours).
pub(crate) const DASH_PX: f32 = 8.0;
/// `Dashed` gap length in screen px.
pub(crate) const DASH_GAP_PX: f32 = 6.0;
/// Arrowhead length in WORLD px (clamped into 5..=40 screen px at paint
/// time; the official UI marker ≈ 10).
pub(crate) const ARROW_LEN: f32 = 10.0;
/// Box-interior text padding in world px (scaled).
pub(crate) const TEXT_PAD: f32 = 8.0;
/// Arc sampling resolution for ellipse-derived outlines.
pub(crate) const ARC_SEGMENTS: usize = 32;
/// Fallback fill when a scene color fails [`parse_color`].
pub(crate) const FALLBACK_FILL: Color32 = Color32::from_rgb(135, 180, 220);
/// Fallback ink (stroke/text) when a scene color fails [`parse_color`].
pub(crate) const FALLBACK_INK: Color32 = Color32::BLACK;
/// Screen-space radius of the waypoint handles painted on the SELECTED
/// edge — fixed pixels, so they stay grabbable at any zoom.
pub(crate) const WAYPOINT_HANDLE_PX: f32 = 4.0;

/// Screen-space radius of the segment-midpoint INSERT dots painted on
/// the selected edge: press-drag one to splice a waypoint and route it
/// in one move (fixed pixels, like the handles).
pub(crate) const INSERT_DOT_PX: f32 = 3.0;

/// Screen-space half-side of the endpoint squares painted on the
/// selected edge — the reconnect grabs.
pub(crate) const ENDPOINT_HANDLE_PX: f32 = 4.0;

/// Minimum clearance in SCREEN px a shifted text keeps from everything
/// already claimed: edge-label plates sliding DOWN ([`place_label_plate`])
/// and boundary name blocks sliding RIGHT ([`slide_title_right`]).
pub(crate) const LABEL_CLEAR_PX: f32 = 2.0;

/// What the shell selects (id-based so the selection survives scene
/// rebuilds across zoom-band/filter changes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// Element boxes — every id gets an accent outline (single click
    /// selects one; box-select and Shift-click select many).
    Items(Vec<Id>),
    /// A relationship polyline — a [`Scene::edges`] entry with this id.
    Edge(Id),
}

/// Inputs of one [`paint_scene`] call.
#[derive(Debug, Clone, Copy)]
pub struct PaintOptions<'a> {
    /// The screen rect being painted into (egui points).
    pub screen: ERect,
    /// The current selection, painted as an accent outline.
    pub selection: Option<&'a Selection>,
    /// Edge whose waypoint handles paint WITHOUT a selection (
    ///): hovering advertises the handles, so they can be dragged
    /// or Alt+deleted before the edge is even selected.
    pub hover_edge: Option<&'a Id>,
    /// Whether the source allows MODEL edits: the route kit paints its
    /// ENDPOINT squares (the reconnect grabs) only when true — a
    /// blocked affordance must not appear.
    pub model_editing: bool,
    /// Pinned element ids, badged while the automatic-layout dialog is
    /// open (a pin is an overlay element entry): a filled dot at the
    /// box's top-right corner marks "Apply will hold this box exactly".
    pub pinned: Option<&'a HashSet<Id>>,
}

/// Paint one scene into a shape list, background first, then boundaries,
/// items, edges and the selection accent — the layer order the official UI
/// paints (boundaries under boxes, arrows over boxes):
/// every galley is EMITTED LAST (two lanes, geometry then text), so a
/// later box never paints over an earlier box's label. Edge labels also
/// DODGE: each plate is dropped below the boxes and earlier text/labels
/// it would cover ([`place_label_plate`]), so parallel arrows' texts
/// stack readably instead of merging at one shared route midpoint.
#[must_use]
pub fn paint_scene(
    scene: &Scene,
    viewport: &Viewport,
    fonts: &mut FontsView<'_>,
    options: &PaintOptions<'_>,
) -> Vec<Shape> {
    let background = parse_color(&scene.background).unwrap_or(Color32::from_rgb(255, 255, 255));
    // geometry first, ALL text last — a nested box
    // (deployment node, group member painted later) may still overlap
    // an earlier box's label rectangle, but it can no longer paint
    // OVER the label glyphs. The official UI order keeps its meaning inside
    // each lane: boundaries under items under edges, labels topmost.
    let mut geometry = vec![Shape::rect_filled(options.screen, 0.0, background)];
    let mut text: Vec<Shape> = Vec::new();
    let mut layer = Vec::new();
    //: The rects edge labels may NOT sit on: element boxes and every
    // galley painted so far (element and boundary text). Each edge
    // label is placed against this set and then joins it, so several
    // arrows between one pair of boxes — the shape auto layout routes
    // produce — STACK their texts instead of painting them into each
    // other. Paint order fixes the outcome: deterministic per scene.
    let mut claimed: Vec<ERect> = Vec::new();
    // : Boundary NAMES get their own placement pass BEFORE the frame
    // loop: a nested frame's rect is its member union + pad, so the
    // top-left child shares the parent's top-left CORNER — painting both
    // names at that corner mashes their glyphs (issue #2). Outer frames
    // are placed first and keep the corner; every deeper name SLIDES
    // RIGHT along the shared edge past the names already placed.
    let titles = boundary_titles(&scene.boundaries, viewport, fonts, options);
    for boundary in &scene.boundaries {
        layer.clear();
        paint_boundary(
            &mut layer,
            boundary,
            viewport,
            titles.get(boundary.id.as_str()),
            options,
        );
        claim_text(&layer, &mut claimed);
        split_text(&mut layer, &mut geometry, &mut text);
    }
    for item in &scene.items {
        layer.clear();
        paint_item(&mut layer, item, viewport, fonts, options);
        claim_item(&layer, item.rect, viewport, &mut claimed);
        split_text(&mut layer, &mut geometry, &mut text);
    }
    for edge in &scene.edges {
        layer.clear();
        paint_edge(
            &mut layer,
            edge,
            viewport,
            fonts,
            background,
            options,
            &mut claimed,
        );
        split_text(&mut layer, &mut geometry, &mut text);
    }
    geometry.extend(text);
    geometry
}

/// Move a layer's galley shapes into the text lane, the rest into the
/// geometry lane (: the two-pass z-order of [`paint_scene`]).
fn split_text(layer: &mut Vec<Shape>, geometry: &mut Vec<Shape>, text: &mut Vec<Shape>) {
    for shape in layer.drain(..) {
        if matches!(shape, Shape::Text(_)) {
            text.push(shape);
        } else {
            geometry.push(shape);
        }
    }
}

/// A `#rrggbb` color from the resolved styles; `None` on anything else
/// (the scene guarantees the format, so `None` means a bug upstream —
/// the paint falls back, never panics).
#[must_use]
pub(crate) fn parse_color(text: &str) -> Option<Color32> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok();
    Some(Color32::from_rgb(byte(0)?, byte(1)?, byte(2)?))
}

/// Scene opacity (0-100 %) as an alpha-adjusted color.
#[must_use]
pub(crate) fn with_opacity(color: Color32, opacity: i32) -> Color32 {
    let alpha = u8::try_from(i32::from(color.a()) * opacity.clamp(0, 100) / 100).unwrap_or(u8::MAX);
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

// ---- layers ---------------------------------------------------------------

fn paint_boundary(
    out: &mut Vec<Shape>,
    boundary: &Boundary,
    viewport: &Viewport,
    title: Option<&Vec<Shape>>,
    options: &PaintOptions<'_>,
) {
    let screen_rect = to_rect(boundary.rect, viewport);
    if !visible(screen_rect, options.screen) {
        return;
    }
    let stroke = stroke_for(
        boundary.stroke.as_str(),
        boundary.stroke_width,
        boundary.opacity,
        viewport,
    );
    stroke_polygon(out, &rect_points(screen_rect), stroke, boundary.border);
    // The name block was laid out and de-overlapped up-front (see
    // [`boundary_titles`]) — here it only joins the layer.
    if let Some(shapes) = title {
        out.extend(shapes.iter().cloned());
    }
}

/// Lay out every visible boundary's name block (label + metadata) and
/// place the blocks so no two mash: frames are placed OUTER FIRST (area
/// descending — a parent frame contains its children, so it is always
/// the larger), each block starting at its frame's top-left corner and
/// SLIDING RIGHT past every name already placed. The corner itself is
/// the official position and the shared-corner geometry (a nested frame
/// unions to the parent's edge) is what overlaps — the slide only ever
/// moves a name that would otherwise paint glyph-over-glyph. Ties on
/// area break by id, placement depends only on the scene + viewport, and
/// a scene with one boundary per corner is placed byte-identically.
fn boundary_titles(
    boundaries: &[Boundary],
    viewport: &Viewport,
    fonts: &mut FontsView<'_>,
    options: &PaintOptions<'_>,
) -> HashMap<String, Vec<Shape>> {
    let mut order: Vec<&Boundary> = boundaries
        .iter()
        .filter(|boundary| {
            visible(to_rect(boundary.rect, viewport), options.screen)
                && scaled_px(boundary.font_size, viewport) >= MIN_TEXT_PX
        })
        .collect();
    order.sort_by(|a, b| {
        (b.rect.width * b.rect.height)
            .total_cmp(&(a.rect.width * a.rect.height))
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut placed: Vec<ERect> = Vec::new();
    let mut out: HashMap<String, Vec<Shape>> = HashMap::new();
    for boundary in order {
        let screen_rect = to_rect(boundary.rect, viewport);
        let px = scaled_px(boundary.font_size, viewport);
        let ink = with_opacity(
            parse_color(&boundary.color).unwrap_or(FALLBACK_INK),
            boundary.opacity,
        );
        let galleys: Vec<Arc<epaint::Galley>> =
            [Some(boundary.label.as_str()), boundary.metadata.as_deref()]
                .into_iter()
                .flatten()
                .map(|line| fonts.layout_no_wrap(line.to_owned(), FontId::proportional(px), ink))
                .collect();
        if galleys.is_empty() {
            continue;
        }
        let x = screen_rect.min.x + 6.0;
        let mut y = screen_rect.min.y + 2.0;
        let mut desired = ERect::NOTHING;
        let mut rows: Vec<(f32, Arc<epaint::Galley>)> = Vec::with_capacity(galleys.len());
        for galley in galleys {
            let size = galley.size();
            desired = desired.union(ERect::from_min_size(pos2(x, y), size));
            rows.push((y, galley));
            y += size.y + 1.0;
        }
        let shift = slide_title_right(desired, &placed);
        placed.push(desired.translate(Vec2::new(shift, 0.0)));
        out.insert(
            boundary.id.clone(),
            rows.into_iter()
                .map(|(row, galley)| galley_shape(Align2::LEFT_TOP, pos2(x + shift, row), galley))
                .collect(),
        );
    }
    out
}

/// How far RIGHT a name block must slide to clear every placed name:
/// bounded rounds over the claims (the same termination discipline as
/// [`place_label_plate`], and for the same reason — a degenerate pile
/// must not spin). Straight-HORIZONTAL, so the name stays on its
/// frame's top edge: sliding it down would drop it into the frame's own
/// children, where it belongs even less.
fn slide_title_right(desired: ERect, claimed: &[ERect]) -> f32 {
    let mut shift = 0.0_f32;
    for _ in 0..16 {
        let mut moved = false;
        for claim in claimed {
            if desired.translate(Vec2::new(shift, 0.0)).intersects(*claim) {
                let next = claim.max.x - desired.min.x + LABEL_CLEAR_PX;
                if next > shift {
                    shift = next;
                    moved = true;
                }
            }
        }
        if !moved {
            return shift;
        }
    }
    shift
}

fn paint_item(
    out: &mut Vec<Shape>,
    item: &Item,
    viewport: &Viewport,
    fonts: &mut FontsView<'_>,
    options: &PaintOptions<'_>,
) {
    let screen_rect = to_rect(item.rect, viewport);
    if !visible(screen_rect, options.screen) {
        return;
    }
    let ink = with_opacity(
        parse_color(&item.color).unwrap_or(FALLBACK_INK),
        item.opacity,
    );
    let fill = with_opacity(
        parse_color(&item.background).unwrap_or(FALLBACK_FILL),
        item.opacity,
    );
    let stroke = stroke_for(
        item.stroke.as_str(),
        item.stroke_width,
        item.opacity,
        viewport,
    );
    let (outline, body) = element_geometry(item.shape, screen_rect, fill, stroke.color);
    out.extend(body);
    stroke_polygon(out, &outline, stroke, item.border);
    if let Some(Selection::Items(ids)) = options.selection
        && ids.contains(&item.id)
    {
        out.push(Shape::rect_stroke(
            screen_rect.expand(4.0),
            4.0,
            Stroke::new(3.0, SELECTION_COLOR),
            epaint::StrokeKind::Outside,
        ));
    }
    // Pin badge (the automatic-layout dialog's marking): a dot at the
    // top-right corner — Apply holds this box exactly.
    if options.pinned.is_some_and(|pins| pins.contains(&item.id)) {
        let corner = pos2(screen_rect.max.x, screen_rect.min.y);
        out.push(Shape::circle_filled(corner, 5.0, PIN_COLOR));
        out.push(Shape::circle_stroke(
            corner,
            5.0,
            Stroke::new(1.0, Color32::WHITE),
        ));
    }
    let px = scaled_px(item.font_size, viewport);
    if px < MIN_TEXT_PX {
        return;
    }
    let area = item.icon.as_ref().map_or(screen_rect, |_| {
        icon_placeholder(out, screen_rect, item.icon_position, stroke.color)
    });
    let mut lines: Vec<&str> = Vec::with_capacity(3);
    if !item.name.is_empty() {
        lines.push(&item.name);
    }
    if let Some(metadata) = &item.metadata {
        lines.push(metadata);
    }
    if let Some(description) = &item.description {
        lines.push(description);
    }
    text_block(out, fonts, area, &lines, px, ink);
}

fn paint_edge(
    out: &mut Vec<Shape>,
    edge: &Edge,
    viewport: &Viewport,
    fonts: &mut FontsView<'_>,
    background: Color32,
    options: &PaintOptions<'_>,
    claimed: &mut Vec<ERect>,
) {
    if edge.points.len() < 2 {
        return;
    }
    let points: Vec<Pos2> = edge.points.iter().map(|p| to_pos(*p, viewport)).collect();
    let bounds = ERect::from_points(&points);
    if !visible(bounds, options.screen) {
        return;
    }
    let color = with_opacity(
        parse_color(&edge.color).unwrap_or(FALLBACK_INK),
        edge.opacity,
    );
    let width = scaled_px(edge.thickness, viewport).max(0.75);
    let stroke = Stroke::new(width, color);
    match edge.line_style {
        LineStyle::Solid => out.push(Shape::line(points.clone(), stroke)),
        LineStyle::Dashed => {
            Shape::dashed_line_many(&points, stroke, DASH_PX, DASH_GAP_PX, out);
        }
        LineStyle::Dotted => {
            Shape::dashed_line_many(&points, stroke, width * 1.2, width * 2.4, out);
        }
    }
    if let Some((tip, from)) = tip_and_from(&points) {
        let head_len = (ARROW_LEN * f(viewport.scale())).clamp(5.0, 40.0);
        out.push(arrow_head(tip, from, color, head_len));
    }
    let selected = matches!(options.selection, Some(Selection::Edge(id)) if *id == edge.id);
    if selected {
        out.push(Shape::line(
            points.clone(),
            Stroke::new(width + 2.0, SELECTION_COLOR),
        ));
    }
    //: one handle circle per INTERIOR vertex — the endpoints
    // belong to the boxes and never get one.: the hovered edge
    // shows them too (delete/drag without selecting first).
    if (selected || options.hover_edge == Some(&edge.id)) && points.len() >= 3 {
        for at in &points[1..points.len() - 1] {
            out.push(Shape::circle_filled(
                *at,
                WAYPOINT_HANDLE_PX,
                SELECTION_COLOR,
            ));
            out.push(Shape::circle_stroke(
                *at,
                WAYPOINT_HANDLE_PX,
                Stroke::new(1.0, Color32::WHITE),
            ));
        }
    }
    //: SELECTED edge only: the route-editing kit (insert dots +
    // endpoint squares, see [`paint_route_kit`]). Hover does NOT paint
    // it: the kit serves the one route being edited.
    if selected && points.len() >= 2 {
        paint_route_kit(out, &points, options.model_editing);
    }
    let px = scaled_px(edge.font_size, viewport);
    let label_at = point_at(
        &points,
        f(f64::from(edge.label_position.clamp(0, 100)) / 100.0),
    );
    if px >= MIN_TEXT_PX
        && let Some(at) = label_at
    {
        let lines: Vec<&str> = [&edge.label, &edge.metadata]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        let gap = px * 0.2;
        let galleys: Vec<Arc<epaint::Galley>> = lines
            .iter()
            .map(|line| {
                fonts.layout(
                    line.to_string(),
                    FontId::proportional(px),
                    color,
                    scaled_px(edge.label_width, viewport).max(16.0),
                )
            })
            .collect();
        //: the plate is placed against everything painted before it
        // (element boxes, element/boundary text, earlier labels) and
        // then claims its spot: the label DODGES instead of painting
        // through, which is what keeps parallel arrows' texts readable.
        let placed = place_label_plate(
            ERect::from_center_size(at, label_plate(&galleys, gap)),
            claimed,
        );
        if !galleys.is_empty() {
            claimed.push(placed);
        }
        edge_label(out, placed.center(), &galleys, gap, background);
    }
    if let Some(order) = &edge.order
        && px >= MIN_TEXT_PX
        && let Some(at) = point_at(&points, 0.3)
    {
        let radius = f(8.0 * viewport.scale()).clamp(5.0, 24.0);
        out.push(Shape::circle_filled(at, radius, background));
        out.push(Shape::circle_stroke(at, radius, Stroke::new(1.5, color)));
        let digits = fonts.layout_no_wrap(
            order.clone(),
            FontId::proportional((radius * 1.3).max(MIN_TEXT_PX)),
            color,
        );
        out.push(galley_shape(Align2::CENTER_CENTER, at, digits));
    }
}

/// The route-editing kit of the SELECTED edge: a white insert dot with
/// an accent rim at every SEGMENT midpoint (press-drag = insert a
/// waypoint and route it in one move), and — on model-editing sources —
/// one accent square per ENDPOINT (the reconnect grabs). Sizes are
/// screen px, like the waypoint handles.
fn paint_route_kit(out: &mut Vec<Shape>, points: &[Pos2], endpoints: bool) {
    let accent = Stroke::new(1.0, SELECTION_COLOR);
    for segment in points.windows(2) {
        let mid = pos2(
            f32::midpoint(segment[0].x, segment[1].x),
            f32::midpoint(segment[0].y, segment[1].y),
        );
        out.push(Shape::circle_filled(mid, INSERT_DOT_PX, Color32::WHITE));
        out.push(Shape::circle_stroke(mid, INSERT_DOT_PX, accent));
    }
    if !endpoints {
        return;
    }
    for at in [points[0], points[points.len() - 1]] {
        let rect = ERect::from_center_size(at, Vec2::splat(ENDPOINT_HANDLE_PX * 2.0));
        out.push(Shape::Rect(epaint::RectShape::new(
            rect,
            0.0,
            Color32::WHITE,
            accent,
            epaint::StrokeKind::Middle,
        )));
    }
}

// ---- element glyph geometry -------------------------------------------------

/// Outline polygon + painted body of one element glyph (the polygon
/// doubles as the dashed-border overlay path).
// One arm per glyph — the table IS the glyph set.
#[allow(clippy::too_many_lines)]
fn element_geometry(
    shape: ElementShape,
    r: ERect,
    fill: Color32,
    ink: Color32,
) -> (Vec<Pos2>, Vec<Shape>) {
    let stroke = Stroke::new(1.0, ink);
    let (w, h) = r.size().into();
    let cx = r.center().x;
    // The hexagon's indices (≤ 6) are exact in f32.
    #[allow(clippy::cast_precision_loss)]
    match shape {
        ElementShape::Box => (rect_points(r), vec![Shape::rect_filled(r, 0.0, fill)]),
        ElementShape::RoundedBox => {
            let rounding = (w.min(h) * 0.1).min(24.0);
            (rect_points(r), vec![Shape::rect_filled(r, rounding, fill)])
        }
        ElementShape::Circle => {
            let radius = w.min(h) / 2.0;
            (
                ellipse_points(r.center(), radius, radius),
                vec![Shape::circle_filled(r.center(), radius, fill)],
            )
        }
        ElementShape::Ellipse => {
            let (rx, ry) = (w / 2.0, h / 2.0);
            (
                ellipse_points(r.center(), rx, ry),
                vec![polygon(ellipse_points(r.center(), rx, ry), fill)],
            )
        }
        ElementShape::Hexagon => {
            let hex: Vec<Pos2> = (0..6)
                .map(|i| {
                    let a = std::f32::consts::TAU * i as f32 / 6.0;
                    pos2(cx + (w / 2.0) * a.cos(), r.center().y + (h / 2.0) * a.sin())
                })
                .collect();
            (hex.clone(), vec![polygon(hex, fill)])
        }
        ElementShape::Diamond => {
            let points = vec![
                pos2(cx, r.min.y),
                pos2(r.max.x, r.center().y),
                pos2(cx, r.max.y),
                pos2(r.min.x, r.center().y),
            ];
            (points.clone(), vec![polygon(points, fill)])
        }
        ElementShape::Cylinder => {
            let ry = (h * 0.1).min(w / 2.0);
            let points = cylinder_points(r, ry, false);
            let top = half_ellipse(r.center().x, r.min.y + ry, w / 2.0, ry, true);
            (
                points.clone(),
                vec![
                    polygon(points, fill),
                    Shape::line(top, Stroke::new(1.0, ink)),
                ],
            )
        }
        ElementShape::Bucket => {
            let ry = (h * 0.08).min(w / 2.0);
            let inset = w * 0.18;
            let mut points = half_ellipse(r.center().x, r.min.y + ry, w / 2.0, ry, false);
            points.push(pos2(r.min.x + inset, r.max.y));
            points.push(pos2(r.max.x - inset, r.max.y));
            points.extend(half_ellipse(r.center().x, r.min.y + ry, w / 2.0, ry, true));
            (points.clone(), vec![polygon(points, fill)])
        }
        ElementShape::Pipe => {
            let rx = (w * 0.1).min(h / 2.0);
            let points = cylinder_points(r, rx, true);
            (points.clone(), vec![polygon(points, fill)])
        }
        ElementShape::Person => {
            let head_r = (w * 0.16).min(h * 0.16);
            let head_center = pos2(cx, r.min.y + h * 0.16 + head_r);
            let body = vec![
                pos2(cx - w * 0.32, r.min.y + h * 0.52),
                pos2(cx - w * 0.2, r.min.y + h * 0.38),
                pos2(cx + w * 0.2, r.min.y + h * 0.38),
                pos2(cx + w * 0.32, r.min.y + h * 0.52),
                pos2(cx + w * 0.26, r.max.y),
                pos2(cx - w * 0.26, r.max.y),
            ];
            (
                body.clone(),
                vec![
                    Shape::circle_filled(head_center, head_r, fill),
                    polygon(body, fill),
                ],
            )
        }
        ElementShape::Robot => {
            let head = erct(r.min.x + w * 0.3, r.min.y + h * 0.08, w * 0.4, h * 0.2);
            let body = erct(r.min.x + w * 0.14, r.min.y + h * 0.36, w * 0.72, h * 0.6);
            (
                rect_points(body),
                vec![
                    Shape::line_segment([pos2(cx, r.min.y + h * 0.08), pos2(cx, r.min.y)], stroke),
                    Shape::rect_filled(head, 1.0, fill),
                    Shape::rect_filled(body, 1.0, fill),
                ],
            )
        }
        ElementShape::Folder => {
            let points = vec![
                pos2(r.min.x, r.min.y + h * 0.25),
                pos2(r.min.x + w * 0.35, r.min.y + h * 0.25),
                pos2(r.min.x + w * 0.45, r.min.y + h * 0.1),
                pos2(r.max.x, r.min.y + h * 0.1),
                pos2(r.max.x, r.max.y),
                pos2(r.min.x, r.max.y),
            ];
            (points.clone(), vec![polygon(points, fill)])
        }
        ElementShape::WebBrowser => {
            let bar_y = r.min.y + h * 0.14;
            (
                rect_points(r),
                vec![
                    Shape::rect_filled(r, 2.0, fill),
                    Shape::line(
                        vec![
                            pos2(r.min.x, bar_y),
                            pos2(r.max.x, bar_y),
                            pos2(r.max.x, r.min.y),
                        ],
                        stroke,
                    ),
                ],
            )
        }
        ElementShape::Window => {
            let bar_y = r.min.y + h * 0.12;
            let close = erct(r.max.x - w * 0.08, bar_y - h * 0.08, w * 0.05, h * 0.05);
            (
                rect_points(r),
                vec![
                    Shape::rect_filled(r, 1.0, fill),
                    Shape::line_segment([pos2(r.min.x, bar_y), pos2(r.max.x, bar_y)], stroke),
                    Shape::rect_stroke(close, 0.0, stroke, epaint::StrokeKind::Middle),
                ],
            )
        }
        ElementShape::Terminal => {
            let points = vec![
                pos2(r.min.x + w * 0.1, r.min.y + h * 0.3),
                pos2(r.min.x + w * 0.25, r.min.y + h * 0.45),
                pos2(r.min.x + w * 0.1, r.min.y + h * 0.6),
            ];
            (
                rect_points(r),
                vec![
                    Shape::rect_filled(r, 2.0, fill),
                    Shape::line(points, stroke),
                ],
            )
        }
        ElementShape::Shell => {
            let prompt = vec![
                pos2(r.min.x + w * 0.1, r.min.y + h * 0.3),
                pos2(r.min.x + w * 0.25, r.min.y + h * 0.45),
                pos2(r.min.x + w * 0.1, r.min.y + h * 0.6),
                pos2(r.min.x + w * 0.32, r.min.y + h * 0.6),
            ];
            (
                rect_points(r),
                vec![
                    Shape::rect_filled(r, 2.0, fill),
                    Shape::line(prompt, stroke),
                ],
            )
        }
        ElementShape::MobileDevicePortrait | ElementShape::MobileDeviceLandscape => {
            let portrait = shape == ElementShape::MobileDevicePortrait;
            let (dot_a, dot_b) = if portrait {
                (cx, r.max.y - h * 0.05)
            } else {
                (r.max.x - w * 0.05, r.center().y)
            };
            (
                rect_points(r),
                vec![
                    Shape::rect_filled(r, w.min(h) * 0.12, fill),
                    Shape::circle_filled(pos2(dot_a, dot_b), 1.5_f32.max(w.min(h) * 0.015), ink),
                ],
            )
        }
        ElementShape::Component => {
            let circle_y = [0.32, 0.68];
            let mut body = vec![
                Shape::rect_filled(r, 1.0, fill),
                Shape::line_segment(
                    [
                        pos2(r.min.x + w * 0.24, r.min.y + h * 0.2),
                        pos2(r.min.x + w * 0.24, r.min.y + h * 0.8),
                    ],
                    stroke,
                ),
            ];
            body.extend(circle_y.map(|cy| {
                Shape::circle_stroke(
                    pos2(r.min.x + w * 0.12, r.min.y + h * cy),
                    (w.min(h) * 0.05).max(1.5),
                    stroke,
                )
            }));
            (rect_points(r), body)
        }
    }
}

/// Icon slot geometry: `(box, text-area shrink vector)` — the shell's
/// it-texture overlay reuses the exact box the placeholder draws.
fn icon_box(r: ERect, position: IconPosition) -> (ERect, Vec2) {
    let slot = (r.size().min_elem() * 0.28).clamp(8.0, 64.0);
    match position {
        IconPosition::Top => (
            erct(r.center().x - slot / 2.0, r.min.y + 4.0, slot, slot),
            Vec2::new(0.0, slot + 4.0),
        ),
        IconPosition::Bottom => (
            erct(r.center().x - slot / 2.0, r.max.y - slot - 4.0, slot, slot),
            Vec2::new(0.0, -(slot + 4.0)),
        ),
        IconPosition::Left => (
            erct(r.min.x + 4.0, r.center().y - slot / 2.0, slot, slot),
            Vec2::new(slot + 4.0, 0.0),
        ),
    }
}

/// The icon slot rect inside a screen rect — where the shell overlays a
/// rasterized icon texture and where the placeholder below draws.
#[must_use]
pub(crate) fn icon_slot(r: ERect, position: IconPosition) -> ERect {
    icon_box(r, position).0
}

/// World-space item/boundary rect → screen rect through `viewport` —
/// paint's own mapping, shared with the shell's icon overlay .
#[must_use]
pub(crate) fn to_screen_rect(rect: Rect, viewport: &Viewport) -> ERect {
    to_rect(rect, viewport)
}

/// The dashed placeholder box standing in for a style `icon` whose
/// raster is absent from the atlas (missing, broken or unsupported);
/// returns the text area (the box shrunk by the slot).
fn icon_placeholder(out: &mut Vec<Shape>, r: ERect, position: IconPosition, ink: Color32) -> ERect {
    let (box_rect, shrink) = icon_box(r, position);
    out.push(Shape::rect_stroke(
        box_rect,
        2.0,
        Stroke::new(1.0, with_opacity(ink, 60)),
        epaint::StrokeKind::Middle,
    ));
    ERect::from_min_max(r.min + shrink * 0.5, r.max - shrink * 0.5)
}

// ---- text -------------------------------------------------------------------

/// The stacked text block of a box (name / metadata / description),
/// centred in `area`, wrapped at the area width.
fn text_block(
    out: &mut Vec<Shape>,
    fonts: &mut FontsView<'_>,
    area: ERect,
    lines: &[&str],
    px: f32,
    ink: Color32,
) {
    if lines.is_empty() {
        return;
    }
    let wrap = (area.width() - TEXT_PAD * 2.0).max(16.0);
    let galleys: Vec<Arc<epaint::Galley>> = lines
        .iter()
        .map(|line| fonts.layout(line.to_string(), FontId::proportional(px), ink, wrap))
        .collect();
    let gap = px * 0.3;
    let total = galleys.iter().enumerate().fold(0.0_f32, |acc, (i, g)| {
        acc + g.size().y + f32::from(i > 0) * gap
    });
    let mut y = area.center().y - total / 2.0;
    for galley in galleys {
        let height = galley.size().y;
        let pos = pos2(area.center().x, y);
        out.push(galley_shape(Align2::CENTER_TOP, pos, galley));
        y += height + gap;
    }
}

/// Edge label (description + metadata) with a readable background plate,
/// centred at `at`.
/// Paint one edge label at `at` from PRE-LAID galleys. The plate is
/// sized and placed BEFORE painting (see [`place_label_plate`]) so the
/// text can dodge what is already claimed; the plate fill and stacked
/// lines keep the exact look of the old always-at-midpoint label.
fn edge_label(
    out: &mut Vec<Shape>,
    at: Pos2,
    galleys: &[Arc<epaint::Galley>],
    gap: f32,
    background: Color32,
) {
    if galleys.is_empty() {
        return;
    }
    let size = label_plate(galleys, gap);
    let plate = ERect::from_center_size(at, size);
    out.push(Shape::rect_filled(plate, 1.0, with_opacity(background, 80)));
    let mut y = at.y - (size.y - 4.0) / 2.0;
    for galley in galleys {
        let height = galley.size().y;
        let pos = pos2(at.x, y);
        out.push(galley_shape(Align2::CENTER_TOP, pos, galley.clone()));
        y += height + gap;
    }
}

/// The plate a label occupies: widest galley + 6 px, stacked height
/// (line gaps included) + 4 px — exactly what [`edge_label`] fills.
fn label_plate(galleys: &[Arc<epaint::Galley>], gap: f32) -> Vec2 {
    let total = galleys.iter().enumerate().fold(0.0_f32, |acc, (i, g)| {
        acc + g.size().y + f32::from(i > 0) * gap
    });
    let widest = galleys.iter().map(|g| g.size().x).fold(0.0_f32, f32::max);
    Vec2::new(widest + 6.0, total + 4.0)
}

/// Place a label plate where nothing claimed is: slide it straight
/// DOWN past every claim it still touches, claimed-order first, until
/// clear — bounded rounds so even a degenerate pile terminates. The
/// claim list is built in paint (scene) order, so the placement is
/// deterministic for a given scene+viewport. Several arrows between
/// one pair of boxes land on (near-)identical route midpoints after
/// auto layout; dropping later plates below the earlier ones is what
/// stacks their texts instead of merging them. A plate that cannot
/// clear everything within the rounds keeps its last candidate —
/// still closer to right than an always-at-midpoint paint.
fn place_label_plate(desired: ERect, claimed: &[ERect]) -> ERect {
    if claimed.is_empty() {
        return desired;
    }
    let mut rect = desired;
    for _ in 0..16 {
        let mut moved = false;
        for claim in claimed {
            if rect.intersects(*claim) {
                rect = rect.translate(Vec2::new(0.0, claim.max.y - rect.min.y + LABEL_CLEAR_PX));
                moved = true;
            }
        }
        if !moved {
            return rect;
        }
    }
    rect
}

/// Claim the galley rects one layer painted (boundary names, element
/// text): painted TEXT is as much a no-go zone for edge labels as the
/// shapes under it are.
fn claim_text(layer: &[Shape], claimed: &mut Vec<ERect>) {
    claimed.extend(layer.iter().filter_map(|shape| match shape {
        Shape::Text(text) => Some(text.visual_bounding_rect()),
        _ => None,
    }));
}

/// Claim an item's footprint: its box plus every galley it painted.
/// A culled item painted nothing and claims nothing.
fn claim_item(layer: &[Shape], rect: Rect, viewport: &Viewport, claimed: &mut Vec<ERect>) {
    if layer.is_empty() {
        return;
    }
    claimed.push(ERect::from_min_max(
        to_pos((rect.x, rect.y), viewport),
        to_pos((rect.x + rect.width, rect.y + rect.height), viewport),
    ));
    claim_text(layer, claimed);
}

fn galley_shape(anchor: Align2, pos: Pos2, galley: Arc<epaint::Galley>) -> Shape {
    let rect_at = anchor.anchor_size(pos, galley.size());
    Shape::galley(rect_at.min, galley, Color32::PLACEHOLDER)
}

// ---- small geometry / color helpers ------------------------------------------

/// World-px size (font / stroke / label width) in screen px, scaled by
/// the viewport zoom.
fn scaled_px(value: i32, viewport: &Viewport) -> f32 {
    f(f64::from(value.clamp(1, i32::MAX)) * viewport.scale()).max(0.5)
}

fn stroke_for(color: &str, width: i32, opacity: i32, viewport: &Viewport) -> Stroke {
    Stroke::new(
        scaled_px(width, viewport).max(0.5),
        with_opacity(parse_color(color).unwrap_or(FALLBACK_INK), opacity),
    )
}

/// f64 world math → f32 screen points; the truncation is subpixel noise
/// at canvas scale (viewer pixels, not the byte contract).
#[expect(clippy::cast_possible_truncation)]
fn f(value: f64) -> f32 {
    value as f32
}

/// `x/y/w/h` → [`ERect`] (epaint 0.37 does not re-export `emath::rect`).
fn erct(x: f32, y: f32, w: f32, h: f32) -> ERect {
    ERect::from_min_size(pos2(x, y), Vec2::new(w, h))
}

fn to_pos(world: (f64, f64), viewport: &Viewport) -> Pos2 {
    let (x, y) = viewport.world_to_screen(world);
    pos2(f(x), f(y))
}

fn to_rect(rect: Rect, viewport: &Viewport) -> ERect {
    ERect::from_min_max(
        to_pos((rect.x, rect.y), viewport),
        to_pos((rect.x + rect.width, rect.y + rect.height), viewport),
    )
}

/// Viewport culling: does `rect` touch `screen` (a generous margin keeps
/// labels/arrowheads popping in just outside the edge)?
fn visible(rect: ERect, screen: ERect) -> bool {
    let margin = 64.0;
    rect.max.x >= screen.min.x - margin
        && rect.min.x <= screen.max.x + margin
        && rect.max.y >= screen.min.y - margin
        && rect.min.y <= screen.max.y + margin
}

fn rect_points(r: ERect) -> Vec<Pos2> {
    vec![
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
    ]
}

#[allow(clippy::cast_precision_loss)] // arc indices ≤ ARC_SEGMENTS: exact in f32
fn ellipse_points(center: Pos2, rx: f32, ry: f32) -> Vec<Pos2> {
    (0..ARC_SEGMENTS)
        .map(|i| {
            let a = std::f32::consts::TAU * i as f32 / ARC_SEGMENTS as f32;
            pos2(center.x + rx * a.cos(), center.y + ry * a.sin())
        })
        .collect()
}

/// Half of an ellipse (top or bottom arc), left→right.
#[allow(clippy::cast_precision_loss)] // arc indices: exact in f32
fn half_ellipse(cx: f32, cy: f32, rx: f32, ry: f32, top: bool) -> Vec<Pos2> {
    (0..=ARC_SEGMENTS / 2)
        .map(|i| {
            let a = std::f32::consts::PI * i as f32 / (ARC_SEGMENTS / 2) as f32;
            let sign = if top { -1.0 } else { 1.0 };
            pos2(cx - rx * a.cos(), cy + sign * ry * a.sin())
        })
        .collect()
}

/// Cylinder / pipe silhouette: two elliptical caps, vertical or horizontal.
fn cylinder_points(r: ERect, cap: f32, horizontal: bool) -> Vec<Pos2> {
    let mut points = if horizontal {
        let mut p = half_ellipse_vertical(r.min.x + cap, r.center().y, cap, r.height() / 2.0, true);
        p.extend(half_ellipse_vertical(
            r.max.x - cap,
            r.center().y,
            cap,
            r.height() / 2.0,
            false,
        ));
        p
    } else {
        let mut p = half_ellipse(r.center().x, r.min.y + cap, r.width() / 2.0, cap, true);
        p.extend(half_ellipse(
            r.center().x,
            r.max.y - cap,
            r.width() / 2.0,
            cap,
            false,
        ));
        p
    };
    if points.len() < 3 {
        points = rect_points(r);
    }
    points
}

#[allow(clippy::cast_precision_loss)] // arc indices: exact in f32
fn half_ellipse_vertical(cx: f32, cy: f32, rx: f32, ry: f32, left: bool) -> Vec<Pos2> {
    (0..=ARC_SEGMENTS / 2)
        .map(|i| {
            let a = std::f32::consts::PI * i as f32 / (ARC_SEGMENTS / 2) as f32;
            let sign = if left { -1.0 } else { 1.0 };
            pos2(cx + sign * rx * a.sin(), cy - ry * a.cos())
        })
        .collect()
}

fn polygon(points: Vec<Pos2>, fill: Color32) -> Shape {
    Shape::Path(PathShape::convex_polygon(points, fill, Stroke::NONE))
}

fn stroke_polygon(out: &mut Vec<Shape>, points: &[Pos2], stroke: Stroke, style: LineStyle) {
    match style {
        LineStyle::Solid => out.push(Shape::closed_line(points.to_vec(), stroke)),
        LineStyle::Dashed => {
            let mut looped = points.to_vec();
            looped.push(points[0]);
            Shape::dashed_line_many(&looped, stroke, DASH_PX, DASH_GAP_PX, out);
        }
        LineStyle::Dotted => {
            let mut looped = points.to_vec();
            looped.push(points[0]);
            Shape::dashed_line_many(&looped, stroke, stroke.width * 1.2, stroke.width * 2.4, out);
        }
    }
}

/// The destination tip and a distinct earlier point (arrowhead direction;
/// duplicate stored vertices are legal JSON, skip them).
fn tip_and_from(points: &[Pos2]) -> Option<(Pos2, Pos2)> {
    let tip = *points.last()?;
    let from = points
        .iter()
        .rev()
        .skip(1)
        .find(|p| tip.distance(**p) > 0.01)
        .copied()?;
    Some((tip, from))
}

/// Filled arrowhead triangle at `tip` (length `head` screen px),
/// pointing away from `from`.
fn arrow_head(tip: Pos2, from: Pos2, color: Color32, head: f32) -> Shape {
    let delta = tip - from;
    let length = delta.length().max(f32::EPSILON);
    let dir = delta / length;
    let base = tip - dir * head;
    let perp = Vec2::new(-dir.y, dir.x) * head * 0.45;
    polygon(vec![tip, base + perp, base - perp], color)
}

/// Point at `fraction` (0..=1) of the polyline's arc length.
fn point_at(points: &[Pos2], fraction: f32) -> Option<Pos2> {
    let first = *points.first()?;
    if points.len() < 2 {
        return Some(first);
    }
    let segments: Vec<f32> = points.windows(2).map(|w| w[0].distance(w[1])).collect();
    let total: f32 = segments.iter().sum();
    if total <= f32::EPSILON {
        return Some(first);
    }
    let mut target = total * fraction.clamp(0.0, 1.0);
    for (window, length) in points.windows(2).zip(&segments) {
        if target <= *length {
            let t = if *length > f32::EPSILON {
                target / length
            } else {
                0.0
            };
            return Some(window[0].lerp(window[1], t));
        }
        target -= length;
    }
    points.last().copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::BoundaryKind;
    use epaint::text::{FontDefinitions, Fonts, TextOptions};
    use oxidizr_core::Id;
    use oxidizr_core::validate::ElementKind;
    use oxidizr_core::views::{LineStyle, Shape as ElementShape};

    fn item(id: &str, x: f64, y: f64) -> Item {
        Item {
            id: Id::new(id),
            kind: ElementKind::Person,
            name: "Alice".to_string(),
            description: Some("A person".to_string()),
            metadata: Some("[Person]".to_string()),
            group: None,
            url: None,
            rect: Rect {
                x,
                y,
                width: 350.0,
                height: 150.0,
            },
            shape: ElementShape::Box,
            background: "#8db4dc".to_string(),
            stroke: "#1a1a1a".to_string(),
            stroke_width: 2,
            border: LineStyle::Solid,
            color: "#000000".to_string(),
            font_size: 24,
            opacity: 100,
            icon: None,
            icon_position: IconPosition::Top,
        }
    }

    fn edge(points: Vec<(f64, f64)>) -> Edge {
        Edge {
            id: Id::new("e"),
            source: Id::new("s"),
            destination: Id::new("d"),
            points,
            label: Some("Uses".to_string()),
            metadata: Some("[HTTPS]".to_string()),
            order: Some("1".to_string()),
            color: "#333333".to_string(),
            thickness: 2,
            line_style: LineStyle::Solid,
            font_size: 24,
            label_width: 200,
            label_position: 50,
            opacity: 100,
            url: None,
        }
    }

    fn scene() -> Scene {
        Scene {
            view_key: "K".to_string(),
            title: "T".to_string(),
            background: "#ffffff".to_string(),
            boundaries: vec![Boundary {
                kind: BoundaryKind::Group,
                id: "group:root/Team".to_string(),
                label: "Team".to_string(),
                metadata: None,
                rect: Rect {
                    x: -20.0,
                    y: -20.0,
                    width: 800.0,
                    height: 200.0,
                },
                members: Vec::new(),
                background: "#ffffff".to_string(),
                stroke: "#888888".to_string(),
                stroke_width: 2,
                border: LineStyle::Dashed,
                color: "#555555".to_string(),
                font_size: 24,
                opacity: 100,
            }],
            items: vec![item("1", 0.0, 0.0)],
            edges: vec![edge(vec![(175.0, 75.0), (900.0, 75.0)])],
            bounds: Rect {
                x: 0.0,
                y: 0.0,
                width: 900.0,
                height: 150.0,
            },
        }
    }

    #[test]
    fn text_shapes_are_always_the_final_run() {
        // paint_scene emits geometry first, ALL galleys
        // last, so no later box can cover earlier text. The fixture
        // paints boundaries, items and a labelled edge in one scene.
        let shapes = painted(&scene(), None);
        let first_text = shapes
            .iter()
            .position(|shape| matches!(shape, Shape::Text(_)))
            .expect("the fixture paints labels");
        assert!(
            shapes[first_text..]
                .iter()
                .all(|shape| matches!(shape, Shape::Text(_))),
            "a geometry shape was emitted after the first galley"
        );
    }

    #[test]
    fn hover_edge_paints_handles_without_selection() {
        // the hovered edge advertises its route.
        let mut s = scene();
        s.edges[0].points = vec![(175.0, 75.0), (500.0, 300.0), (900.0, 75.0)];
        let hover = s.edges[0].id.clone();
        let circles = |shapes: &[Shape]| {
            shapes
                .iter()
                .filter(|shape| matches!(shape, Shape::Circle(_)))
                .count()
        };
        // The fixture paints a circle-shaped item — measure the DELTA.
        let base = circles(&painted(&s, None));
        let hovered = painted_with(&s, None, Some(&hover));
        assert_eq!(
            circles(&hovered) - base,
            2,
            "one filled + one outlined handle"
        );
        // The selected edge keeps its handles (and the accent line).
        let selected = painted(&s, Some(&Selection::Edge(hover)));
        assert!(circles(&selected) - base >= 2);
    }

    fn painted(s: &Scene, selection: Option<&Selection>) -> Vec<Shape> {
        painted_with(s, selection, None)
    }

    fn painted_with(
        s: &Scene,
        selection: Option<&Selection>,
        hover_edge: Option<&Id>,
    ) -> Vec<Shape> {
        let mut fonts = Fonts::new(TextOptions::default(), FontDefinitions::default());
        let mut view = fonts.with_pixels_per_point(10.0);
        paint_scene(
            s,
            &Viewport::new(1.0, (0.0, 0.0)),
            &mut view,
            &PaintOptions {
                screen: erct(-100.0, -100.0, 2000.0, 1500.0),
                selection,
                hover_edge,
                model_editing: true,
                pinned: None,
            },
        )
    }

    fn texts(shapes: &[Shape]) -> String {
        shapes
            .iter()
            .filter_map(|s| match s {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn paints_layers_and_text() {
        let selection = Selection::Items(vec![Id::new("1")]);
        let shapes = painted(&scene(), Some(&selection));
        assert!(shapes.len() > 4, "layers: bg + boundary + item + edge");
        let text = texts(&shapes);
        assert!(text.contains("Alice"), "name painted: {text}");
        assert!(text.contains("[Person]"), "metadata painted: {text}");
        assert!(text.contains("Team"), "group label painted: {text}");
        assert!(text.contains("Uses"), "edge label painted: {text}");
        assert!(text.contains("[HTTPS]"), "edge metadata painted: {text}");
        assert!(text.contains('1'), "dynamic order digit painted: {text}");
        let accents = shapes
            .iter()
            .filter(|s| matches!(s, Shape::Rect(r) if r.stroke.color == SELECTION_COLOR))
            .count();
        assert_eq!(accents, 1, "selection accent painted once");
    }

    #[test]
    fn paint_is_deterministic() {
        let a = painted(&scene(), None);
        let b = painted(&scene(), None);
        assert_eq!(a.len(), b.len());
        assert_eq!(texts(&a), texts(&b));
    }

    #[test]
    fn selected_edge_paints_waypoint_handles() {
        let mut s = scene();
        // Fixture edge "e" gets two INTERIOR vertices; the fixture item
        // is a Box, so no other shape in the scene is a Circle.
        s.edges[0].points = vec![(175.0, 75.0), (400.0, 120.0), (700.0, 40.0), (900.0, 75.0)];
        // The order badge paints its own circle pair — out of scope here.
        s.edges[0].order = None;
        let id = s.edges[0].id.clone();
        let circles = |shapes: &[Shape]| {
            shapes
                .iter()
                .filter(|shape| matches!(shape, Shape::Circle(_)))
                .count()
        };
        // Unselected: no handles at all…
        assert_eq!(circles(&painted(&s, None)), 0);
        // …selected: filled + ring per interior vertex (endpoints skip),
        // plus white filled + ring per SEGMENT midpoint insert dot
        // (3 segments) — the fill color tells handles from dots.
        let picked = painted(&s, Some(&Selection::Edge(id)));
        assert_eq!(circles(&picked), 10);
        let handles = picked
            .iter()
            .filter(|shape| matches!(shape, Shape::Circle(c) if c.fill == SELECTION_COLOR))
            .count();
        assert_eq!(handles, 2, "one accent-filled handle per interior vertex");
    }

    #[test]
    fn selected_edge_paints_insert_dots_and_endpoint_squares() {
        let mut s = scene();
        s.edges[0].points = vec![(175.0, 75.0), (500.0, 300.0), (900.0, 75.0)];
        s.edges[0].order = None;
        let id = s.edges[0].id.clone();
        let white_circles = |shapes: &[Shape]| {
            shapes
                .iter()
                .filter(|shape| matches!(shape, Shape::Circle(c) if c.fill == Color32::WHITE))
                .count()
        };
        let squares = |shapes: &[Shape]| {
            shapes
                .iter()
                .filter(|shape| {
                    matches!(shape, Shape::Rect(r)
                    if r.fill == Color32::WHITE && r.stroke.color == SELECTION_COLOR)
                })
                .count()
        };
        // Hover shows the waypoint handles but NEVER the insert kit:
        // the dots serve the one route being edited.
        assert_eq!(white_circles(&painted_with(&s, None, Some(&id))), 0);
        assert_eq!(squares(&painted_with(&s, None, Some(&id))), 0);
        // Selected: one white dot per SEGMENT (2), one square per
        // ENDPOINT (2).
        let picked = painted(&s, Some(&Selection::Edge(id.clone())));
        assert_eq!(white_circles(&picked), 2, "one insert dot per segment");
        assert_eq!(squares(&picked), 2, "an endpoint square at both ends");

        // Blocked source: the insert dots stay (route editing works
        // everywhere) — the RECONNECT squares do not appear.
        let mut fonts = Fonts::new(TextOptions::default(), FontDefinitions::default());
        let mut view = fonts.with_pixels_per_point(10.0);
        let blocked = paint_scene(
            &s,
            &Viewport::new(1.0, (0.0, 0.0)),
            &mut view,
            &PaintOptions {
                screen: erct(-100.0, -100.0, 2000.0, 1500.0),
                selection: Some(&Selection::Edge(id)),
                hover_edge: None,
                model_editing: false,
                pinned: None,
            },
        );
        assert_eq!(white_circles(&blocked), 2, "insert dots survive the gate");
        assert_eq!(
            squares(&blocked),
            0,
            "no reconnect grab on a blocked source"
        );
    }

    #[test]
    fn culls_offscreen_layers() {
        let mut s = scene();
        s.boundaries.clear();
        s.items[0].rect.x = 50_000.0;
        s.edges.clear();
        let shapes = painted(&s, None);
        assert_eq!(shapes.len(), 1, "background only");
    }

    #[test]
    fn skips_text_below_the_zoom_gate() {
        let mut s = scene();
        s.boundaries[0].font_size = 1;
        s.items[0].font_size = 1;
        s.edges[0].font_size = 1;
        let shapes = painted(&s, None);
        assert!(
            !shapes.iter().any(|s| matches!(s, Shape::Text(_))),
            "font_size 1 at zoom 1 is below {MIN_TEXT_PX}px"
        );
    }

    #[test]
    fn parse_and_opacify_colors() {
        assert_eq!(
            parse_color("#1a2b3c"),
            Some(Color32::from_rgb(0x1a, 0x2b, 0x3c))
        );
        assert_eq!(parse_color("1a2b3c"), None);
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("#ff00ff"), Some(Color32::from_rgb(255, 0, 255)));
        assert_eq!(with_opacity(Color32::BLACK, 50).a(), 127);
        assert_eq!(with_opacity(Color32::BLACK, 0).a(), 0);
        assert_eq!(with_opacity(Color32::BLACK, 100).a(), 255);
        assert_eq!(with_opacity(Color32::BLACK, -5).a(), 0);
    }

    #[test]
    fn every_element_shape_paints() {
        let shapes = [
            ElementShape::Box,
            ElementShape::RoundedBox,
            ElementShape::Circle,
            ElementShape::Ellipse,
            ElementShape::Hexagon,
            ElementShape::Diamond,
            ElementShape::Cylinder,
            ElementShape::Bucket,
            ElementShape::Pipe,
            ElementShape::Person,
            ElementShape::Robot,
            ElementShape::Folder,
            ElementShape::WebBrowser,
            ElementShape::Window,
            ElementShape::Terminal,
            ElementShape::Shell,
            ElementShape::MobileDevicePortrait,
            ElementShape::MobileDeviceLandscape,
            ElementShape::Component,
        ];
        let mut s = scene();
        s.boundaries.clear();
        s.edges.clear();
        for shape in shapes {
            s.items[0].shape = shape;
            let painted = painted(&s, None);
            assert!(
                painted.iter().any(
                    |p| !matches!(p, Shape::Rect(r) if r.fill == Color32::from_rgb(255, 255, 255))
                ),
                "{shape:?} must paint a body, got {} shapes",
                painted.len()
            );
        }
    }

    #[test]
    fn point_at_walks_the_arc_length() {
        let points = vec![pos2(0.0, 0.0), pos2(100.0, 0.0), pos2(100.0, 100.0)];
        assert_eq!(point_at(&points, 0.0), Some(pos2(0.0, 0.0)));
        assert_eq!(point_at(&points, 0.25), Some(pos2(50.0, 0.0)));
        assert_eq!(point_at(&points, 0.75), Some(pos2(100.0, 50.0)));
        assert_eq!(point_at(&points, 1.0), Some(pos2(100.0, 100.0)));
        assert_eq!(point_at(&[], 0.5), None);
        // Degenerate (zero total length): the single vertex.
        let flat = vec![pos2(5.0, 5.0), pos2(5.0, 5.0)];
        assert_eq!(point_at(&flat, 0.5), Some(pos2(5.0, 5.0)));
    }

    #[test]
    fn place_label_plate_clears_claims_downwards() {
        // Untouched by a claim it does not touch: byte-identical spot.
        let claim = erct(0.0, 0.0, 100.0, 40.0);
        let clear = erct(200.0, 0.0, 100.0, 30.0);
        assert_eq!(place_label_plate(clear, &[claim]), clear);
        // Covered: dropped below the claim with the clearance gap.
        let covered = erct(10.0, 20.0, 50.0, 40.0);
        let placed = place_label_plate(covered, &[claim]);
        assert_eq!(placed.min.y, 40.0 + LABEL_CLEAR_PX);
        assert!(!placed.intersects(claim));
        // A third plate STACKS below the second: the shared midpoint a
        // pair of parallel arrows painted at is a claim too.
        let third = place_label_plate(covered, &[claim, placed]);
        assert!(third.min.y >= placed.max.y + LABEL_CLEAR_PX);
        assert!(!third.intersects(placed) && !third.intersects(claim));
    }

    #[test]
    fn parallel_arrow_labels_stack_instead_of_overlapping() {
        // Auto layout routes several arrows between one pair of boxes
        // through (near-)identical midpoints — the labels must not
        // paint one on top of the other (the reported bug).
        let mut s = scene();
        let second = Edge {
            id: Id::new("e2"),
            label: Some("Sends".to_string()),
            ..edge(vec![(175.0, 75.0), (900.0, 75.0)])
        };
        s.edges = vec![edge(vec![(175.0, 75.0), (900.0, 75.0)]), second];
        let shapes = painted(&s, None);
        let rect_of = |needle: &str| {
            shapes
                .iter()
                .find_map(|shape| match shape {
                    Shape::Text(text) if text.galley.text().contains(needle) => {
                        Some(text.visual_bounding_rect())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no galley for {needle}"))
        };
        let first = rect_of("Uses");
        let later = rect_of("Sends");
        assert!(
            !first.intersects(later),
            "parallel labels overlap: {first:?} vs {later:?}"
        );
        assert!(later.min.y > first.min.y, "the later plate stacks below");
    }

    #[test]
    fn label_over_a_box_drops_below_it() {
        // A midpoint INSIDE a box: the label dodges the element's own
        // plate instead of painting through its name and metadata.
        let mut s = scene();
        s.edges = vec![edge(vec![(50.0, 75.0), (300.0, 75.0)])];
        let shapes = painted(&s, None);
        // The fixture box spans world (0,0)..(350,150) at scale 1.
        let tops: Vec<f32> = shapes
            .iter()
            .filter_map(|shape| match shape {
                Shape::Text(text)
                    if text.galley.text().contains("Uses")
                        || text.galley.text().contains("HTTPS") =>
                {
                    Some(text.visual_bounding_rect().min.y)
                }
                _ => None,
            })
            .collect();
        assert_eq!(tops.len(), 2, "label + metadata lines painted");
        assert!(
            tops.iter().all(|y| *y > 150.0),
            "both lines clear the box bottom (150): {tops:?}"
        );
    }

    #[test]
    fn slide_title_right_clears_placed_names() {
        // A name that touches nothing keeps its corner exactly.
        let claim = erct(0.0, 0.0, 100.0, 30.0);
        let clear = erct(200.0, 5.0, 60.0, 30.0);
        assert_eq!(slide_title_right(clear, &[claim]), 0.0);
        // A name sharing the claim's corner slides right past it, to the
        // claim's trailing edge + clearance.
        let shared = erct(6.0, 2.0, 80.0, 20.0);
        let shift = slide_title_right(shared, &[claim]);
        assert_eq!(shift, claim.max.x - shared.min.x + LABEL_CLEAR_PX);
        assert!(!shared.translate(Vec2::new(shift, 0.0)).intersects(claim));
        // A cascade of names on the same corner STACKS rightwards.
        let second = erct(6.0, 2.0, 80.0, 20.0).translate(Vec2::new(shift, 0.0));
        let third = slide_title_right(erct(6.0, 2.0, 80.0, 20.0), &[claim, second]);
        assert_eq!(third, second.max.x - 6.0 + LABEL_CLEAR_PX);
    }

    #[test]
    fn nested_boundary_names_slide_past_each_other() {
        // Issue #2: a nested frame unions to the parent's edge, so the
        // top-left child SHARES the parent's corner — both names used to
        // paint at the same pixels and mash (the reported deployment
        // view overlap).
        let mut s = scene();
        s.items.clear();
        s.edges.clear();
        let parent = Boundary {
            id: "deployment:parent".to_string(),
            label: "Production infrastructure".to_string(),
            metadata: Some("[Deployment Node]".to_string()),
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 900.0,
                height: 900.0,
            },
            ..boundary_fixture()
        };
        let child = Boundary {
            id: "deployment:child".to_string(),
            label: "Dispatcher workstation".to_string(),
            metadata: Some("[Deployment Node]".to_string()),
            rect: Rect {
                x: 20.0,
                y: 20.0,
                width: 430.0,
                height: 230.0,
            },
            ..boundary_fixture()
        };
        // Scene order puts the CHILD first: placement must sort the
        // frames (outer first), not trust it — the parent keeps the
        // corner and the child's name slides right of the parent's.
        s.boundaries = vec![child, parent];
        let shapes = painted(&s, None);
        let rect_of = |needle: &str| {
            shapes
                .iter()
                .find_map(|shape| match shape {
                    Shape::Text(text) if text.galley.text().contains(needle) => {
                        Some(text.visual_bounding_rect())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no galley for {needle}"))
        };
        let outer = rect_of("Production infrastructure");
        let inner = rect_of("Dispatcher workstation");
        assert!(
            !outer.intersects(inner),
            "nested names overlap: {outer:?} vs {inner:?}"
        );
        assert!(
            inner.min.x > outer.max.x,
            "the nested name slid right of the outer frame's name: {outer:?} {inner:?}"
        );
    }

    /// A deployment-node frame with no members' styling — the fields
    /// the fixture scenes override wholesale.
    fn boundary_fixture() -> Boundary {
        Boundary {
            kind: BoundaryKind::DeploymentNode,
            id: String::new(),
            label: String::new(),
            metadata: None,
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
            members: Vec::new(),
            background: "#ffffff".to_string(),
            stroke: "#888888".to_string(),
            stroke_width: 2,
            border: LineStyle::Solid,
            color: "#555555".to_string(),
            font_size: 24,
            opacity: 100,
        }
    }
}
