# Lua parity with bubblesub2's Python scripting

What moosub's Lua (crates/moosub-lua) has to gain before it can do the work
the Mahou no Mako-chan subtitles do today in Python: the document scripts
in `~/oc/subs/mako/common.bsub` (`[scripts]`, lines 21-931), the plugins
in `~/work/priv/bubblesub2-plugins` (lint, karaoke, timing, transcribe,
translate, and the `bsub_jobs` they share), and furigana. It covers which
Rust natives keep Lua fast, how the API documents itself, and the order
of work.

Sources read: the files above, `bubblesub2/scripting.py`,
`bubblesub2/outlines.py`, `bubblesub2/media/video_frames.py`,
`bubblesub2/furigana.py`, `bubblesub2_qt/grid.py`, and in moosub
`crates/moosub-lua/src/*`, `crates/moosub-core/src/{scripting.rs,furigana.rs,jobs.rs}`,
`crates/moosub-render/src/outlines.rs` and `crates/moosub-ffmpeg/src/source.rs`.
Point counts and timings marked *est.* are estimates for round 2's
harness to replace with measurements.

## 0. How Mako uses the scripts

Every episode `Include:`s common.bsub. Lines name a function in their
`postprocess` field. The counts come from all `*.bsub` files under
`~/oc/subs/mako`:

| function | calls | where | kind |
|---|---|---|---|
| `mesh_warp` | 43 | episode titles, one per episode (e.g. 06 "Tears of Reunion", `mesh_warp(amp=5, wavelength=60)`) | outline warp |
| `sampled_color` | 5 | 02, 03 titles and series title | video sampling |
| `water_in` | 4 | 01 title (l. 33); `reverse=True, colored=True, speed=1.38` variants | outline warp (+ sampling) |
| `faded_follow` | 4 | 02 l. 1652/1658, 03 l. 1815/1821 (`colored=True`) | sampling + phase correlation |
| `water_title` | 2 | op1 (the 魔法の / マコちゃん series title) | outline warp, 2 layers + `\clip` |
| `follow_frame` | 2 | 01 l. 1262/1268 | phase correlation |
| `dimmed` | 2 | 02 l. 876 (`blur=4`), 03 l. 1872 | per-frame brightness |
| `sampled_color_fade` | 1 | 02 l. 33 (`power=0.5`) | sampling |
| `zoomed` | 1 | 04 l. 33 | sampling (mask extents) |
| `lint` | every line | the document's own checker (`ACTOR_STYLES`) | trivial |

The lines run 2.5 to 6 s, which is 60 to 145 frames at 23.976 fps. A
line has one source per language (pl, en), so each call runs once per
exported language. The Python caches frames per span (`_recent`, which
keeps 4) so that both languages share them.

## 1. Inventory

Cost classes:
- **L** means plain Lua is fine: per line or per frame, with small data.
- **N-pt** means per outline point times frames, which is 10^4 to 10^6
  operations per call. A native is wanted, mostly for the string building.
- **N-px** means per pixel times frames, which is 10^6 to 10^8 operations
  per call. A native is required.

### 1a. Document-script API (`bubblesub2.scripting`)

| Python capability | used by | moosub-lua today | cost |
|---|---|---|---|
| `Event(...)` yielded | all | HAVE: return a list of tables (`line.rs::events`) | L |
| `split_tags`, `tag_args`, `without_tags`, `shift_times` | all | HAVE: `moosub.*` (`engine.rs::helpers`) | L |
| `Line` fields `start/end/text/style/actor/layer/margins/effect/language/info/style_info/play_res` | all | HAVE, with Aegisub names (`start_time`, `end_time`) | L |
| `line.kind` | `lint` | PARTIAL: `comment` (bool), not `kind` | L |
| `line.video`, `line.video_crop` | every video effect | MISSING | L |
| `dataclasses.replace(line, text=...)` | `water_in(colored)`, `faded_follow` | MISSING: `ScriptLine` is a borrowed userdata. Needs `line:with{text=...}` | L |
| `Problem(start, end, msg)` from `lint(context)` | `lint` | HAVE (`LintProblem`, `LintContext`) | L |
| `text_outline(text, family, size, bold, italic, scale_x, scale_y, spacing, align, step, tolerance, keep_specks)` | `_placed_outline`, which feeds the 3 warps | MISSING in Lua. Rust exists: `moosub_render::outlines::text_outline` | N-pt (once per call, ×2 for the coarse version) |
| `Outline.contours/.width/.height` | warps | MISSING | N-pt if copied to Lua tables |
| `drawing(contours)` to a `\p1` string | warps, `water_title`'s `\clip` | MISSING in Lua. Rust exists: `outlines::drawing` | **N-pt, the hot spot** |
| per-point warp loops (`math.sin`, `cos`) | `mesh_warp`, `water_in`, `water_title` | Lua can do it, but slowly at these sizes | N-pt |
| `_normals` (per-point unit normal, signed area) | `water_title` | MISSING | N-pt (once) |
| `_between` (key interpolation), `_frame_cuts`, `_ass_rgb`, `_ass_color` | all | plain Lua | L |
| `video_frames(line, start, end, crop, size, matrix)` gives `Frames(times, pixels[F,H,W,3] u8)`, decoded by ffmpeg, cached on disk | all video effects | MISSING. moosub-ffmpeg decodes single playback frames (`FfmpegSource::video_frame`). There is no span, crop, scale or RGB API and no disk cache | N-px |
| module-level caches (`_RECENT`, `_SHIFTS`) | video effects | PARTIAL: a namespace lives per digest, but the preview's background runner has its own Lua state (`previewing.rs`), so frames would be decoded twice. The cache belongs in the native, shared by `Arc` | n/a |
| `re`, `dataclasses` imports | none (`re` is unused) | n/a | n/a |

