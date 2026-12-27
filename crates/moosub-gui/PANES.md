# Panes

The window (`src/window.rs`) is made of panes: one module each, so they
can be ported side by side. A pane is a struct implementing
`pane::Pane`; a popup also implements `pane::Popup`.

## The API (`src/pane.rs`)

- `new(setup: &mut PaneSetup)`: built once. `setup.core` is the editor
  as it starts; `setup.buses` are the session's event buses, to
  subscribe to an event the topics are too coarse for (a callback
  cannot borrow the pane: send into a channel and call
  `repaint.waker()`, as `audio.rs` does); `setup.repaint` is kept for
  later wake-ups; `setup.render_state` is wgpu's device, queue and
  renderer: a pane that paints with wgpu builds its pipeline in `new`
  and keeps it in `render_state.renderer.write().callback_resources`,
  where its paint callback's `prepare` and `paint` find it (see
  `spikes/video`, `spikes/spectro`).
- `topics() -> Topic`: what the pane shows. After each pump, a pane
  whose topics meet what changed gets `refresh(topics, &Core)`, where
  it rebuilds its view of the core. Also called once with `Topic::ALL`.
- `ui(&mut Ui, &mut PaneCx)`: paints into `ui.max_rect()` and handles
  the pointer. Paint from what `refresh` kept; `PaneCx` gives the
  session (`core()`, `core_mut()`), `run(":command")`, `touch(topics)`
  after changing the core directly, the colours and `repaint`.
- `Popup::is_open(&Core)`: shown centred over the middle while true,
  in the mode's overlay colours, with a 2-point frame; `extra_height(width)`
  makes it taller, `width` being the popup's inside. The popup is
  modal: the window keeps clicks from the panes under it.

Rules:

- No polling. Changes arrive as topics or bus events; worker threads
  send results over a channel and call `repaint.waker()`; timers use
  `repaint.after(delay)`.
- Colours come from `cx.colors` (`colors::ThemedColors`, one instance,
  rebuilt by the app when the theme changes). Never build one, never
  derive a colour while painting: add a `palette.ui.*` line to both
  `themes/*.txt` files, and `colors.<name>` exists at the next build.
- Keys never reach a pane: every key goes to the editor
  (`keys::take_keys`), and the panes show the result. IME events go to
  `editors::ime::Ime`, which the window runs once per frame (below).

## Media

The app owns the players: `setup` opens each document's video with
moosub-ffmpeg's player (audio out, A/V sync on the audio clock, as
`spikes/video`), and the app calls `core.editor.services.media.drive()` every
turn, which syncs the active player, takes in what it reported
(position, pause, errors) and wakes the window on each player event.
The video and audio panes never touch the player: they read
`core.editor.services.media.shown()` (the frame, subtitles, fonts, crop),
`position_ms()` and `playback`, and play, seek and pause through
commands (`cx.run`). Neither edits `setup.rs` nor `app.rs`.

What the player shows over the video is the core's preview
(`media::preview`, Python's `preview_subs`): each `Session::pump` builds
the active document's ASS once per edit, its scripts' postprocess run
through the `ScriptRunner` (`setup` installs `ScriptPreview`), and hands
it with the `Video Crop` and fonts directory to the player, which puts
them in `Shown`. With a player a script not worked out yet runs on
moosub-lua's `Background` thread (Python's `previewing()`): the line
shows its last result or itself until the thread posts a reload. The
video pane draws only that, libass laying it out over the whole pane
with the letterbox as margins (cut at the picture, as mpv did); headless `save_screenshot --with-subs`
draws the same preview, waiting for the scripts. The video's
sample aspect comes from `media.host()?.sample_aspect()`.

