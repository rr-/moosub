# Panes

The window (`src/window.rs`) is made of panes: one module each, so they
can be ported side by side. A pane is a struct implementing
`pane::Pane`; a popup also implements `pane::Popup`.

## The API (`src/pane.rs`)

- `new(setup: &mut PaneSetup)`: built once. `setup.core` is the editor
  as it starts; `setup.buses` are the session's event buses, to
  subscribe to an event the topics are too coarse for; `setup.repaint`
  is kept for later wake-ups.
- `topics() -> Topic`: what the pane shows. After each pump, a pane
  whose topics meet what changed gets `refresh(topics, &Core)`, where
  it rebuilds its view of the core. Also called once with `Topic::ALL`.
- `ui(&mut Ui, &mut PaneCx)`: paints into `ui.max_rect()` and handles
  the pointer. Paint from what `refresh` kept; `PaneCx` gives the
  session (`core()`, `core_mut()`), `run(":command")`, `touch(topics)`
  after changing the core directly, the colours and `repaint`.
- `Popup::is_open(&Core)`: shown centred over the middle while true,
  in the mode's overlay colours; `extra_height(width)` makes it taller.

Rules:

- No polling. Changes arrive as topics or bus events; worker threads
  send results over a channel and call `repaint.waker()`; timers use
  `repaint.after(delay)`.
- Colours come from `cx.colors` (`colors::ThemedColors`, one instance,
  rebuilt by the app when the theme changes). Never build one, never
  derive a colour while painting: add a `UiPaletteSettings` field.
- Keys never reach a pane: every key goes to the editor
  (`keys::take_keys`), and the panes show the result. IME events stay
  in egui's input for the text panes.
- Nothing allocates per frame on a steady screen: rebuild text in
  `refresh`, cache galleys (see `footer.rs`).
- Port the Python tests of the module; the module doc names its source.

## Who owns what

| Module | Python source | Owns |
| --- | --- | --- |
| `grid.rs` | `grid.py`, `models.py` | the subtitle grid; hosts the field editor in the current row |
| `editors/field.rs` | `field_editor.py` | the inline text editor |
| `editors/ime.rs` (new) | `ime.py` | preedit and candidate window for the field editor and the command line (`Footer::preedit`) |
| `editors/text_list.rs` | `text_list_popup.py` | the overlay popup (help, lists), open while `editor.overlay` is set |
| `editors/metadata.rs` | `metadata_editor.py` | the `:metadata` popup |
| `styles.rs` | `styles_editor.py`, `style_preview.py` | the `:styles` popup and its preview strip (`extra_height`) |
| `video.rs` | `video.py` | the video and its subtitles; the window draws the border |
| `audio.rs` | `spectrogram.py`, `timeline.py` | the right column: spectrogram over the video band and snapshot strip |

A worker may split its module into a directory (`styles/mod.rs`,
`styles/preview.rs`) without touching anyone else's files. Wiring a
popup's `is_open` to new core state is the popup's own change.

## The shell (done)

`app.rs` runs the loop (keys, pump, refresh, autosave, clipboard,
close guard); `window.rs` the layout, tabs and title; `layout.rs` the
splitters and popup maths; `footer.rs` the footer; `keys.rs` key
tokens; `colors.rs`/`palette.rs` the theme; `clipboard_sync.rs` the
OS clipboard; `dpi.rs` the `ui.scale` zoom; `fonts.rs` the CJK font.