### 1b. numpy in the Mako scripts, operation by operation

| function | data, at what size | numpy operations | native needed |
|---|---|---|---|
| `_burned` (behind `sampled_color`, `sampled_fade`, `sampled_color_fade`, `water_in(colored)`, `faded_follow`) | frames 480×270×3 u8. A 5.5 s title is 132 frames, about 51 MB | `(px >= low) & (px <= high)).all(-1)`: an RGB box test against `\1c` ± tolerance. Per-frame counts on `[::2, ::2]` (a quarter of the pixels), then `flatnonzero(rough >= max*0.98)` candidates and an exact recount, then `argmax` for the peak frame. Mask of the peak frame. A 4-neighbour erosion (`inner`) via shifted `&=`. Gathers `pixels[:, mask]` into F×N×3 f32 (N = text pixels, *est.* 2-10k). `kept.mean(axis=1)` gives one mean RGB per frame | box-test count, mask, erode, gather/mean |
| `sampled_fade` | the gather above, F×N×3 | `abs(text - text[peak]).sum((1,2)).argmax()` picks the faintest frame. `full = text[peak]-text[faint]`. Opacity per frame = `clip(((text - text[faint]) * full).sum((1,2)) / (full·full), 0, 1)`, a projection | L1 distance and projection per frame over the gather |
| `sampled_color_fade` | same | the same, separately for `[0..=peak]` and `[peak..]` | same natives, with a frame range |
| `zoomed` | frames 640×480×3 u8 | box mask per frame. `nonzero`, then `percentile(cols/rows, [1, 99])` (robust bbox), `frame[mask].mean(0)` (mean colour) | mask, percentile bbox, masked mean |
| `dimmed` | frames 96×54×3 u8 (tiny) | `pixels.reshape(F,-1).mean(1)`, then `clip(b / b.max())` | per-frame mean (trivial, but the pixels must not cross into Lua) |
| `follow_frame` / `_picture_shifts` | frames 960×540×3 u8. 59 to 91 frames is 92 to 141 MB | green channel as f32. Column and row means over all frames give the black-bar extents (`> dark`). A centre patch of at most 384 px, sized to `_quick` (2^k, 3·2^k, 5·2^k). Mean removal, a 2-D Hann window, `rfft2`, cross-power `S·conj(S0) / |…|`, `irfft2`, `argmax`, sub-pixel parabolic fit, wrap to ±half | phase correlation, whole. `rustfft` is already a moosub-core dependency |
| `_offsets`, `follow_frame`, `zoomed` | `frames.times` (F floats) | `np.diff(times).mean()` | none: Lua over a small array |
| `water_in`, `mesh_warp`, `water_title` | outline contours | none: pure-Python loops | see the N-pt rows |

Nothing needs a general n-d array. Every numpy result that reaches the
script logic is either a per-frame scalar or triple (F ≤ ~150), or one
mask.

### 1c. Plugins

