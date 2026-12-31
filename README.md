<p align="center">
  <img src="docs/assets/splash.png" width="460" alt="moosub">
</p>

<p align="center">
  A keyboard-driven subtitle editor for translating and timing anime,<br>
  with every language of an episode in one file.
</p>

![moosub with an episode of Mahou no Mako-chan open: the video with its English subtitle, the spectrogram with the lines' boundaries, and the grid with en, pl and ja side by side](docs/assets/screenshot.png)

## What it does

Translating a show into several languages usually means one `.ass` file
per language per episode, and they drift apart. moosub keeps one file per
episode: each line holds the Japanese, every translation and a note under
one start and end, side by side in the grid. Retime a line once and every
language follows. `moosub export` writes the `.ass` files when you
release ([export](docs/EXPORT.md)).

- You time against a spectrogram with keyframes and scene cuts drawn on
  it, and boundaries snap to them. Karaoke is timed per syllable, and
  `:snap` fits a shared opening or ending onto each episode's cuts.
- Editing is modal like vim, in the grid (`d3j`, `P`) and inside a line
  (`ci"`): a subtitle is vim's line and its `\N` rows the screen lines,
  so `j` goes by subtitle and `gj` by row. `/` searches every column
  and takes the cursor to the match, `/mako/@a` only the actors, `/foo/e`
  lands on the match's end as vim (`:set search_all_columns=false` keeps
  it in the column being edited, and `/foo/@` flips that for one search;
  see docs/SEARCH.md).
  Everything else is one of
  200-odd `:` commands, with counts, ranges and completion. New to
  modal editing? `:tutor` walks through it; coming from Aegisub,
  [AEGISUB.md](docs/AEGISUB.md) maps the habits over, and
  [BINDINGS.md](docs/BINDINGS.md) lists every key.
- The grid colours reading speed as you type, and the problems list
  collects spelling mistakes in every language, unclosed quotes and a
  show's own checks.
- The preview is ffmpeg plus libass, the renderer most players use, so it
  shows what the release will.
- Most built-in commands are Lua, on the same [API](docs/lua-api.md)
  plugins get. A document's own scripts (effects, checks) run once you
  `:trust_scripts` them.
- When git or another tool writes the open file, moosub merges the change
  in instead of overwriting it, and `:conflicts` lists where it kept your
  side.

## Why does this exist???

Aegisub is a LEGEND and if you say otherwise I will find you. But it
doesn't speak vim, and my fingers physically cannot speak anything else.
I tried. They just type `:wq` at people. Emacs people are like from
another planet to me. A pretty planet, a cozy planet, A FAR AWAY planet.

So I wrote [bubblesub](https://github.com/bubblesub/bubblesub), which spoke some vim and was made entirely of
Python, and Python is SLOW. Have you ever seen a python run? No. Because
it can't, not even after I bolted C extensions onto it. Also I use Arch
btw, so PyQt5 died on every single `pacman -Syu`, screaming about some
dynamic nantoka it couldn't link. Then "real life" happened, I quit
subbing, and it was insufferable.

Now I'm back, and it's 2026, so I asked the robots to rewrite it in Rust
and they just... did?? I said "make it fast" and they said "ok" and now
it's FAST. People keep telling me about lifetimes. My lifetime is fine,
thanks. It's `'static`. I'm eternal.

In the rewrite, moosub became what it was always meant to be: a vim
state machine that happens to play anime. Not "vim-inspired". Not "has
a vim mode". VIM. Counts, operators, motions, text objects. `d3j` your
subtitles. `ci"` your dialogue. The mouse belongs in a drawer, or in
your normie friends' setups.

Yes, it's a GUI. Video in a terminal is still too wonky, I tried. Sob. Maybe
one day 🎀

And it's called moosub and comes in pink because I like ichigo milk. That's it.
That's the lore.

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
