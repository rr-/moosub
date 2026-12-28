<p align="center">
  <img src="docs/assets/splash.png" width="320" alt="moosub">
</p>

<p align="center">
  A keyboard-driven subtitle editor for translating and timing anime,<br>
  with every language of an episode in one file.
</p>

![moosub with an episode of Mahou no Mako-chan open: the video with its English subtitle, the spectrogram with the lines' boundaries, and the grid with en, pl and ja side by side](docs/assets/screenshot.png)

## What it does

A `.moo` document keeps each line's Japanese, its translations and a
note together under one set of times, so retiming a line retimes it in
every language. Export writes one `.ass` file per language.

Editing is modal, like vim: move with `j` and `k`, type in insert mode,
and run everything else from the `:` command line, with counts, ranges
and history.

Lines are timed on a spectrogram of the episode's audio, with keyframes
and scene changes marked on it. Starts and ends snap to them, and
karaoke can be timed syllable by syllable. The video preview decodes
with ffmpeg and renders with libass, so it looks the way the release
will.

While you type, the grid shows each line's reading speed, and the
problems list catches spelling mistakes, unclosed quotes and whatever
rules a document's own scripts add.

Most of the editor's commands are written in Lua, and so are plugins
and the effects a document carries (`postprocess:` on a line). Scripts
can read video frames, bend text as outlines and lay out furigana; the
[Lua API](docs/lua-api.md) lists what they can reach.

If another program writes the file while it's open, moosub folds the
change in with a three-way merge instead of overwriting it. And it runs
without a window too: `moosub run` executes commands and checks from a
shell, and `moosub export` bakes a document into `.ass` files for release
scripts
([export](docs/EXPORT.md)).

## A `.moo` file

```
[Script Info]
Video File: source/01.mkv
Languages: ja, pl, en
Editing: en
Include: common.moo

[Events]

0:07:12.015 0:07:15.185 Default | Mako
  ja: なによ私はもう15歳だわ
  pl: No i co? Mam już piętnaście lat!
  en: So what? I'm fifteen now!
```

Styles, includes (`common.moo` holds a show's shared styles and
scripts) and a `[scripts]` section in Lua sit alongside, as in an
`.ass` file.

## Building

moosub is a Rust workspace. On Linux it links the system's ffmpeg,
libass, fontconfig and freetype, and plays audio through PulseAudio.

```sh
cargo build --release -p moosub-app -p moosub-gui -p moosub-splash -p moosub-export
# or build and copy all four binaries to ~/.local/bin:
scripts/install.sh
```

Then open an episode:

```sh
moosub episode.moo
```

The Windows build links ffmpeg and libass statically; see
`scripts/build-windows.sh`.

## Command line

```
moosub [FILE...]                    open files in the editor
moosub run FILE -c CMD              run an ex command without a window
moosub run FILE --problems          print the problems list
moosub run --commands [QUERY]       list commands
moosub export FILE LANG... -o DIR   write each language as .ass
moosub --lua-api-docs               print the Lua API
```

## Contributing

Run `scripts/lint.sh` and `cargo test` before every commit. The
conventions are in [AGENTS.md](AGENTS.md), and
[RECIPES.md](docs/RECIPES.md) walks through the changes made most
often, such as adding a command.

## License

GPL-3.0-or-later; see [LICENSE](LICENSE).