| capability | plugin(s) | moosub-lua today | cost |
|---|---|---|---|
| ex command with args, count and range | all | HAVE: `moosub.command{...}` | L |
| `register_checker(text, language)`, a text-level checker | lint | PARTIAL: only `moosub.lint(context)`, the line level | L |
| `register_line_checker(context)` with `lines/index/language/styles/script_info/scene_changes_ms/frame_times_ms/document` | lint, transcribe (`check:` rows) | HAVE, except `context.document` | L |
| `Problem` with a fix (and `:fix`'s "safe" flag) | lint | PARTIAL: `fix` exists. Confirm `safe` | L |
| Python `re` with lookbehind and lookahead (`(?<=`, `(?<!`, `(?=`, `(?!` used 23 times), Unicode classes, `finditer` with spans | lint (38 regex sites) | MISSING: Lua patterns can't express these | L, given a native regex |
| `soft_broken_texts_now(document)` (autobreak) | lint `check_rows` | MISSING in Lua. Rust `autobreak.rs` exists | L |
| font coverage: `fc-match` / `fc-query` subprocess with `FONTCONFIG_FILE` pointed at the fonts dir | lint `check_fonts` | MISSING. Better as a native over `moosub_render::fonts::FontBook` than a subprocess | L |
| `styles_in_effect` (includes), `languages.arrange/text_of/NOTE` | karaoke, transcribe | MISSING | L |
| `session.audio.current_path`, `editor.time_selection`, `video.timecodes_ms`, `scene_changes_ms()`, `video_band.get_stripes` (only to report "% of cuts known") | timing, transcribe, karaoke | MISSING | L |
| background job: work off the UI thread, progress in the footer, `--stop` cancels, result applied on the UI thread as one undo step, `document_open` guard | timing, transcribe, karaoke, translate (`bsub_jobs.background`) | MISSING. Core has `jobs.rs` (`ProgressList`, `Poster`) | n/a |
| long-lived subprocess with pipes: `ssh host 'uv run job.py serve'` (JSON lines, kept warm, `ControlMaster`), `scp` uploads, `ffmpeg -map 0:a:0 -c copy`, `claude -p` (stdin/stdout, empty cwd) | bsub_jobs.remote, translate | PARTIAL: plugins get full `io`/`os`, but `io.popen` is one-way and blocking, and nothing is asynchronous | n/a |
| `configparser` (`remote.ini`, `translate.ini` in the config dir) | bsub_jobs, translate | MISSING (hand parsing is possible) | L |
| `json` | bsub_jobs, translate | MISSING | L |
| `tempfile`, `atexit` (stop the remote worker when the editor quits) | bsub_jobs, translate | MISSING (`on_quit` hook) | n/a |
| HTTP | none. translate uses the Claude Code CLI, not a web API. No Gemini call exists in these plugins | not needed for parity | n/a |
| `numpy` | timing (`np.arange`/`np.mean` over the band stripes) | trivial in Lua | L |
| the GPU worker (`worker/job.py`: pyannote, faster-whisper, Demucs, MMS, `placing.joblib`) | timing, transcribe, karaoke | **stays Python on the remote machine**. Lua only drives it over ssh | n/a |

## 2. Rust natives to add

These are a few userdata types with whole-array methods. A script never
gets per-pixel or per-point callbacks, and none of these types is a numpy
clone. All of them take the engine's deadline and check it between
frames or contours. The Lua hook can't interrupt a long native call
(`engine.rs` already notes that a long C call escapes the limit). Pixel
and point buffers are Rust allocations outside the 512 MiB Lua cap, so the
frame cache has its own byte budget.

### 2a. Outlines (moosub-render's `text_outline`/`drawing`, exposed)

```lua
---@class moosub.Outline       -- immutable; contours as flat f64 x,y arrays in Rust
---@field width number
---@field height number
---@field count integer       -- points, all contours

moosub.text_outline(text, family, size, opts) --> Outline
--   opts: bold, italic, scale_x, scale_y, spacing, align ("left"|"center"|"right"),
--         step, tolerance, keep_specks  (as Python's)
outline:bounds()              --> left, top, right, bottom
outline:centroid()            --> cx, cy        -- mean of points (water_in's cx)
outline:scaled(sx, sy)        --> Outline       -- the libass squeeze
outline:translated(dx, dy)    --> Outline
outline:contours()            --> { {x1,y1,x2,y2,...}, ... }   -- escape hatch, rarely needed
moosub.outline_from(contours)  --> Outline       -- the inverse
outline:drawing{ dx=0, dy=0, precision=2 } --> string   -- `\p1` text, formatted in Rust
outline:warped(field, t)      --> Outline
```

`warped` evaluates one declarative displacement field per point in Rust.
These terms cover all three Mako warps:

```lua
field = {
  origin  = {cx, cy},            -- r = p - origin (water_in, water_title)
  stretch = {wx, hy},            -- p += (wx*rx, hy*ry)            (water_in widen/heighten)
  push    = {dx, dy},            -- p += (dx, dy)                  (water_in push)
  normal  = d,                   -- p += d * n̂ (outward unit normal; water_title grow)
  frame   = "absolute"|"relative", -- waves read placed coords (mesh_warp: left+px) or r
  offset  = {left, top},         -- for "absolute"
  waves   = {                    -- p.axis += amp * sin(kx*X + ky*Y + w*t + phase)
    {axis="x", amp=a, kx=.., ky=.., w=.., phase=0},
    {axis="y", amp=a, kx=.., ky=.., w=.., phase=1.0},
  },
}
```

The Lua side keeps the keyframes, the frame cuts and the event text. The
per-point loop and the drawing string are native. For `water_title`,
`outline:drawing{dx=left, dy=top}` builds the `\clip` drawing without a
second warp. Normals are computed once per Outline, lazily, and cached
inside it.

Size, *est.*: 32 px Arial episode titles come to about 2-6k points at
step 1. That is ×15 frames (`mesh_warp`) or ×42 frames (`water_in`),
which is 10^5 points per call. BRUSHSTRIKE at fs 85 (`water_title`) is
10-30k points, ×29 frames, ×2 drawings, which is up to 10^6 formatted
coordinates. Plain Lua `string.format` per coordinate is tolerable for
`mesh_warp` and slow for `water_title`. Native formatting removes the
difference.

### 2b. Frames and masks

```lua
---@class moosub.Frames        -- RGB u8 [F][H][W][3], owned by Rust, shared via Arc
---@field count integer
---@field width integer
---@field height integer
---@field times number[]      -- ms when each is shown (small: copied to Lua)

moosub.video_frames(line, { start=, ["end"]=, crop={x,y,w,h}, size={w,h}, matrix="bt709" }) --> Frames
--   decoded by moosub-ffmpeg (seek, scale/crop with swscale, rgb24), kept in an
--   in-memory LRU (byte budget, shared by every runner incl. the preview's)
--   and on disk under the cache dir, keyed like Python's (path, mtime, span, crop, size, matrix)

frames:near_counts(rgb, tolerance, { step=1, frames=list? }) --> integer[]   -- box-test count per frame
frames:mask(i, rgb, tolerance)  --> Mask                                    -- for frame i
frames:brightness({ channel=nil|"r"|"g"|"b" }) --> number[]                  -- mean per frame
frames:mean_colors(mask)        --> { {r,g,b}, ... }                         -- per frame, under mask
frames:distances(mask, ref)     --> number[]    -- Σ|f - f_ref| over mask, per frame
frames:projection(mask, from, to, { first=1, last=count }) --> number[]  -- clip(((f-a)·(b-a))/|b-a|², 0, 1)
frames:shifts{ channel="g", dark=20, patch=384 } --> { {dx,dy}, ... }    -- phase correlation vs frame 1

---@class moosub.Mask          -- bool [H][W]
mask:count()                   --> integer
mask:eroded()                  --> Mask          -- 4-neighbour, as _burned's `inner`
mask:bbox(lo_pct, hi_pct)      --> left, top, right, bottom   -- percentile extents (zoomed)
frames:mean_color_at(i, mask)  --> r, g, b
```

`_burned` becomes about ten Lua lines: candidates from
`near_counts(..., {step=2})`, an exact recount of the candidates, then
`mask`, `eroded` and `mean_colors`. `sampled_fade` and
`sampled_color_fade` are `distances` plus `projection`. `follow_frame` is
`shifts`. The gathered F×N×3 matrix never needs to exist: `distances` and
`projection` stream over the mask.

Parity caveat: Python scales with ffmpeg's `scale` filter, with
`flags=fast_bilinear` when it asks for a size (bicubic, the default,
when it doesn't). moosub must use the same swscale flags and matrix, or
sampled colours drift by more than ±1.

### 2c. Small helpers

- `moosub.color.parse("&HBBGGRR&") --> r, g, b` and `moosub.color.format(r, g, b) --> "&HBBGGRR&"`.
  These are cheap in Lua too. Natives keep every script from rewriting them.
- `line:with{ text=... }` gives a script line with fields replaced.
  `line.video` and `line.video_crop` are added.
- `moosub.text_extents(text, family, size, opts) --> width, height`, for
  positioning (furigana signs, `\an` maths) without a full outline.

### 2d. Not added

- No n-d array type. Every result above is a short Lua array.
- No per-point or per-pixel Lua callbacks (`outline:map(fn)`,
  `frames:each(fn)`). FFI cost per call would dominate.
- No libass-in-Lua. Render checks stay with moosub-render.

## 3. Auto-generated API documentation

The API's single source of truth is a declarative registry in
moosub-lua. Each function or field is declared once, with its docs and
its Lua type, next to the closure that implements it:

```rust
// crates/moosub-lua/src/api.rs
pub struct Item {
    pub path: &'static str,          // "moosub.text_outline", "Outline:drawing"
    pub scope: Scope,                // Script | Plugin | Both
    pub signature: &'static str,     // LuaCATS: "fun(text: string, family: string, size: number, opts?: moosub.OutlineOpts): moosub.Outline"
    pub doc: &'static str,           // markdown, first line = summary
    pub since: u32,                  // SCRIPT_API_VERSION it appeared in
    pub install: fn(&Lua, &Table) -> mlua::Result<()>,
}
pub struct Class { name, doc, fields: &[Field], methods: &[Item] }
pub struct Alias { name, doc, lua_type }       // e.g. moosub.OutlineOpts as a ---@class table

inventory::collect!(Item);   // or one `pub const API: &[Item]` per module, concatenated
```

A `lua_api!` macro would keep the declaration next to the code:

```rust
lua_api! {
    /// The text as an outline, laid out like libass lays it out ...
    #[scope(Both), since(2)]
    fn "moosub.text_outline"(text: string, family: string, size: number, opts?: moosub.OutlineOpts) -> moosub.Outline
    = |lua, (text, family, size, opts): (String, String, f64, Option<Table>)| { ... };
}
```

The macro writes the signature string from the declared Lua types, so
the docs can't drift from the arity.

Both sandboxes are built from the registry. `Engine::sandbox` installs
the `Script` and `Both` items, and `Plugins` installs `Plugin` and
`Both`. An item missing from the registry is therefore missing from Lua
too. The base library that remains (`string`, `math`, ...) is listed as
"standard library, sandboxed" with the allow-list from `engine.rs`
(`BASE`, `LIBRARIES`, `OS`), read from the same constants.

Generators, both pure functions of the registry:
- `api::markdown() -> String` writes `docs/lua-api.md`. It has two
  sections (document scripts, plugins), one heading per class or
  function, the signature in a code block, then the doc and a "since vN".
- `api::luacats() -> String` writes `docs/lua/moosub.lua`, which starts
  with `---@meta moosub`. It contains `---@class`, `---@field` and
  `---@param`/`---@return` lines (split from the signature) and
  `function moosub.x(...) end` stubs. A `.luarc.json` in a subs repo
  points `workspace.library` at it, so lua-language-server completes and
  type-checks `[scripts]` written into an extracted `.lua` and plugins.

CLI: `moosub --lua-api-docs[=markdown|luacats] [--scope script|plugin]`
prints either to stdout. This is for a subs repo that wants stubs
without a moosub checkout, and it takes the scope option.

Staleness test (moosub-lua/tests/api_docs.rs): it generates both outputs
and compares them with the committed files. On a mismatch it fails with
"run `MOOSUB_BLESS=1 cargo test -p moosub-lua api_docs`", and that run
rewrites them. The existing
`the_helpers_public_surface_is_pinned` test (moosub-core/scripting.rs)
becomes the digest of `api::luacats()`. A change to the Lua surface
then asks for a `SCRIPT_API_VERSION` bump, and the digest pins what Lua
actually sees, not Rust `pub` lines. A second test runs every registered
item's `install` and checks that the sandbox's keys equal the
registry's, so nothing is installed without a declaration.

`:help lua <name>` in the editor can read the same `doc` strings later.

## 4. Plugins: what the host must offer

Trust rules today:
- Document scripts come from someone else's file. They run sandboxed
  (no `io`, `os.execute`, `require`, `load`), trusted by source digest
  (`TrustStore`), under a 30 s limit and a 512 MiB cap.
- Plugins are the user's code in `<config>/plugins`. They get the full
  standard library and are not sandboxed (`plugins.rs`). This matches
  Python.

Proposed rules:
- **Scripts** gain only read-only natives over data the document already
  names: its video (`video_frames`), its fonts (`text_outline`,
  `text_extents`), its own lines. No network, subprocess or filesystem
  access. Natives must check the deadline, and the frame cache's
  disk/RAM budget is the host's, not the script's.
- **Plugins** get host services through `moosub.*`, so they don't need
  raw `io.popen` (one-way, blocking, and it freezes the UI):

| service | signature (sketch) | needed by |
|---|---|---|
| async job | `moosub.job{ name=, run=function(job) ... end }`: `run` is a coroutine on the loop thread. `job:progress(fraction?, label)`. `job:cancelled()`. `moosub.job_stop(name)` for `--stop`. `job:apply(function(cx) ... end)` runs on the UI thread as one undo step, after a `document_open` check | timing, transcribe, karaoke, translate |
| processes | `moosub.spawn{ argv=, cwd=, env=, stdin="pipe" }` gives a Proc. `proc:write(s)`, `proc:read_line()` / `proc:read_all()` (these yield the job's coroutine while a Rust thread blocks), `proc:wait() --> code, stderr`, `proc:kill()` | ssh/scp worker, ffmpeg, `claude -p` |
| temp dirs | `moosub.tempdir() --> path` (removed with the job) | translate (empty cwd), remote (audio) |
| quit hook | `moosub.on_quit(fn)` | remote worker shutdown (`atexit`) |
| config | `moosub.config_dir` (have). `moosub.ini(path) --> {section={key=value}}` | remote.ini, translate.ini |
| JSON | `moosub.json.encode/decode` | worker protocol, translate |
| regex | `moosub.regex(pattern, flags?) --> Regex`, built on `fancy-regex` (lookaround), Python `re` syntax. Methods `:find_iter(s)` giving `{start, end, groups...}` with byte or char offsets, `:sub`, `:match` | lint (23 lookarounds) |
| document context | `cx:audio_path()`, `cx:time_selection()`, `cx:frame_times()`, `cx:scene_changes()`, `cx:scene_progress()`, `cx:styles_in_effect()`, `cx:languages()`, `cx:note(i)` / `cx:set_note(i, text)` | timing, transcribe, karaoke, translate |
| checks | `moosub.text_checker(function(text, language) ... end)`, Problems with `fix` and `safe`, `context.document:soft_broken(i)` | lint |
| fonts | `moosub.font_coverage(family, bold, italic) --> set or nil` over FontBook (replaces fc-match/fc-query) | lint `check_fonts` |

Secrets: none of the plugins store any. ssh uses the user's keys and
agent. `claude -p` uses its own login ("no API key"). Settings live in
INI files in the config dir. moosub only reads files there and needs no
secret store. If an HTTP backend comes later (a Gemini or Anthropic API
translate), add `moosub.http.request{...}` in the Plugin scope only, and
read the key from an INI file in the config dir, never from the
document.

Not ported: the GPU worker itself. `bsub_jobs/worker` stays a Python
project that the Lua port copies over with `scp`, unchanged.

### 4a. Every command from Lua

`cx:run("name", "word", ...)` already reaches every built-in command,
but only through strings: no completion, no docs per command, and a
typo shows only when the line runs. Each command parses its own words
in Rust (`ParseArgs`) with no description of what it takes, so nothing
can be generated from it. Round 4 gives each command a declared
argument schema, makes its word parser come from that schema (one
source, so the ex line and Lua cannot drift), and generates a typed
`moosub.cmd.<name>{...}` per registered command, documented and stubbed
like the rest of the API.

## 5. Furigana

**Python:** `furigana.py` runs fugashi (MeCab) with unidic-lite
(UniDic-MeCab 2.1.2: `sys.dic` 188 MB plus `matrix.bin` 72 MB, 249 MB
installed). It uses the feature fields `kana` (f[17], the katakana
reading) and `goshu` (f[12], used for the 一/二 native-numeral fix), trims
okurigana (`_without_okurigana`), and caches 4096 texts. It is optional
(the `furigana` extra) and lazily loaded.

**Where it shows:** only in the Qt grid. A half-line strip above the
**current line's note cell** (the side column, Japanese for Mako),
readings centred over their kanji and pushed right so they don't
overlap. It is drawn at `furigana_size` percent of the text font. It
does not appear on the video, in exports, in the notcurses UI, or in
other rows.

**moosub today:** `moosub-core/src/furigana.rs` already ports the whole
algorithm: the native numerals, okurigana trimming, byte-offset `Ruby`,
and the cache. Its input is a `Morphology` trait (`available`,
`analyze` into `Word { surface, kana, native }`). The `furigana` and
`furigana_size` settings exist. The grid flashes "furigana: not
installed" because nothing implements `Morphology` yet.

**Backend pick: vibrato** (MIT OR Apache-2.0, pure Rust). It is a
reimplementation of MeCab's Viterbi over MeCab-format dictionaries,
designed to produce MeCab's own segmentation for the same dictionary.
Given UniDic-MeCab 2.1.2, the dictionary unidic-lite ships, that is the
same analysis fugashi gives, so `kana` and `goshu` come from the same
CSV feature columns.
- **lindera** (MIT) with `lindera-unidic` is also UniDic 2.1.2 and can be
  embedded at build time. It is second choice: its UniDic schema may not
  keep every column (check `kana`/`goshu`), and embedding adds the whole
  dictionary to every binary.
- **sudachi.rs** (Apache-2.0) uses SudachiDict, with different
  segmentation and no UniDic `goshu`. That breaks parity with the
  numeral fix and with the readings the user is used to.

Shipping:
- **Cargo feature** `furigana` (default on for the GUI build) adds
  `vibrato` and a `VibratoMorphology` implementing the core trait. A new
  module in an existing crate (moosub-core behind the feature, or moosub-cli
  next to the other backends); no new top-level crate.
- **Dictionary, downloaded on first use.** It goes into
  `$XDG_DATA_HOME/moosub/dict/unidic-mecab-2.1.2/` (a cache dir would do,
  but 50+ MB shouldn't vanish on a cache clean). The source is vibrato's
  published compiled UniDic-MeCab 2.1.2 archive (zstd, tens of MB; check
  the asset name and size at implementation time). Failing that, compile
  once with vibrato's `SystemDictionaryBuilder` from NINJAL's
  unidic-mecab-2.1.2 source (`lex.csv`, `matrix.def`, `char.def`,
  `unk.def`). `:furigana_install` (or the first time the setting is on)
  downloads it, verifies a pinned sha256, and shows progress as a job.
  Without it, the existing flash stays.
- **Licence:** UniDic 2.1.2 is triple-licensed GPL/LGPL/**BSD-3** (the
  three files are in unidic-lite's dicdir). Use it under BSD-3 and show
  its notice in `:about` / docs. vibrato's licence is compatible with
  moosub's.
- **Memory:** about 72 MB for the dense connection matrix plus the
  lexicon, comparable to MeCab's mmap. Load it on a background thread
  the first time a reading is wanted, so the grid never blocks.

Port: `furigana.rs` needs nothing new. `VibratoMorphology::analyze`
splits each token's feature CSV, reads `kana = f[17]` (`None` for `*` or
empty) and `native = (f[12] == "和")`, and slices `surface` from the
input text. Parity test: run Python `furigana()` over every Japanese note
of Mako 01-48 into a JSON corpus once (checked in as test data or
regenerated by the harness), and moosub must give identical rubies.

**What moosub should do:**
1. Parity: draw the strip above the current line's note cell in the egui
   grid, the same way. Colours are explicit theme fields (the
   bubblesub2 rule carries over: no derived colours).
2. Ruby for Japanese in scripts, which is new and where (c) gets more
   than parity: `moosub.furigana(text) --> { {start=, ["end"]=, reading=}, ... }`
   in the `Both` scope (read-only, so the sandbox allows it), with
   `text_extents`. A Lua helper can then lay ruby out as ASS events above
   a line (a `\pos` per ruby with `\an2` over the base's measured
   advance). Examples are karaoke kanji with readings, or a "with furigana"
   export of Japanese signs. This stays a script and is not built into
   the renderer: ASS has no ruby and libass draws none.

## 6. Phased plan

Each round fits one worker of about 150k tokens, and the rounds run in
order. Round 13 (furigana) depends only on round 1 and can run in
parallel with anything after it.

**Benchmark harness (built in round 2, used by every later round):**
- `scripts/parity/cases.txt` lists `episode.bsub:line language` cases,
  covering every Mako call site above in `pl` and `en`, and
  `episode.bsub lint` cases, a document's own `lint` on all its lines.
- Python side: `bubblesub2/.venv/bin/python -I scripts/parity/py_run.py
  CASES ROOT --cache DIR`. It opens each document under ROOT with
  `bubblesub2.headless.open_session` and calls the line's postprocess
  through `ScriptRunner` with `XDG_CACHE_HOME` at an emptied `DIR/py_run`.
  That gives a **cold** run: frames decoded and no results cached. A
  second pass deletes only the `postprocess/` results and gives the
  **warm-frames** time. A lint case times a new runner (cold) and the
  same one again (warm). It writes JSONL `{case, events:[...] or
  problems:[...], errors, ms_cold, ms_warm}`. It only reads the `.bsub`
  files in place and never copies them. `--scripts-override FILE` runs
  a variant of the Python scripts the same way.
- moosub side: `moosub run ROOT --bench-postprocess CASES --cache DIR`, a
  hidden flag in moosub-app's `run` (crate `moosub-app`, where `moosub run`
  lives), writes the same JSONL. Its cache is `DIR/moosub_run`, the only
  directory it empties, so the user's cache is never touched. It uses a Lua port of the Mako scripts kept in a scratch
  file outside the subs repo, pointed to by `--scripts-override PATH`,
  so common.bsub stays untouched until the owner switches.
- `scripts/parity/compare.py PY.jsonl MOOSUB.jsonl` matches problems
  exactly and events field by field. It compares `\p1` drawings and
  `\clip` coordinates numerically (|Δ| ≤ 0.01 px), colours channel by
  channel (|Δ| ≤ 1), alphas (|Δ| ≤ 1) and `\pos`/`\move` shifts (|Δ| ≤
  0.05 px), and everything else exactly. It prints a table of Python ms
  against moosub ms and the speedup.
- Round 2's result: Mako's `lint` in Lua finds the same problems as
  Python on all 51 documents: none with the real style table, and 496
  with a probe table that flags lines, with no errors on either side.
  Over the 51, Lua is 2.6x slower warm (148 ms against 57 ms) and 5x
  faster cold (135 ms against 717 ms, which mostly measures Python
  importing numpy and compiling the scripts). Lint has no results cache
  on either side, so warm is the per-line cost: each line gets its own
  context tables and userdata (`LintContext::at`) and a guarded call.
  Round 10 should build what doesn't change between lines once per
  `lint_lines`. The Lua port of Mako's
  scripts stays outside the repo, as the owner's scripts do.
- Round 3's result: done. The outline probe (`scripts/parity/outlines/`)
  matches Python on 86 of 86 checks, about 20x faster. The Lua port of
  Mako's scripts (`mesh_warp` and the rest) lives outside the repo too.
  `moosub.text_outline` holds the font book's lock for the whole layout,
  not just the font lookup: the face borrows from the book, so letting go
  early means copying the font data per call. Not cheap, so left; two
  runners laying text out at once take turns.
- Round 5's result: done. `water_in` (with `reverse`, `until`, `speed`
  and the coarse outline) and `water_title` (normals, two layers,
  `\clip`) in Lua need no new native: `outline:warped` with `origin`,
  `stretch`, `push`, `normal` and two waves covers both. All 10 harness
  cases (01 l. 37, 05 l. 1627/1633 `water_in(speed=1.5)`, op1 l. 54/60
  `water_title()`) match. A note on the harness: the `pl` and `en` cases
  of a line run the same text (the document's own), so the other
  language and `reverse`, which Mako only calls with `colored=True`,
  were checked on scratch copies of those lines: 12 more cases, all
  matching. One fix came of it: `text_outline` split simplified
  segments as `t = k / count` before multiplying, where Python
  multiplies by `k` then divides, so a brush font's sliver came back on
  points an ulp off its way out. Python's point between two equal
  neighbours has no normal; moosub's got a unit one, and `water_title`'s
  grow moved it 0.4 px. The probe gained a third warp (`rim`: a coarse
  outline, normals, two waves and a `\clip` layer).
  Warm per call, Python against moosub (ms, a loaded machine):
- Round 6's result: done. `moosub.video_frames` decodes in process
  through the same libavfilter chain Python's ffmpeg command line runs
  (crop, `scale` with `fast_bilinear` and the line's matrix, rgb24), so
  its pixels are byte for byte the command line's; the command line
  writes one frame past `-to`, which Python drops by its `showinfo`
  times, and so does moosub. One store of spans (384 MiB, least recently
  used out, and a disk cache under `frames/`) serves the document's runner
  and the preview's, so they share each decode. The Lua
  ports of `_burned`, `sampled_color`, `dimmed` and `zoomed` match all
  12 harness cases (02 l. 858/864/876, 03 l. 33/1872, 04 l. 33, both
  languages). Cold, a case decodes its span in 1.2 to 2.8 s, where
  Python's ffmpeg command takes 1.5 to 1.7 s for 02 l. 876's alone;
  warm, `video_frames` is a lookup and whole cases take 5 to 440 ms
  against Python's 40 to 3000 ms (8.8x overall). `zoomed` is the slow
  one: four passes over each 640x480 frame from Lua. The run peaks at
  371 MiB of RSS.

  | line | Python | moosub | in the script | of it, drawing |
  |---|---|---|---|---|
  | 01 l. 37 `water_in()` | 110 | 8 | | |
  | 05 l. 1627 `water_in(speed=1.5)` | 127 | 9 | | |
  | 05 l. 1633 `water_in(speed=1.5)` | 135 | 9 | | |
  | op1 l. 54 `water_title()`, 魔法の line | 357 | 20-32 | 13 | 10 |
  | op1 l. 60 `water_title()`, マコちゃん line | 105 | 6-7 | 4 | 2 |

  `water_title` is 11-17x faster than Python. Of op1 l. 54's 20 ms, the
  script is 13 (outlines 1, warps 1, drawing 10, the event text 1);
  the rest is the runner around it (a Lua state, the events' 5 MB of
  text copied out). Rechecked with the `\N` fix: `mesh_warp` still
  matches on all 86 cases, 16-34x faster warm.
- `scripts/parity/probe/` reruns a comparison anyone can: a made-up
  document (`probe.bsub`) and a made-up lint, in Python (`lint.py`) and
  Lua (`lint.lua`), each of whose rules finds something (10 problems,
  with character spans over Polish letters, fixes, the language and the
  next line). `expected.jsonl` is what `py_run.py` found;
  `moosub-app`'s `the_bench_s_probe_lint_finds_what_python_found` test
  checks the Lua side against it. To rerun both sides:

      P=scripts/parity/probe
      python -I scripts/parity/py_run.py $P/cases.txt $P --cache DIR \
        --scripts-override $P/lint.py > py.jsonl
      moosub run $P --bench-postprocess $P/cases.txt --cache DIR \
        --scripts-override $P/lint.lua > lua.jsonl
      scripts/parity/compare.py py.jsonl lua.jsonl

Targets below are given relative to the Python times the harness
measures (*X* is Python's per-call warm time).

| round | work | proves |
|---|---|---|
| 1 | API registry (`api.rs`, `lua_api!`), migrating the existing `moosub.*` helpers, plugin API and `cx` methods. Markdown and LuaCATS generators, `docs/lua-api.md` and `docs/lua/moosub.lua`, `--lua-api-docs`, the bless/staleness test, and the sandbox-equals-registry test. Repoint the pinned digest | Docs for today's API generate. Editing a doc string without blessing fails the test. lua-language-server completes `moosub.split_tags` in a sample plugin |
| 2 | Parity harness (above). Script-line additions: `line.video`, `line.video_crop`, `line.kind`, `line:with{}`, `moosub.color.*`. Port Mako's `lint` to Lua | The harness runs Python and moosub on a case list. Mako's `lint` in Lua finds the same problems as Python on all 48 episodes |
| 3 | Outline natives: `text_outline`, `Outline` (bounds, centroid, scaled, translated, contours, `outline_from`), native `drawing`, `warped` with the field spec. Port `_placed_outline` and `mesh_warp` | All 43 `mesh_warp` cases (e.g. 06's "Tears of Reunion") give the same events, drawings within 0.01 px, each ≥ 5× faster than *X* and under 20 ms |
| 4 | Every command from Lua: an argument schema on each built-in command (count, range, typed words: int, string, enum, style name, path), from which the command's word parser also comes. A generator walks the registry and adds `moosub.cmd.<name>{...}` per command, with its docs entry and LuaCATS stub, through the round-1 registry. A command's result (a flash message, a selection it made) comes back to the caller | Every registered command, aliases included, has a generated `moosub.cmd` function; a test fails when one is missing or its stub is stale. A typo in a name or a word of the wrong type fails when the plugin loads, not when it runs. `cx:run` stays as the string form |
| 5 (done) | `water_in` (with `reverse`, `until`, `speed`, the coarse outline) and `water_title` (normals, two layers, `\clip`) in Lua | 01 l. 33 `water_in()` and op1's two `water_title()` lines match. `water_title` ≥ 5× faster than *X*. The full per-line cost is reported |
| 6 (done) | `video_frames` native: moosub-ffmpeg span decode with crop, scale (swscale flags matching ffmpeg's `scale`) and rgb24 bt709; shared LRU with a byte budget; disk cache; deadline checks. `Frames` and `Mask`: `near_counts`, `mask`, `eroded`, `bbox`, `mean_colors`, `mean_color_at`, `brightness`. Port `_burned`, `sampled_color`, `dimmed`, `zoomed` | 03 l. 33 `sampled_color`, 02 l. 858/864, 02 l. 876 `dimmed(blur=4)`, 03 l. 1872 and 04 l. 33 `zoomed` all match within ±1 per channel. Warm-frame calls under 30 ms. Cold decode no slower than Python's ffmpeg subprocess. The preview and the export share one decode |
| 7 | `distances`, `projection`, `shifts` (phase correlation with rustfft: Hann window, `_quick` sizes, sub-pixel fit). Port `sampled_fade`, `sampled_color_fade`, `follow_frame`, `faded_follow`, `water_in(colored=True)` | 02 l. 33 `sampled_color_fade(power=0.5)`, 01 l. 1262/1268 `follow_frame` (shifts within 0.05 px), 02 l. 1652/1658 and 03 l. 1815/1821 `faded_follow` match. `follow_frame` warm ≥ 3× faster than *X* |
| 8 | The whole Mako `[scripts]` as one Lua file. Run the harness over every call site in all 48 episodes plus op1, ed1 and eyecatch1. Export all episodes to ASS through both and diff. Write a short migration note for switching common.bsub's `[scripts]` to Lua (the owner's call, not done by the worker) | 64 of 64 call sites match. A full-episode export takes ≤ Python's time cold and a fraction of it warm. A summary table goes into this doc |
| 9 | Plugin host: `moosub.job` (coroutines, progress, `--stop`, `apply` as one undo step, `document_open`), `moosub.spawn` (async pipes), `tempdir`, `on_quit`, `ini`, `json`, `regex` (fancy-regex), `text_checker`, Problem `safe`, `context.document`, `font_coverage`. All declared in the registry | A sample plugin streams `sh -c` output into the footer, `--stop` kills it, the UI stays responsive (no frame over 16 ms while it runs), and its edits undo in one step |
| 10 | Port the lint plugin to Lua: whitespace and punctuation regex rules, tags, timing, rows (autobreak), style, scene cuts, fonts | `:lint` on all Mako episodes (and its test corpus `tests/test_lint.py` cases, translated) lists the same problems and fixes as Python. A full-document lint pass is ≤ Python's time |
| 11 | Port `bsub_jobs` (remote: ssh ControlMaster, scp, the warm `job.py serve`, JSON lines, idle stop, `ffmpeg` audio copy) plus `:transcribe` and `:time`/`:time2` with `placed.py` | Against a fake `ssh` that replays recorded worker answers, `:time2` on a Mako episode inserts the same lines as Python, and `:transcribe` writes the same notes and `check:` rows. One real run on the GPU box |
| 12 | Port `:karaoke` (morae `strip_tags`, the romaji block placement) and `:translate` (`claude -p` with an empty cwd, AGENTS.md/translate.md gathering, translate.ini) | With recorded worker and CLI outputs, both write the same lines as Python, and `--stop` cancels mid-run |
| 13 | Furigana: `VibratoMorphology` behind the `furigana` feature, dictionary download with sha256 and progress, background load, the grid's note-cell strip, `moosub.furigana` and `text_extents` for scripts | Rubies equal Python's on every Japanese note of Mako 01-48. First reading available ≤ 2 s after the setting is turned on with the dictionary present. The grid draws without blocking |

That is 13 rounds: 7 for document scripts (including docs and harness),
5 for plugins (with every command from Lua), and 1 for furigana.

### Round 13 status

Done: the `furigana` cargo feature (vibrato with the UniDic-MeCab
2.1.2 dictionary, downloaded on first use into
`$XDG_CACHE_HOME/bubblesub2/dict/`, sha256-checked, BSD-3 licence),
`moosub.furigana` (API v3), and the grid's ruby strip. The dictionary
vibrato compiles has no `kana` column, so readings are rebuilt from
`pron`, `lForm` and `orth`; 99.4% of 14k real notes match Python's.
Not done: `:furigana_install` (turning the setting on downloads) and
`text_extents` for scripts.
