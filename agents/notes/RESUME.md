# RESUME — session checkpoint (updated 2026-12-09, **ON BRANCH `4-unable-to-uncheck-route-verticies-unable-to-press-buttons-in-auto-layout` (tracks origin; cut from main AFTER PR #10, so it CARRIES the merged issue-#1/#2/#3 fixes): GitHub issue #4 RESOLVED locally — "cannot uncheck Route vertices" was the #3 re-seed bug (already fixed via PR #10; re-verified nothing else re-seeds), and the dialog now explains itself: hover text on "Route vertices" + disabled-hover reasons on the Align/Space buttons. Gate green, committed below. NOT pushed (user's act). PHASE 7 CLOSED on main — waves M0…M7 all DONE; previous arcs: P6 CLOSED 2026-11-28, P5R CLOSED 2026-11-26, tag `v0.5.0` LOCAL. Never pushed — push/publish stay the user's call**)

## Current: issue #4 — un-uncheckable checkbox / disabled buttons (this branch)

Reported: the "Route vertices" checkbox cannot be unchecked, its purpose
is unclear, and some dialog buttons are disabled with no way to enable
them. Findings + fixes (all `shell/actions.rs`, gui-gated):

- **Un-uncheckable = the #3 re-seed bug** (dialog edits never written
  back, repaint reverted them) — FIXED ALREADY by PR #10, which this
  branch carries. Re-verified here: `seed_layout_params` fires only on
  startup / workspace take-over / view switch — NOT in the
  `edit_current_view` or `run_model_edit` funnels (they only
  `rebuild_scene`), so the checkbox now survives Apply and "Remember in
  view".
- **"Don't understand what this option should do"** → the checkbox got
  hover text: checked = the engine also adds arrow bend points so edges
  avoid the boxes; unchecked = boxes only, arrows stay straight
  (matches `generate_vertices`, layout.rs).
- **"Buttons disabled, nothing enables them"** → Align needs >=2
  selected boxes, Space >=3 — the hover tips said WHAT they do, never
  WHAT ENABLES them; added `on_disabled_hover_text` ("select at least
  two/three boxes"). "Remember in view" already explained itself.
  Align/Space are CANVAS-selection driven — no dialog setting can ever
  enable them, which is exactly the user's dead end.

CHANGELOG: one Added entry (dialog explains itself). No new test — the
write-back mechanism is covered by the #3 widget tests, this change is
pure help text; `too_many_lines` got the house-style justified allow.

## Prior: issue #3 — "Wrong validation in Automatic Layout" (merged via PR #10)

"I can write anything but numbers" was TWO bugs: the per-frame dialog
copy with no write-back (repaints re-seed; the live-updating
`DragValue` edit buffer is wiped by the value mismatch → typed digits
die keystroke by keystroke, letters never parse so they sit in the
field) + no character gate. Fixed by `self.layout_params = params;` in
the dialog body + `integer_drag` (pre-widget `Text`/`Paste` digit
filter, previous-frame focus flag in `ui.data` temp). Headless widget
tests (`egui::Context::run_ui` frames + `drop_without_applying_deltas`)
drive the real widget: digits update 100→4→42, letters/paste never
enter. Egui mechanics paid in `pitfalls/egui-dragvalue-digit-filter.md`
(context lock NOT re-entrant, `Id::unique`, filter-before-widget, …).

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
