# moosub-export: baking a document in

`moosub-export` writes a document's languages as `.ass` files without the
editor, for release tools (`oc mux`, `oc preview`), byte for byte as
`bubblesub2.export` does. `moosub export ...` is the same program.

```
moosub-export FILE LANG... [-o DIR] [--fonts-dir DIR] [--progress]
```

- `FILE` is a `.moo` or `.bsub`. Its `[scripts]`, and those of the files
  its `Include:` header names, must be Lua; Python scripts are refused
  before anything is written, naming the file to migrate to `.moo`/Lua.
- It writes `DIR/<stem>.<lang>.ass` for each `LANG`, the name the
  editor's `:export` gives (older versions wrote `<stem>-<lang>.ass`).
  `DIR` defaults to the current directory, and is created. It prints each
  path written on stdout, one per line, and `overwrote PATH` on stderr
  for each file that was there already.
- `--progress` prints `progress DONE TOTAL` to stderr, flushed, first
  `progress 0 TOTAL`, then again as each scripted line (a Dialogue with a
  postprocess, over every language) is done.
- `--fonts-dir DIR` overrides the `fonts_dir` setting.

It uses the user's settings file (`fonts_dir`, `autobreak`,
`trust_all_scripts`), the trust file and the script cache, so output is
byte-identical to the editor's `:export` for the same document.

Exit codes:

| code | meaning |
| ---- | ------- |
| 0 | every language written |
| 1 | failed: `moosub-export: <error>` on stderr; nothing is written for the language that failed or after it. Missing file or language, scripts not trusted, a script that errors, Python scripts, autobreak on but libass cannot measure. |
| 2 | wrong arguments: usage and `moosub-export: error: <why>` on stderr |

Unlike the editor, it never writes a scripted line as it is: a release
cannot silently lose its effects. Scripts run if `trust_all_scripts` is on
(off by default) or were trusted before (`:trust_scripts` in the editor).

Scripts that read video frames or autobreak with a video's shape need
ffmpeg and ffprobe; build without the default `video` feature to leave
them out.
