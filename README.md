<p align="center">
  <img src="docs/assets/splash.png" width="320" alt="moosub">
</p>

<p align="center">
  A keyboard-driven subtitle editor for translating and timing anime,<br>
  with every language of an episode in one file.
</p>

![moosub with an episode of Mahou no Mako-chan open: the video with its English subtitle, the spectrogram with the lines' boundaries, and the grid with en, pl and ja side by side](docs/assets/screenshot.png)

## What it does

Translating a show into more than one language usually means one `.ass`
file per language per episode, and they drift: one gets retimed, the
others don't. moosub keeps one file per episode instead. Each line holds
the Japanese, every translation and a note under a single start and
end, and the grid shows them side by side. Retime a line once and it is
retimed in every language. Switch the language you're editing and the
video and the reading speeds switch with it. `moosub export` writes the
`.ass` files when you release.

### Timing

You time against a spectrogram of the episode's audio, with keyframes
and scene cuts drawn over it, and a line's start and end snap to them.
Karaoke is timed syllable by syllable. Openings and endings can live in
one included file that every episode shares; `:snap` moves their lines
onto this episode's cuts where they land a frame or two off.

### Editing

It's modal the whole way down, like vim. In the grid, `d3j` deletes
four lines and `P` puts them back. Inside a line, `ci"` changes the
text between quotes, with the motions and text objects you'd expect.
Everything else goes through the `:` command line, which takes counts,
ranges and history and completes the 170-odd commands.

### Checking

The grid colours each line's reading speed as you type. The problems
list gathers spelling mistakes in every language, unclosed quotes and
whatever rules a show's own scripts add, and takes you to each one.
Japanese lines can carry furigana, read from a UniDic dictionary that
moosub fetches the first time it's needed.

The video is decoded by ffmpeg and its subtitles drawn by libass, the
renderer most players use, with the document's scripts already run.
What the preview shows is what the release will.

### Scripting

Most of the built-in commands are written in Lua, against the same
[API](docs/lua-api.md) plugins get. A document can carry Lua as well: a
show's shared file can add effects to lines (`postprocess:`), read video
frames, turn text into outlines and add its own checks. A document's
scripts only run once you `:trust_scripts` them.

### Working alongside other tools

If something else writes the file while it's open (a script, git,
another editor), moosub merges the change in three ways instead of
overwriting it, and `:conflicts` lists every place it kept your side,
where `t` takes the disk's instead. `moosub run` runs any command or the
checks without a window, and `moosub export` builds a release from a
shell ([export](docs/EXPORT.md)).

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
