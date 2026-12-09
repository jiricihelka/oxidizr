# RESUME — session checkpoint (updated 2026-12-09, **ON BRANCH `3-wrong-validation-in-automatic-layout` (tracks origin; carries the merged issue-#1/#2 fixes via PRs #8/#9): GitHub issue #3 "Wrong validation in Automatic Layout" RESOLVED locally — the layout dialog writes its state back (numbers survive typing) and its separation fields take digits only, gate green, committed below. NOT pushed (user's act). PHASE 7 CLOSED on main — waves M0…M7 all DONE (`f14b7b0` plan, `387f452` M0 … `a340d2b` close; no tag by design). Previous arcs: P6 CLOSED 2026-11-28 (`9c4a4bf`…`41f9ddf`, no tag); P5R CLOSED 2026-11-26, tag `v0.5.0` LOCAL. Never pushed — push/publish stay the user's call**)

## Current: issue #3 — "Wrong validation in Automatic Layout" (this branch)

Reported: "should allow to write numbers and forbid any other chars.
Currently I can write anything but numbers." Literally TRUE — TWO bugs
in the layout dialog (`shell/actions.rs`, gui-gated):

1. **Numbers could not be entered.** The dialog ran on
   `let mut params = self.layout_params;` per frame with NO general
   write-back (Apply/Remember cached only), so repaints re-seed it.
   `DragValue` updates live (`update_while_editing` default true): a
   digit moves the value, the re-seed mismatches `EditState.value`, egui
   resets the buffer — the digit dies keystroke by keystroke. Letters
   never parse, so they survived. Fix: `self.layout_params = params;`
   right after the widget row; Apply/Remember stay the RUN/PERSIST
   moments (`run_layout` never re-seeds — verified).
2. **Nothing else was forbidden.** `integer_drag` (salt-keyed, ids via
   `ui.data` temp) filters `Event::Text`/`Event::Paste` to all-ASCII-
   digits — BEFORE `ui.add` (TextEdit consumes events during its own
   pass; post-add retain is one keystroke late), gated on the PREVIOUS
   frame's focus. Keys/pointer/drag flow through.

Both fixes verified by the shell's first WIDGET test
(`integer_drag_types_digits_and_eats_letters`: headless `egui::Context`
`run_ui` frames, `request_focus`, Backspaces + typed digits update the
value 100→4→42, letters/paste never enter the buffer) plus the predicate
test `integer_edit_takes_digits_and_refuses_the_rest`. They RUN via
`cargo test -p oxidizr-viewer --features gui` (headless); the gui leg
lints them; the plain `test` leg never compiles gui. All egui mechanics
paid in `pitfalls/egui-dragvalue-digit-filter.md` (lock NOT re-entrant,
`drop_without_applying_deltas`, filter timing, …).

## Prior: issue #2 — "Overlaping text in diagram name" (merged here via PR #9)

Reported: deployment-view node NAMES mash into each other. Root cause
(reproduced headless, DSL of nested `deploymentNode`s + auto layout): a
boundary frame is the member union + `BOUNDARY_PADDING`, so a nested
frame shares the PARENT's top-left corner exactly — and
`paint_boundary` painted both names at `corner + (6, 2)` → glyph over
glyph. Fix (viewer-only, no format touch — bless stays NO-OP):

- `paint.rs`: new PRE-PASS `boundary_titles` — lays out each visible
  boundary's name block (label + metadata), processes frames OUTER
  FIRST (area descending, ties by id — NOT scene order), and
  `slide_title_right` shifts each deeper block straight RIGHT past
  every placed name (bounded 16 rounds, `LABEL_CLEAR_PX` clearance).
  Horizontal on purpose: the name must stay on its frame's top edge.
  `paint_boundary` now just stamps the pre-placed shapes; the placed
  rects still feed `claimed` (edge labels dodge them as before).
- A single boundary per corner (the common case) is placed
  BYTE-IDENTICALLY — all pre-existing tests and goldens passed
  unedited.
- Tests: `slide_title_right_clears_claims_downwards`-pair —
  `slide_title_right_clears_placed_names` (unit: clear keeps corner,
  shared corner lands claim-max.x + gap, cascade stacks) and
  `nested_boundary_names_slide_past_each_other` (fixture with child
  FIRST in scene order: parent keeps the corner, child name clears it).

## Prior: issue #1 — "Text overlaps" (merged here via PR #8)

- `paint.rs`: `paint_scene` keeps a `claimed: Vec<ERect>` occupancy
  list — element boxes + every painted galley (element/boundary text)
  claim space; each edge label lays out its galleys FIRST, sizes the
  plate (`label_plate` = old look exactly), and `place_label_plate`
  slides the plate straight DOWN past every claim (bounded 16 rounds,
  deterministic in paint/scene order); the placed plate then claims
  its spot, so parallel arrows' labels STACK.
- Tests: `place_label_plate_clears_claims_downwards`,
  `parallel_arrow_labels_stack_instead_of_overlapping`,
  `label_over_a_box_drops_below_it`.
- Deliberately NOT done (escalate only if the user asks): stored/
  draggable label positions — see "Post-7 backlog" in `plan/PLAN.md`
  (the format has NO label x/y; the dial is `position` 0–100; note
  `pitfalls/relationship-view-has-no-label-xy.md`).

## What P7 delivered (evidence in `build/PHASE_7.md` wave rows — do not re-derive)

