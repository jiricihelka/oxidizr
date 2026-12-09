# egui DragValue digit-filter — re-seed eats digits; event filters run BEFORE the widget

Paid 2026-12-09 on issue #3 (separation fields, `shell/actions.rs`; egui 0.37).

- **"Anything but numbers" was TWO bugs.** The layout dialog kept
  `let mut params = self.layout_params;` per frame with NO general
  write-back (since P3 — Apply-only caching), so repaints undid every
  edit. `DragValue` defaults to `update_while_editing(true)`: a typed
  DIGIT updates the value, the re-seed makes `edit_state.value !=
  old_value`, egui drops the EditState → buffer resets → digits vanish
  keystroke by keystroke. A letter never parses → no mismatch → it just
  sits there. Fix = write back `self.layout_params = params;` in the
  dialog body (Apply/Remember stay the RUN/PERSIST points).
- **Filter events BEFORE `ui.add`**: `TextEdit` reads `filtered_events`
  during its own pass, so retaining after the widget is one keystroke
  too late. Gate on the PREVIOUS frame's focus (flag in `ui.data`
  `get_temp`/`insert_temp` — temp data persists across frames).
- `Event::Text` alone is not enough: paste is `Event::Paste`; empty
  `Text("")` (IME) must pass. Digits-only = `is_ascii_digit`.
- **The egui context lock is NOT re-entrant**: `response.has_focus()`
  inside `ui.data_mut(…)` deadlocks (10 s RwLock debug panic). Read the
  bool, then lock.
- Headless widget tests (0.37): `ctx.run_ui(RawInput, |ui| …)` (the old
  `run` is gone; panels take `&mut Ui`); ALWAYS end with
  `output.drop_without_applying_deltas()` or the next frame deadlocks.
  `memory.request_focus(id)` grants focus WITHOUT select-all — clear the
  buffer with Backspace events to emulate a click+type. Buffer evidence:
  walk `output.shapes` → `Shape::Text`/`Shape::Vec` → `galley.text()`.
- Gui shell code has no quartet coverage; `cargo test -p oxidizr-viewer
  --features gui` runs such tests headless; the gui leg lints them.
