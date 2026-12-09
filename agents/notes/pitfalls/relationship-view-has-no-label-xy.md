# RelationshipView has NO label x/y — the format's label dial is `position` (0–100)

Paid 2026-12-09 while scoping "manual label positioning" (follow-up of issue #1).

- `RelationshipView.java` @ monorepo `ad34036` (oracle lib 6.2.4) carries **no
  x/y fields**; its only label dial is `position` Integer `0..=100` — "the
  position of the annotation along the line", `@JsonInclude(NON_NULL)`.
  `copyLayoutInformationFrom` copies vertices/position/routing/jump — no x/y.
  The format CANNOT persist a free label position; an invented field would be
  silently dropped on the official tooling's next save (bad deviation).
- The pinned DSL has NO view-positioning keywords either (oracle parser:
  a view body accepts only `include, exclude, autolayout, default, animation,
  title, description, properties`; `element X { x y }` / `relationship X -> Y`
  blocks are rejected). Zero occurrences in the 107-fixture corpus.
- Gap found: the viewer scene honors only the STYLE position
  (`scene/mod.rs`: `label_position: style.position.unwrap_or(50)`); the
  per-view `RelationshipView.position` (modeled in core, round-tripped by the
  json reader+writer) is NOT applied. Fix with/before any manual-placement UI;
  style-vs-view precedence decided from `structurizr-ui.js` (COMPAT rule).
- Agreed shape (user sign-off 2026-12-09, deferred): drag the label ALONG its
  route → write `RelationshipView.position`; label hit rects come free from
  the paint-time dodge pass (`paint.rs place_label_plate`). Backlog: PLAN.md
  "Post-7 backlog".