The video band and its scene cuts live in the core, as in Python's
session: `setup` installs the band (`Options::video_band`), filled from
ffmpeg on its worker and cached on disk, and it follows the active
document with the players. The same `media.drive()` takes in the cuts
the band has found so far (`media.scene_cuts()`, in ms) and reports
`Topic::MEDIA` when they change; the checkers read them there. While the
band fills, the app wakes every `media.next_wake()` to take them in, and
it stops the band's worker on exit so it saves. `audio.rs` only reads
the band: `media.video_band()?.active_cache()` for `stripes` and
`request_frames` (the frames in view first). The grid's problem column
rebuilds on `MEDIA` too, building the checkers' `Environment` with
`media.scene_cuts()` and `media.frame_times()` as `moosub-app`'s
`checks.rs` does.

## Input methods

`editors/ime.rs` asks egui for the input method while the editor takes
text (`editor.takes_text()`: insert mode and the command line), routes
the preedit to the seat the mode types into and types a commit with
`editor.type_text`, as a key would. A seat implements `ImeSeat`
(`set_preedit`, `caret_rect`, `text_rect`): the footer's command line
does; the field editor's stub does, with its caret at the field's
start until the IME worker lays out its text and hands the real caret.

## Grid duties from Python's window

- The grid tells the core its visible rows on resize
  (`_sync_viewport_height`: `notify_resize`); a resize makes
  `VIEWPORT | MEDIA` stale (the rows, the spectrogram's width).
- A click that moves the current line runs the same sync a key would
  (`sync_merged_edit`, `sync_timing_selection`) through `cx.run`.
- The grid shows the field editor with `FieldEditor::show(ui, cx,
  field_rect)` in the current row; the stub shows it in a strip.
- Nothing allocates per frame on a steady screen: rebuild text in
  `refresh`, cache galleys (see `footer.rs`). `memory_gui_shell.rs`
  measures the window's refresh; add a pane's per-frame path there.
- Port the Python tests of the module; the module doc names its source.

## Who owns what

| Module | Python source | Owns |
| --- | --- | --- |
| `grid.rs` | `grid.py`, `models.py` | the subtitle grid; hosts the field editor in the current row |
| `editors/field.rs` | `field_editor.py` | the inline text editor |
| `editors/ime.rs` | `ime.py` | the input method: preedit and candidate window, for the field editor and the command line (done; the field editor's caret is its worker's) |
| `editors/text_list.rs` | `text_list_popup.py` | the overlay popup (help, lists), open while `editor.modal.overlay` is set |
| `editors/metadata.rs` | `metadata_editor.py` | the `:metadata` popup |
| `styles.rs` | `styles_editor.py`, `style_preview.py` | the `:styles` popup and its preview strip (`extra_height`) |
| `video.rs` | `video.py` | the video (from `media.shown()`, YUV on wgpu) and its subtitles; the window draws the border |
| `audio.rs` | `spectrogram.py`, `timeline.py` | the right column: spectrogram over the video band and snapshot strip; the spectrogram's bin manager (following `buses.session`); it reads the video band from `media.video_band()` and never owns it |

The dependencies the panes need are in `Cargo.toml` already, so no
pane edits it or `Cargo.lock`: wgpu through eframe (`eframe::wgpu`,
`eframe::egui_wgpu`), `bytemuck` for vertex and uniform structs,
`moosub-ffmpeg` for the spectrogram bins' source, `moosub-render` (libass)
for the subtitles over the video. They sit in cargo-shear's `ignored`
list until used: the pane that first uses one takes it off.

A worker may split its module into a directory (`styles/mod.rs`,
`styles/preview.rs`) without touching anyone else's files. Wiring a
popup's `is_open` to new core state is the popup's own change.

## The shell (done)

`app.rs` runs the loop (keys, media, pump, refresh, autosave,
clipboard, close guard) and flashes plugin and check failures;
`window.rs` the layout, tabs, title and the IME's frame; `layout.rs` the
splitters and popup maths; `footer.rs` the footer; `keys.rs` key
tokens; `colors.rs`/`palette.rs` the theme; `clipboard_sync.rs` the
OS clipboard; `dpi.rs` the `ui.scale` zoom; `fonts.rs` the CJK font.