- **dagre 0.1.2 is the DEFAULT layout engine** — pure Rust, crates.io,
  statically linked; NON-default `dagre` feature on `oxidizr-layout`
  (zero-dep library promise kept), viewer `default = ["dagre"]`,
  hand-written `Engine::default()` (`Layered` in `--no-default-features`
  builds). V1 determinism PROVEN before the flip (116 variants × 3
  in-process + 10 concurrent processes, bit-identical).
- **Compound boundary layout** (dagre parents; members stay in frames).
- **Pins**: overlay entries ARE pins, exact hold via Layered anchor
  clamps, Shift-click toggle while the dialog is open, "Apply (ignore
  pins)".
- **Per-view layout config** (`KEY_LAYOUT/<view>` cache + legacy global
  fallback) + **"Remember in view"** (five standard `automaticLayout`
  fields via `ModelCommand::SetAutomaticLayout`, one undoable step,
  plain `.json` only).
- **`edgeSeparation` honoured by BOTH engines** — Layered fans sit
  centred at the exact spacing when the side fits, equal slots
  otherwise, N=1 byte-unchanged.
- **`--layout-engine <layered|dagre|dot>`** on `oxidizr view` AND the
  viewer binary through the ONE `shell::run(file, theme, engine)` seam;
  unavailable request = default kept + dialog note; completions render
  it. dot stays frozen (feature + `$OXIDZR_DOT_BIN`, no new external
  dependency investment — P7-D9).
- Quality (blessed table, `KNOWN_CROSSING_REGRESSIONS = ["c4-like",
  "grid-120"]` gate): TOTAL crossings Layered 1490 / dagre-as-default
  1005 vs 1503 pre-P7; pierces 304→293/191; bends 3006→3002/498.
- Close leg results: full tier ok; doc-zero green after ONE real fix
  (public `apply_pinned` doc must not link the crate-private seam);
  windows/Wine green (dagre RUNS under Wine — V7); oracle 4+4+99+6 and
  export-verify 31 ×2 formats (TZ=UTC); bless NO-OP every wave; bench:
  dagre 1k unchanged, Layered +2.7–7.5% recorded (M5 µs-scale cost,
  R-5 gap stands).

## If a next session opens

- **Nothing is in flight.** P7 closed without a tag (by design, like
  P6); tags `v0.1.0…v0.5.0` LOCAL; never pushed.
- The user-side leftovers are NOT agent tasks: the manual GUI smoke
  lists written into the PHASE_7 wave rows (M1–M5) want an interactive
  pass; push/publish is the user's act.
- Next scope = whatever the user sets (roadmap `agents/plan/PLAN.md`;
  O2 was superseded by P7-D0). A new phase gets its `build/PHASE_N.md`
  planned first — charter says planning = questions + recorded
  decisions.
- Gates unchanged: EVERY commit `cargo xtask ci gui fmt clippy test
  refs` — FULL form, every leg named (pitfall
  `xtask-ci-steps-replace-defaults.md`); bless NO-OP = empty
  `git status --porcelain testdata/`; feature matrices
  (`oxidizr-layout --features dot-backend,dagre`,
  `oxidizr-viewer --features gui,dagre,dot-backend`) are clippy-clean
  but have NO CI leg — check before touching those crates.
- Quality harness re-bless: `UPDATE_EXPECT=1 cargo test -p
  oxidizr-layout --all-features --test layout_quality`; the V2 gates
  (dagre columns byte-unchanged unless the change is IN dagre code,
  verdict set unchanged, TOTAL improves) are enforced by the test
  itself only for crossings — check the rest manually.

## Pitfalls earned this phase (all also noted in wave rows/notes)

- Clap: a doc comment alone does NOT stop snake_case flattening
  (`layout_engine` → `--layoutengine`); pass explicit
  `long = "layout-engine"` (precedent `--ignore-layout`).
- `background` for the shell tool is a lowercase JSON boolean.
- Multi-line commit messages: write to a file, `git commit -F <file>`.
- Shipped-prose hygiene: no milestone ids / provenance narration in
  `crates/oxidizr-*/src` (the `refs` leg enforces).
- `cargo xtask ci <steps>` REPLACES the quartet — name every leg.
- rustdoc: a public item's doc may not intra-doc-link a
  `pub(crate)` item (doc-zero fails it) — plain code span instead.
- f64: `signum(0.0) == 1.0` (crossing tests must hand-roll the side
  test — note `f64-signum-zero-is-one.md`).
- dagre 0.1.2 cannot build `default-features = false` (ungated serde in
  `graph/json.rs`) — note `dagre-crate-json-feature.md`.

## Workflow (measured, `agents/notes/process/parallelism.md`)

- NO subagents by default (measured memory thrash; hard cap 3).
  Parallelize harness cycles via background shell jobs; two cargo jobs
  queue on the target-dir lock — chain in one background command; never
  poll background shells.
- Gate-log reading: `grep -c` exits 1 on zero matches — printed `0` is
  GREEN; verify `ci: all steps green` in the log body.
- Category B env: `$OXIDZR_STRUCTURIZR_BIN=/nix/store/
  5yil7chk3cjg3qmsabq1vzdxv0v4bwm0-structurizr-2026.10.26/bin/structurizr`
  (dev shell exports it), legs `TZ=UTC`, inside `nix develop
  --command …`, background only.
- Windows leg: `nix develop --command cargo xtask ci windows` (Wine,
  slow — full suite).
- `dist plan` = `nix develop --command dist plan` (not an xtask
  subcommand).
