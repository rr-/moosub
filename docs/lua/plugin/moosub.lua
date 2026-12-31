---@meta moosub

-- The moosub Lua API, as lua-language-server reads it. Generated from
-- crates/moosub-lua/src (see api.rs); don't edit. Point a .luarc.json's
-- "workspace.library" at this file's directory.
-- API version 8, for plugins.

---A line checker: a document script's global `lint`, or a function given to `moosub.lint` by a plugin. The editor calls it for each line it checks, with a context that describes the line and its document, and lists the problems it returns next to its own.
---
---It runs often, after every edit, so keep it fast. One that raises an error finds nothing for that line, and the editor says `Line checker failed: <message>` once per message.
---@alias moosub.Checker fun(context: moosub.LintContext): moosub.Problem[]

---A text checker: a function given to `moosub.lint_text` by a plugin. It gets a line's text and the language it is checked as, and returns the problems in it.
---
---It runs often, after every edit and keystroke, so keep it fast. One that raises an error finds nothing, and the editor says `Text checker failed: <message>` once per message.
---
---*For plugins only.*
---@alias moosub.TextChecker fun(text: string, language: string): moosub.Problem[]

---A key handler: a function given to `moosub.on("key", ...)` by a plugin. The editor calls it after every finished key chord, so keep it fast. One that raises an error is told about as `Key handler failed: <message>`, once per message.
---
---*For plugins only.*
---@alias moosub.KeyHandler fun(press: moosub.KeyPress)

---The host's API: helpers, and for plugins the editor.
---@class moosub
---@field color moosub.color
---@field json moosub.json
---@field ini moosub.ini
---@field regex moosub.regex
---@field config_dir string The editor's configuration directory, where `plugins/` is: the place for a plugin's own settings files.
moosub = {}

---ASS colours to and from red, green and blue. ASS writes a colour as `&HBBGGRR&`: hexadecimal blue, green and red, and in a style an alpha byte before them (`&H00FFFFFF`).
---@class moosub.color
moosub.color = {}

---JSON to and from Lua values, for the programs plugins talk to. `null` has no Lua value, so it reads as `moosub.json.null`, and that writes as `null`. A table is an array when its keys are `1` to `n` (an empty table too: it writes as `[]`), else an object, whose keys must all be strings.
---@class moosub.json
---@field null lightuserdata What JSON's `null` reads as, and writes as.
moosub.json = {}

---Settings files such as a plugin's `remote.ini`: `[section]` headers and `key = value` (or `key: value`) lines. Keys read lower-cased, values trimmed. A line starting with `#` or `;` is a comment, and so is the rest of a line after whitespace and one of them; an indented line goes on with the value before it, after a newline.
---@class moosub.ini
moosub.ini = {}

---Regular expressions in the syntax of Rust's `regex` crate (see its documentation for the full list), with lookahead and lookbehind (`(?<=a)b`, `a(?!b)`) and backreferences (`(\w)\1`) added. Matching is on Unicode text: `\w`, `\p{L}` and `\d` are Unicode's, and `.` is one character. Positions are bytes, counted from 1 and inclusive, as `string.find` gives them, so `text:sub(m.start, m.last)` is `m.text`. A match that backtracks too far raises an error instead of running on.
---@class moosub.regex
moosub.regex = {}

---Splits a text into its leading override block's contents and the
---text after the block.
---
---Only a block at the very start counts: in `Hi {\i1}there` there
---is none, and the whole text is the rest. Only the first block is
---split off; a second one right after it stays in the rest.
---
---Errors: When `text` is neither a string nor a number (a number is taken as its decimal text).
---
---Example:
---```lua
---local tags, rest = moosub.split_tags("{\\pos(320,40)\\blur3}Hi")
----- tags == "\\pos(320,40)\\blur3", rest == "Hi"
---```
---@param text string The text to split, usually `line.text`.
---@return string tags The contents of the leading `{...}`, without the braces; `""` when the text doesn't start with one.
---@return string rest The text after the block; all of `text` when there is none.
function moosub.split_tags(text) end

---The arguments of the last `\name` tag in an override block.
---
---A tag with parentheses gives its comma-separated arguments,
---trimmed: `{"320", "40"}` for `\pos(320,40)`. A tag without them
---gives its value as the one argument: `{"8"}` for `\an8`,
---`{"Arial"}` for `\fnArial`. The arguments stay strings; convert
---them with `tonumber`. When the tag appears more than once, the
---last one wins, as it does in libass.
---
---Errors: When `tags` or `name` is neither a string nor a number.
---
---Example:
---```lua
---local tags = moosub.split_tags(line.text)
---local pos = moosub.tag_args(tags, "pos")
---if pos then
---  local x, y = tonumber(pos[1]), tonumber(pos[2])
---end
---```
---@param tags string An override block's contents, as `moosub.split_tags` returns them.
---@param name string The tag's name without the backslash: `"pos"`, `"an"`, `"1c"`.
---@return string[]? args The arguments, from 1; nil when the tag isn't there.
function moosub.tag_args(tags, name) end

---An override block's contents without every tag of the given
---names.
---
---Each name drops all of its tags, with their arguments:
---`moosub.without_tags("\\pos(1,2)\\blur3", "pos")` is `"\\blur3"`.
---Names that aren't there are ignored.
---
---Errors: When `tags` or a name is neither a string nor a number.
---
---Example:
---```lua
---local tags, rest = moosub.split_tags(line.text)
----- the same line, moved by the caller: drop its own position
---local text = "{" .. moosub.without_tags(tags, "pos", "move") .. "}" .. rest
---```
---@param tags string An override block's contents.
---@param ... string The names of the tags to drop, without the backslash.
---@return string tags What is left of `tags`.
function moosub.without_tags(tags, ...) end

---An override block's contents fixed for an event cut out of the
---line, starting `offset` ms after the line's start.
---
---A script that splits a line into several events in time (one
---per frame, say) needs each piece's tags to pick up where the
---line was at that moment. `\t` times move back by `offset`: a
---transform already over becomes its end state, and one under
---way keeps a start before the event, which libass follows. A
---`\fad` becomes the `\fade` that keeps the line's fade at that
---point.
---
---Errors: When `offset` or `duration` isn't an integer (a float such as `1.5` is refused too).
---
---Example:
---```lua
---local tags, rest = moosub.split_tags(line.text)
---local length = line.end_time - line.start_time
---local events = {}
---for offset = 0, length - 1, 1000 do
---  events[#events + 1] = {
---    text = "{" .. moosub.shift_times(tags, offset, length) .. "}" .. rest,
---    start_time = line.start_time + offset,
---    end_time = math.min(line.start_time + offset + 1000, line.end_time),
---  }
---end
---return events
---```
---@param tags string An override block's contents.
---@param offset integer Where the event starts, in ms after the line's start.
---@param duration integer The whole line's duration, in ms.
---@return string tags The tags for the event.
function moosub.shift_times(tags, offset, duration) end

---The red, green and blue of an ASS colour.
---
---The `&`s around it and the `H` before it are optional, and only
---its last six hexadecimal digits count, so a style's colour
---with its alpha byte (`&H80FFFFFF`) reads as its colour alone.
---
---Errors: When `color` isn't hexadecimal digits once the `&`s and the `H` are taken off.
---
---Example:
---```lua
---local r, g, b = moosub.color.parse("&H0080FF&")
----- r == 255, g == 128, b == 0
---```
---@param color string The colour as ASS writes it: `"&H0000FF&"`, `"&H00FFFFFF"`.
---@return integer r Red, 0 to 255.
---@return integer g Green, 0 to 255.
---@return integer b Blue, 0 to 255.
function moosub.color.parse(color) end

---An ASS colour, `&HBBGGRR&`, from red, green and blue.
---
---Each is rounded to the nearest integer, a half to the even one
---(as Python's `round`), and clamped to 0 to 255, so the means and
---blends a script computes can go in as they are.
---
---Errors: When a channel is NaN or not a number.
---
---Example:
---```lua
---moosub.color.format(255, 127.5, -3) -- "&H0080FF&"
---```
---@param r number Red.
---@param g number Green.
---@param b number Blue.
---@return string color The colour, with upper-case digits: `"&H0080FF&"`.
function moosub.color.format(r, g, b) end

---The readings of a text's kanji, in order.
---
---One entry per word that has a reading, without its okurigana:
---食べる gives `た` over 食 alone. `start` and `last` are byte
---positions of `text`, 1-based and inclusive, as `string.sub`
---takes them. Words the dictionary does not know get none, and a
---text without kanji gives an empty table.
---
---Errors: When `text` is neither a string nor a number.
---
---Example:
---```lua
---local rubies = moosub.furigana("食べる")
----- rubies[1] == { start = 1, last = 3, reading = "た" }
---if rubies then
---  for _, ruby in ipairs(rubies) do
---    print(("食べる"):sub(ruby.start, ruby.last), ruby.reading)
---  end
---end
---```
---@param text string The text to read, such as a line's text without its tags.
---@return moosub.Ruby[]? rubies The readings in hiragana; nil when the dictionary is not available.
function moosub.furigana(text) end

---`text` (`\N` or a newline breaking lines, as a line's text holds
---them, `\h` hard spaces, no override tags) in the font `family`
---at `size`, as an outline in script pixels from the top left of
---its layout box, laid out the way libass lays it out closely
---enough for a sign: the font's advances and pair kerning, sized
---like libass sizes it. No segment is longer than about
---`opts.step` pixels, so a warp can bend every edge.
---
---The font is looked for in the `fonts_dir` setting's directory,
---then among the installed ones.
---
---Errors: When no font of the family is found, or `opts` has an unknown key or an `align` other than the three.
---
---Example:
---```lua
---local outline = moosub.text_outline("Tears", "Arial", 32, {bold = true})
---local left, top, right, bottom = outline:bounds()
---```
---@param text string The text, without override tags.
---@param family string The font's family name, as a style's `Fontname`.
---@param size number The size, as a style's `Fontsize`.
---@param opts? moosub.OutlineOpts The style and precision.
---@return moosub.Outline outline The outline.
function moosub.text_outline(text, family, size, opts) end

---An outline from flat `{x1, y1, x2, y2, ...}` lists, one a
---contour: the inverse of `outline:contours()`.
---
---Errors: When a contour has an odd count of numbers.
---@param contours number[][] The contours.
---@param width? number The layout box's width; the rightmost x (at least 0) when left out.
---@param height? number The layout box's height; the bottommost y (at least 0) when left out.
---@return moosub.Outline outline The outline.
function moosub.outline_from(contours, width, height) end

---The JSON text of a Lua value.
---
---Strings must be UTF-8 and stay as they are (no `\u` escapes
---for non-ASCII). Whole numbers stay integers; a float that is
---not finite cannot be written.
---
---*For plugins only.*
---
---Errors: When `value` holds a function, a userdata, a non-finite number, a string that isn't UTF-8, a table with mixed keys or one nested deeper than 128 levels.
---
---Example:
---```lua
---local payload = moosub.json.encode({id = 1, text = "こんにちは", tags = {"a", "b"}})
----- {"id":1,"tags":["a","b"],"text":"こんにちは"}
---```
---@param value? any A nil, boolean, number, string, the module's `null` or a table of them.
---@return string json One line of JSON.
function moosub.json.encode(value) end

---The Lua value of JSON text.
---
---Numbers without a fraction or exponent that fit an integer read
---as integers, the others as floats.
---
---*For plugins only.*
---
---Errors: When `json` isn't valid JSON, with where.
---
---Example:
---```lua
---local answer = moosub.json.decode(output)
---local ok, value = pcall(moosub.json.decode, "{")
---```
---@param json string The JSON text.
---@return any value The value; the module's `null` for `null`.
function moosub.json.decode(json) end

---The sections of INI text.
---
---*For plugins only.*
---
---Errors: When a line is neither a header, a pair, a comment nor a continuation, or a pair comes before the first header, naming the line.
---
---Example:
---```lua
---local ini = moosub.ini.parse("[remote]\nhost = gpubox # my box\n")
----- ini.remote.host == "gpubox"
---```
---@param text string The text.
---@return table<string, table<string, string>> sections Each section's name to its keys and values, all strings.
function moosub.ini.parse(text) end

---The sections of an INI file; none when it doesn't exist.
---
---*For plugins only.*
---
---Errors: When the file exists and can't be read as UTF-8, or as `moosub.ini.parse` refuses it.
---
---Example:
---```lua
---local remote = moosub.ini.read(moosub.config_dir .. "/remote.ini").remote
---```
---@param path string The file's path.
---@return table<string, table<string, string>> sections As `moosub.ini.parse` gives them; empty for a missing file.
function moosub.ini.read(path) end

---Compiles a regular expression.
---
---*For plugins only.*
---
---Errors: When the pattern is invalid, saying where, or a flag is unknown.
---
---Example:
---```lua
---local rule = moosub.regex.compile("(?<![\\w-])(\\w+)\\s+\\1(?![\\w-])", "i")
---```
---@param pattern string The pattern.
---@param flags? string Flags, any of `i` (ignore case), `m` (`^` and `$` match at each line), `s` (`.` matches a newline) and `x` (spaces and `#` comments in the pattern are ignored).
---@return moosub.Regex regex The expression, to match as often as needed.
function moosub.regex.compile(pattern, flags) end

---Registers an ex command.
---
---`:name args...` then calls `spec.run(cx, args)`. Whatever `run`
---changes in the document is one undo step. When `run` raises an
---error, everything it changed so far is undone and the error
---shows as `Error: <message>`; `moosub.fail` shows its message as
---it is. A name another command (or plugin) already has makes the
---plugin fail to load, and the editor lists it as
---`<plugin>: command <name>: ...`.
---
---*For plugins only.*
---
---Errors: When `spec.name` or `spec.run` is missing or of the wrong type, or `spec.args` doesn't declare arguments.
---
---Example:
---```lua
---moosub.command{
---  name = "upper",
---  description = "upper-case the selected lines",
---  range = true,
---  run = function(cx, args)
---    for _, i in ipairs(cx:selection()) do
---      cx:edit(i, {text = cx:line(i).text:upper()})
---    end
---  end,
---}
---```
---@param spec moosub.CommandSpec The command's name, aliases, description and `run`.
function moosub.command(spec) end

---Registers a motion: a command that says where the cursor goes,
---for a key to move by, or for an operator to act up to
---(`dj`).
---
---`spec.target(cx, args)` gets a read-only `moosub.MotionCx` and
---returns the line to go to, from 1, or nil to stay. A line past
---the document's ends is clamped. It cannot change the document.
---An error shows as the editor's own commands' do and the cursor
---stays. Names are as `moosub.command`'s.
---
---*For plugins only.*
---
---Errors: When `spec.name` or `spec.target` is missing or of the wrong type, or `spec.args` doesn't declare arguments.
---
---Example:
---```lua
---moosub.motion{
---  name = "jump_ten",
---  target = function(cx, args)
---    local n = (args.count or 1) * 10
---    return math.min((cx:current() or 1) + n, cx:count())
---  end,
---}
---```
---@param spec moosub.MotionSpec The motion's name, aliases, description and `run`.
function moosub.motion(spec) end

---Registers an operator: a command that acts on the lines a
---motion covers (`dj`), the lines selected, or with the key
---typed twice (`dd`), the current line and as many after it as
---the count says.
---
---`spec.run(cx, span, args)` gets the ordinary `cx` and the
---`moosub.Span` it acts on, and is one undo step, as a command is.
---Names are as `moosub.command`'s.
---
---*For plugins only.*
---
---Errors: When `spec.name` or `spec.run` is missing or of the wrong type, or `spec.args` doesn't declare arguments.
---
---Example:
---```lua
---moosub.operator{
---  name = "shout",
---  run = function(cx, span, args)
---    for _, i in ipairs(span:lines()) do
---      cx:edit(i, {text = cx:line(i).text:upper()})
---    end
---  end,
---}
---```
---@param spec moosub.OperatorSpec The operator's name, aliases, description and `run`.
function moosub.operator(spec) end

---Stops the running command and shows `message` as it is.
---
---Use it for an error the user should read, such as a bad
---argument: other errors show as `Error: <message>`, with Lua's
---position in front. Like any error in a command, it undoes what
---the command changed so far. It never returns.
---
---*For plugins only.*
---
---Errors: Always: that is how it stops the command.
---
---Example:
---```lua
---local ms = math.tointeger(tonumber(args[1]))
---if not ms then moosub.fail("nudge: give a whole number of ms") end
---```
---@param message string What to show.
function moosub.fail(message) end

---Stops the running command over a bad argument, as the editor's
---own commands do: `message` shows as `<command>: <message>`.
---
---Like `moosub.fail` otherwise: it undoes what the command
---changed so far, and never returns.
---
---*For plugins only.*
---
---Errors: Always: that is how it stops the command.
---
---Example:
---```lua
---if not args[1] then moosub.usage("needs a name") end
---```
---@param message string What's wrong with the arguments.
function moosub.usage(message) end

---Reads a time argument as the timing commands take it: `1:02.5`,
---`300ms`, `2.5s`, `12f` (frames), any of them signed (`+300ms`)
---to be relative.
---
---*For plugins only.*
---
---Example:
---```lua
---local time, err = moosub.time(args[1])
---if not time then moosub.usage(err) end
---```
---@param word string The word.
---@return moosub.Time? time The time; nil when `word` isn't one.
---@return string? error Why not, when it isn't (`invalid time "x"`).
function moosub.time(word) end

---The names of all the settings, sorted.
---
---*For plugins only.*
---@return string[] names The names.
function moosub.setting_names() end

---Writes `ms` as the editor shows times: `0:01:02.500`.
---
---*For plugins only.*
---@param ms integer The time in ms.
---@return string text The text.
function moosub.format_time(ms) end

---Cuts `text` at its karaoke tags (`\k`, `\K`, `\kf`, `\ko`): each
---tag times the text that follows it, and the other override tags
---in its block go with that text. What comes before the first tag
---is dropped when it has neither tags nor text. Nil without
---karaoke tags.
---
---*For plugins only.*
---@param text string The line's text.
---@return integer[]? durations How long each syllable lasts, in ms.
---@return string[]? texts What each one holds: its text, behind a block of the other tags it had.
function moosub.split_karaoke(text) end

---Where each syllable of `text` ends, in ms after the line's
---start: its karaoke tags (`\k`, `\K`, `\kf`, `\ko`) time the
---text that follows them, one syllable each. Empty without tags.
---Syllable `n` lasts from `ends[n - 1]` (0 for the first) to
---`ends[n]`; boundary `n` is between syllables `n` and `n + 1`, at
---`ends[n]`.
---
---*For plugins only.*
---@param text string The line's text.
---@return integer[] ends The syllables' ends.
function moosub.karaoke_ends(text) end

---`text` with karaoke boundary `boundary` moved to `offset_ms` after
---the line's start, to the nearest centisecond.
---
---Only the two syllables on either side of it change, and the
---boundary stays between them: a syllable can shrink to nothing,
---never turn inside out. The last syllable then ends where the
---line does (`duration_ms`), taking up or giving back whatever the
---tags were off by. A boundary that doesn't exist leaves `text`
---as it is.
---
---*For plugins only.*
---@param text string The line's text.
---@param boundary integer The boundary, from 1.
---@param offset_ms integer Where it goes, in ms after the line's start.
---@param duration_ms integer How long the line lasts, in ms.
---@return string text The new text.
function moosub.karaoke_move_boundary(text, boundary, offset_ms, duration_ms) end

---`text` with the karaoke syllable that `offset_ms` after the
---line's start falls in cut in two there; the new tag goes in a
---block of its own. A syllable of one character (or none) keeps it
---and the right half is a held note with no text.
---
---*For plugins only.*
---@param text string The line's text.
---@param offset_ms integer Where to cut, in ms after the line's start.
---@return string? text The new text; nil when no syllable runs there, or a half would last nothing.
---@return integer? boundary The boundary the cut made, from 1.
function moosub.karaoke_split_syllable(text, offset_ms) end

---`text` with karaoke syllable `syllable` and the one after it made
---one: their durations add up in the first's tag and the second's
---tag goes. Nil without both.
---
---*For plugins only.*
---@param text string The line's text.
---@param syllable integer The first of the two syllables, from 1.
---@return string? text The new text.
function moosub.karaoke_join_syllable(text, syllable) end

---Adds a line checker, which runs on every line of every document
---the editor checks.
---
---The checker gets the same context and returns the same problems
---as a document's own `lint` (see `moosub.Checker`). A checker that
---raises an error, or returns something that isn't a list of
---problems, finds nothing; the editor says why once per message.
---
---*For plugins only.*
---
---Errors: When `checker` isn't a function.
---
---Example:
---```lua
---moosub.lint(function(context)
---  local text = context.line.text
---  local first, last = text:find("%.%.%.")
---  if not first then return {} end
---  return {{first = first, last = last, message = "use an ellipsis", fix = "…"}}
---end)
---```
---@param checker moosub.Checker The checker.
function moosub.lint(checker) end

---Adds a text checker, which runs on the text of every line the
---editor checks, and on the text being typed in the editing field.
---
---The checker gets the text as the document holds it (a hard line
---break is `\N`) and the language it is checked as, and returns
---problems as `moosub.lint` does. Unlike a line checker it sees no
---context, so the editor can ask it about text that isn't in the
---document yet, and applies the `fix` of its problems with `:fix`.
---One that raises an error, or returns something that isn't a list
---of problems, finds nothing; the editor says why once per message.
---
---*For plugins only.*
---
---Errors: When `checker` isn't a function.
---
---Example:
---```lua
---moosub.lint_text(function(text, language)
---  local first, last = text:find("%.%.%.")
---  if not first then return {} end
---  return {{first = first, last = last, message = "use an ellipsis", fix = "…"}}
---end)
---```
---@param checker moosub.TextChecker The checker.
function moosub.lint_text(checker) end

---Calls `handler` whenever the editor has an event of kind
---`event`. The one kind so far is `"key"`: a key chord finished
---(a binding with its count and register, an operator with its
---motion, a key bound to nothing, or a character typed), and the
---handler gets a `moosub.KeyPress`. Typed text is only counted.
---A handler that raises an error is told about once per message,
---and called again on the next event.
---
---*For plugins only.*
---
---Errors: When `event` isn't a kind the editor has, or `handler` isn't a function.
---
---Example:
---```lua
---local count = 0
---moosub.on("key", function(press)
---  count = count + #press.bindings
---end)
---```
---@param event string The kind of event: `"key"`.
---@param handler moosub.KeyHandler What to call.
function moosub.on(event, handler) end

---Starts a job, which runs after the command that started it
---ended.
---
---`work(job)` runs as a coroutine. What it returns goes to
---`apply(cx, result)`, which edits the document the job started
---on as one undo step, even when another is open by then; when
---that document was closed, nothing is applied and the editor
---says so. `cx:run` doesn't work in `apply`. An error in `work`
---kills the job's processes and shows as `name: error`. A name
---already running can't start a second job.
---
---*For plugins only.*
---
---Errors: When `spec` is wrong, the job's name is already running, or it isn't called from a command (or `apply` is given and no document is open).
---
---Example:
---```lua
---moosub.command{
---  name = "sizes",
---  run = function(cx)
---    moosub.job{
---      name = "sizes",
---      work = function(job)
---        local p = moosub.spawn{argv = {"wc", "-c", "/etc/hostname"}}
---        p:wait()
---        return p:read_line()
---      end,
---      apply = function(cx, result)
---        cx:edit(1, {note = result})
---      end,
---    }
---  end,
---}
---```
---@param spec moosub.JobSpec The job's name, `work`, and `apply`.
---@return moosub.Job job The job, to stop it.
function moosub.job(spec) end

---Starts a process without waiting for it.
---
---Its output and end come to `on_line` and `on_exit` as they
---happen, or to a job that calls `proc:read_line()` and
---`proc:wait()`. Spawned outside a job, it shows in the footer
---until it ends.
---
---*For plugins only.*
---
---Errors: When `spec` is wrong, the program can't be started, or it isn't called from a command.
---
---Example:
---```lua
---moosub.spawn{
---  argv = {"echo", "hello"},
---  on_line = function(line) moosub.log(line) end,
---}
---```
---@param spec moosub.SpawnSpec The program and its arguments, and what to do with them.
---@return moosub.Proc proc The process.
function moosub.spawn(spec) end

---Stops the job with this name, if it runs.
---
---*For plugins only.*
---
---Errors: When `name` isn't a string.
---
---Example:
---```lua
---moosub.stop_job("transcribe")
---```
---@param name string The job's name.
---@return boolean stopped Whether a job by that name was running.
function moosub.stop_job(name) end

---What a line checker gets: the line, where it is, and its document. Within one pass over a document the same table serves every line, with the line's fields changed: don't keep it, or its views, past the call.
---@class moosub.LintContext
---@field line moosub.Line The line being checked.
---@field index integer Its number, from 1.
---@field language string The language being checked.
---@field lines moosub.Line[] Every line of the document, read-only, from 1 (`#lines`, `lines[i]`, `ipairs`).
---@field script_info table<string, string> The document's `[Script Info]`, key to value.
---@field styles table<string, moosub.Style> The styles lines can use, by name: the document's own, and its includes' it lacks (only its own while an include can't be read).
---@field scene_changes_ms integer[] The video's scene changes, in ms, sorted; empty without a video.
---@field frame_times_ms integer[] When each video frame starts, in ms, sorted; empty without a video.
---@field soft_broken? fun(): string The line's text as autobreak would break it to fit the room between the margins, with a literal backslash and `n` for each soft break; nil when the line needs none, or when no measurer is loaded (no fonts). Only a plugin's checker has it.

---A problem a checker found, as a table: the span of the line's text it is about, why, and optionally the text that should replace the span. Spans are byte positions as `string.find` returns them, so `first, last = text:find(...)` fits as is. Positions past the text are clamped to it.
---@class moosub.Problem
---@field first integer Where the span starts: a byte position, from 1.
---@field last integer Where it ends: the position of its last byte, inclusive. `last = first - 1` is an empty span at `first`.
---@field message string What is wrong, shown to the user.
---@field fix? string What the span should be instead, when that is safe to apply without looking (`:fix` applies it).

---A problem `cx:problems()` found: a `moosub.Problem` and the line it is on.
---
---*For plugins only.*
---@class moosub.DocumentProblem
---@field line integer The line, from 1.
---@field first integer Where the span starts in the line's text: a byte position, from 1.
---@field last integer Where it ends: the position of its last byte, inclusive.
---@field message string What is wrong.
---@field fix? string What the span should be instead, if that is safe to apply without looking.

---A line of the document, read-only: what `cx:line(i)` and `context.lines[i]` give. It keeps the line as it was when read; editing the document afterwards doesn't change it. Unlike `moosub.ScriptLine`, `text` is the line's text in the language being edited.
---@class moosub.Line
---@field text string Its text.
---@field start_time integer When it starts, in ms.
---@field end_time integer When it ends, in ms.
---@field style string Its style's name.
---@field actor string Its actor name; `""` when none.
---@field layer integer Its layer.
---@field margin_l integer Its left margin in pixels; 0 means the style's.
---@field margin_r integer Its right margin in pixels; 0 means the style's.
---@field margin_v integer Its vertical margin in pixels; 0 means the style's.
---@field effect string Its ASS `Effect` field.
---@field postprocess string The postprocess call it names, as written: `"f(dy=7)"`; `""` when none.
---@field note string Its translator's note; `""` when none.
---@field comment boolean Whether it's a comment rather than dialogue.
---@field kind string Its event type, as the file writes it: `"Dialogue"`, `"Comment"`, or another type kept as it was.
---@field texts table<string, string> Its text in each language of a multilingual document, by language, without the empty ones: the language edited and the others alike (`text` is the one edited). Empty in a single-language document.
---@field neutral string Its text for every language without its own; `""` when none.
---@field own_note string Its translator's note itself. `note` is what the side column shows, which is the note only while it shows the notes (always in a single-language document); this is the note whatever it shows. `""` when none.

---The fields `cx:edit` and `cx:insert` set, as a table: any of `moosub.Line`'s. A name lines don't have, or a value of the wrong type, is an error; a float in an integer field (`1000.0` included) is the wrong type.
---
---*For plugins only.*
---@class moosub.LineFields
---@field text? string Its text.
---@field start_time? integer When it starts, in ms.
---@field end_time? integer When it ends, in ms.
---@field style? string Its style's name.
---@field actor? string Its actor name.
---@field layer? integer Its layer.
---@field margin_l? integer Its left margin in pixels.
---@field margin_r? integer Its right margin in pixels.
---@field margin_v? integer Its vertical margin in pixels.
---@field effect? string Its ASS `Effect` field.
---@field postprocess? string The postprocess call it names.
---@field note? string Its translator's note.
---@field comment? boolean Whether it's a comment rather than dialogue.
---@field kind? string Its event type: `"Dialogue"`, `"Comment"`, or another.
---@field texts? table<string, string> Languages' texts to set, by language: a language not named keeps its text and `""` removes one. An error in a single-language document, and with `text` or `note`.
---@field neutral? string Its text for every language without its own.
---@field own_note? string Its translator's note itself; see `moosub.Line`. An error with `note`.

---A style of the document's `[V4+ Styles]`, as a table of its fields. Colours are ASS colour strings as written (`"&H00FFFFFF"`, alpha then blue, green, red).
---@class moosub.Style
---@field name string Its name.
---@field font_name string Its font family.
---@field font_size number Its font size.
---@field primary_colour string The fill colour (`\1c`).
---@field secondary_colour string The karaoke colour (`\2c`).
---@field outline_colour string The border colour (`\3c`).
---@field back_colour string The shadow colour (`\4c`).
---@field bold boolean Bold.
---@field italic boolean Italic.
---@field underline boolean Underlined.
---@field strike_out boolean Struck out.
---@field scale_x number Horizontal scale, in percent.
---@field scale_y number Vertical scale, in percent.
---@field spacing number Extra space between letters, in pixels.
---@field angle number Rotation about the z axis, in degrees.
---@field outline number Border width, in pixels.
---@field shadow number Shadow distance, in pixels.
---@field border_style integer 1 for a border and shadow, 3 for an opaque box.
---@field alignment integer Numpad alignment, 1 to 9 (`\an`).
---@field margin_l integer Left margin, in pixels.
---@field margin_r integer Right margin, in pixels.
---@field margin_v integer Vertical margin, in pixels.
---@field encoding integer The font's character set, as ASS numbers it.

---A reading over a stretch of text: `reading` goes above `text:sub(start, last)`.
---@class moosub.Ruby
---@field start integer The first byte of the stretch, 1-based.
---@field last integer The last byte of the stretch, inclusive.
---@field reading string The reading, in hiragana.

---How `moosub.text_outline` lays text out, as Python's keyword arguments. Unknown keys are an error.
---@class moosub.OutlineOpts
---@field bold? boolean Bold letters (false).
---@field italic? boolean Italic letters (false).
---@field scale_x? number Horizontal scale in percent (100).
---@field scale_y? number Vertical scale in percent (100).
---@field spacing? number Extra pixels between letters (0).
---@field align? string `"left"`, `"center"` (the default) or `"right"`: how lines of several widths line up.
---@field step? number The longest segment in pixels (1).
---@field tolerance? number Points straying less than this from a straight line are dropped (0 keeps them all).
---@field keep_specks? boolean Leave contours too small to simplify as they are (true).

---Where `outline:drawing` puts the points and how it writes them.
---@class moosub.DrawingOpts
---@field dx? number Added to every x (0).
---@field dy? number Added to every y (0).
---@field precision? integer Decimals a coordinate (2, at most 17).

---One wave of a warp: `amp * sin(kx*X + ky*Y + w*t + phase)` added to the point's `axis`, X and Y being what the field's `frame` says. Missing numbers are 0.
---@class moosub.Wave
---@field axis string `"x"` or `"y"`: the coordinate the wave moves.
---@field amp? number How far it moves points, in pixels.
---@field kx? number Radians a pixel along X.
---@field ky? number Radians a pixel along Y.
---@field w? number Radians a millisecond of `t`.
---@field phase? number Radians added to the angle.

---A displacement field for `outline:warped`. For each point p, with `r = p - origin`, the moved point is `p + stretch * r + push + normal * n` (n the point's unit normal, out of the fill), plus each of `waves`. Pairs are `{x, y}`; missing terms are 0 and unknown keys an error.
---@class moosub.WarpField
---@field origin? number[] `{x, y}`: the point `r` is measured from.
---@field stretch? number[] `{x, y}`: how much of `r` is added, per axis.
---@field push? number[] `{x, y}`: added to every point.
---@field normal? number Pixels every point moves along its normal.
---@field frame? string What a wave reads as X, Y: `"relative"` (the default) is `r`; `"absolute"` is `offset + p`.
---@field offset? number[] `{x, y}`: where the outline is placed (its `\pos`), for the absolute frame.
---@field waves? moosub.Wave[] The waves, added in order.

---Text as closed polylines, kept in Rust. Methods return new outlines; `contours` copies the points into Lua when a script needs them one by one.
---@class moosub.Outline
---@field width number The layout box's width in pixels: the widest line's advance.
---@field height number The layout box's height in pixels: the lines' heights.
---@field count integer How many points there are, over all contours.
local Outline = {}

---The smallest box around the points; all 0 without points.
---@return number left The leftmost x.
---@return number top The topmost y.
---@return number right The rightmost x.
---@return number bottom The bottommost y.
function Outline:bounds() end

---The mean of the points (`water_in`'s centre); 0, 0
---without points.
---@return number x The mean x.
---@return number y The mean y.
function Outline:centroid() end

---The outline scaled from the origin, its box too: the
---squeeze libass gives drawings on a video of another shape
---than the script's.
---
---Example:
---```lua
---local narrow = outline:scaled(0.75, 1)
---```
---@param sx number The factor for x.
---@param sy? number The factor for y; `sx` when left out.
---@return moosub.Outline outline The scaled outline.
function Outline:scaled(sx, sy) end

---The outline moved by `dx`, `dy`; its box keeps its size.
---@param dx number Pixels to the right.
---@param dy number Pixels down.
---@return moosub.Outline outline The moved outline.
function Outline:translated(dx, dy) end

---The points copied into Lua, a flat `{x1, y1, x2, y2, ...}`
---list a contour: for a script that moves points in a way no
---warp field covers. `moosub.outline_from` turns the lists
---back into an outline.
---@return number[][] contours The contours.
function Outline:contours() end

---The outline as ASS drawing commands, for an event's text
---after `\p1`: `m x y l x y x y ...` a contour, contours of
---fewer than 3 points left out. Formatted in Rust, as
---Python's `drawing`.
---
---Errors: When `opts` has a key other than `dx`, `dy` and `precision`, or a precision past 17.
---
---Example:
---```lua
---local text = '{\\an7\\pos(10,20)\\p1}' .. outline:drawing()
---```
---@param opts? moosub.DrawingOpts An offset for every point, and the decimals.
---@return string drawing The drawing.
function Outline:drawing(opts) end

---The outline with every point moved by the field `field` at
---`t` ms, the loop run in Rust. Normals, when the field has
---a `normal` term, are found once per outline and kept.
---
---Errors: When `field` or a wave has an unknown key, or a `frame` or `axis` that isn't one of the names above.
---
---Example:
---```lua
---local k = 2 * math.pi / 60
---local bent = outline:warped({
---  frame = "absolute", offset = {left, top},
---  waves = {{axis = "y", amp = 4, kx = k, w = 2 * math.pi / 700}},
---}, t)
---```
---@param field moosub.WarpField The displacement field.
---@param t? number The time the waves' `w` multiplies, in ms; 0 when left out.
---@return moosub.Outline outline The moved outline.
function Outline:warped(field, t) end

---A compiled regular expression.
---
---*For plugins only.*
---@class moosub.Regex
local Regex = {}

---The first match at or after byte `init`.
---
---*For plugins only.*
---
---Errors: When the match backtracks too far.
---
---Example:
---```lua
---local m = moosub.regex.compile("(?<=\\S) {2,}(?=\\S)"):find("a  b")
----- m.start == 2, m.last == 3
---```
---@param text string The text to search.
---@param init? integer Where to start, from 1 (1). Lookbehind still sees the text before it.
---@return moosub.Match? match The match; nil when there is none.
function Regex:find(text, init) end

---Every match, one after the other, none overlapping.
---
---*For plugins only.*
---
---Errors: When the match backtracks too far.
---
---Example:
---```lua
---for _, m in ipairs(moosub.regex.compile("\\p{Lu}+"):find_all(text)) do
---  print(m.start, m.text)
---end
---```
---@param text string The text to search.
---@return moosub.Match[] matches The matches, in order; empty when there are none.
function Regex:find_all(text) end

---Whether the text has a match.
---
---*For plugins only.*
---
---Errors: When the match backtracks too far.
---@param text string The text to search.
---@return boolean found True when something matches.
function Regex:test(text) end

---The text with its matches replaced.
---
---In `with`, `$1` and `${name}` are the match's groups
---and `$$` is a `$`.
---
---*For plugins only.*
---
---Errors: When the match backtracks too far.
---
---Example:
---```lua
---local plain = moosub.regex.compile("\\{[^}]*\\}"):replace(line.text, "")
---```
---@param text string The text to change.
---@param with string What goes in place of each match.
---@param limit? integer Replace this many matches at most (all).
---@return string text The new text.
function Regex:replace(text, with, limit) end

---One match of a regular expression.
---
---*For plugins only.*
---@class moosub.Match
---@field start integer The first byte, from 1.
---@field last integer The last byte, inclusive; `start - 1` for an empty match.
---@field text string The matched text.
---@field groups (string|false)[] The groups by number, from 1: their text, or `false` for one that took no part in the match.
---@field named table<string, string> The named groups' text, `(?<name>...)`; a name whose group took no part is left out.
---@field first integer The same as `start`, as `moosub.Span` and the other ranges call their first number.

---A time argument, as `moosub.time` reads it; `cx:resolve_time` turns it into ms.
---
---*For plugins only.*
---@class moosub.Time
---@field ms integer The time in ms; 0 for one in frames.
---@field relative boolean Whether it was signed: a move from a time, not a time.
---@field frames? integer The frames, for one in frames (`12f`, `-1f`).

---A finished key chord, as a `moosub.on("key", ...)` handler gets it.
---
---*For plugins only.*
---@class moosub.KeyPress
---@field mode string The editor's mode when the chord started, as `bindings.txt` names it: `timing`, `text_normal`, ...
---@field keys string The chord's keys, joined (`3dd`, `"ayy`, `<c-d>`); a character typed as text is left out.
---@field bindings moosub.KeyBinding[] The bindings it ran, in order (an operator, then its motion); empty for typing or a key bound to nothing.
---@field typed integer How many characters it typed into a field, the command line or a list's filter.
---@field document? string The active document's file, if it has one.

---A key binding, as `cx:bindings` lists it and a `moosub.KeyPress` names the ones it ran.
---
---*For plugins only.*
---@class moosub.KeyBinding
---@field mode string The mode it is bound in, as `bindings.txt` names it (`any` for every mode).
---@field keys string Its keys, joined (`gK`, `<c-d>`).
---@field command string Its command line; a sequence's steps are joined by ` ; `.

---A place in the document, as `cx:spots` lists them.
---
---*For plugins only.*
---@class moosub.Spot
---@field name? string The mark's name; nil for a jump or a change.
---@field line integer The line's number, from 1.
---@field column integer The column, from 0, in characters of the text.
---@field text string The line's text.

---The player's state, as `cx:playback` gives it.
---
---*For plugins only.*
---@class moosub.Playback
---@field speed number The speed, a factor: 1.0 is normal.
---@field volume integer The volume, 0 to 100.
---@field muted boolean Whether the audio is muted.

---What `cx:describe_setting` tells of a setting.
---
---*For plugins only.*
---@class moosub.SettingInfo
---@field text string The setting as `:set name?` shows it: `name=value`.
---@field boolean boolean Whether it is an on/off setting.
---@field restart boolean Whether it is only read at startup.
---@field changed boolean Whether its value differs from its default.
---@field doc string What the setting's doc comment says; empty when it has none.
---@field state boolean Whether it is the program's own memory (window size, waveform zoom, `ui.` settings) rather than a choice.

---What `cx:set_playback` changes: any of the player's state.
---
---*For plugins only.*
---@class moosub.PlaybackEdit
---@field speed? number The speed, a factor: 1.0 is normal.
---@field volume? integer The volume, 0 to 100.
---@field muted? boolean Whether the audio is muted.

---One of the lines `cx:split_line` cuts a line into.
---
---*For plugins only.*
---@class moosub.LinePiece
---@field start_time integer Where it starts, in ms.
---@field end_time integer Where it ends, in ms.
---@field text string Its text.

---What `moosub.command` registers.
---
---*For plugins only.*
---@class moosub.CommandSpec
---@field name string The command's name, typed after `:`.
---@field run fun(cx: moosub.Cx, args: moosub.CommandArgs) Runs the command; `args` holds the words typed after the name.
---@field aliases? string[] Other names the command answers to.
---@field description? string One line for the command list and completion.
---@field range? boolean Whether it takes a range (`:3,7name`): the lines in it are selected while it runs, so `cx:selection()` is the range. Without it a range is an error. Default false.
---@field complete? string[] The words the command line offers after the name, besides the options and choices `args` declares.
---@field args? (string|moosub.Arg|moosub.ArgGroup)[] The arguments the command takes, declared as Python's argparse does (without abbreviations or `-h`): the words typed are read by them, a bad one refused with argparse's message and the usage line (`sort_subs: argument field: invalid choice: 'x' (choose from actor, end) (usage: sort_subs [--reverse] {actor,end})`), and `run`'s `args` holds each one's value by its `dest`. Without it, `run` gets the words as they are.
---@field positional_only? boolean With `args`: every word is a positional, even one starting with `-` (`:shift -1.2s`), as after argparse's `--`. Default false.
---@field hidden? boolean Whether the command is left out of the command list and completion; it can still be run by name or key. Default false.

---One argument in `moosub.CommandSpec.args`: its names first, (`args[1]` onwards: one for a positional, the spellings of an option), then argparse's `add_argument` keywords. A name starting with `-` makes an option (`--name value` or `--name=value`), else a positional. A bare string stands for `{name}`, but an option given so is a flag (`action = "store_true"`). Its value in `args` is under its `dest`: the first long name without its dashes, `-` read as `_`; nil when not given and without a default.
---
---*For plugins only.*
---@class moosub.Arg
---@field action? "store_true" `\"store_true\"` for a flag: true when given, else false.
---@field type string|fun(word: string): (string|number|boolean|nil) What its words are read as: `\"string\"` (the default), `\"int\"`, `\"float\"`, `\"time\"` (a `moosub.Time`, as `moosub.time` reads it), or a function of the word giving its value (a string, number or boolean), or nil and the message to refuse it with (`unknown color 'x'`), as argparse's `type=` function does.
---@field nargs? string A positional's word count: `\"?\"` (one if there is one), `\"*\"` (any), `\"+\"` (at least one) or `\"...\"` (every word left, options too). Those but `\"?\"` give a list.
---@field choices? (string|integer|number)[] The only values it takes, of its type.
---@field default any Its value when not given.
---@field required? boolean Whether an option must be given. Default false.
---@field metavar? string What stands for its value in the usage line.
---@field dest? string The key of its value in `args`.

---Options of which at most one may be given (argparse's mutually exclusive group), in `moosub.CommandSpec.args`.
---
---*For plugins only.*
---@class moosub.ArgGroup
---@field one_of (string|moosub.Arg)[] The options, each as in a command's `args`.
---@field required? boolean Whether one must be given. Default false.

---What `moosub.motion` registers.
---
---*For plugins only.*
---@class moosub.MotionSpec
---@field name string The motion's name, typed after `:` or bound to a key.
---@field target? fun(cx: moosub.MotionCx, args: moosub.CommandArgs): integer Returns the line to go to, from 1; nil to stay. `args` is as a command's, with `args.count` the count typed.
---@field aliases? string[] Other names the motion answers to.
---@field description? string One line for the command list and completion.
---@field hidden? boolean Whether it is left out of the command list and completion. Default false.
---@field complete? string[] The words completion offers after the name.
---@field args? (string|moosub.Arg|moosub.ArgGroup)[] The arguments it takes, declared as a command's `args` are.
---@field positional_only? boolean With `args`: every word is a positional, even one starting with `-` (`:relative -1`). Default false.

---What `moosub.operator` registers.
---
---*For plugins only.*
---@class moosub.OperatorSpec
---@field name string The operator's name, typed after `:` or bound to a key.
---@field run fun(cx: moosub.Cx, span: moosub.Span, args: moosub.CommandArgs) Acts on `span`; `args` is as a command's.
---@field aliases? string[] Other names the operator answers to.
---@field description? string One line for the command list and completion.
---@field hidden? boolean Whether it is left out of the command list and completion. Default false.
---@field complete? string[] The words completion offers after the name.
---@field args? (string|moosub.Arg|moosub.ArgGroup)[] The arguments it takes, declared as a command's `args` are.
---@field positional_only? boolean With `args`: every word is a positional, even one starting with `-`. Default false.

---What a command's `run` gets after `cx`: the words typed after its name, `args[1]` onwards, split as a shell would (quotes keep spaces). `:upper a 'b c'` gives `{"a", "b c"}`.
---
---*For plugins only.*
---@class moosub.CommandArgs
---@field [integer] string A word, from 1.
---@field count? integer The count the command was run with, as a key binding passes one; nil when there is none (a command typed after `:` has none).
---@field register? string The register typed before the command (`"a` gives `"a"`), for it to pass on to `cx:yank_lines` and `cx:delete_lines`; nil when none was typed.

---A command's handle on the editor (see above).
---
---*For plugins only.*
---@class moosub.Cx
local Cx = {}

---How many lines the document has.
---
---*For plugins only.*
---@return integer n The number of lines.
function Cx:count() end

---Line `i`, as it is now.
---
---The view keeps the line as it was read: after `cx:edit(i, ...)`
---read it again for the new values.
---
---*For plugins only.*
---@param i integer The line's number, from 1.
---@return moosub.Line? line The line; nil when there's no line `i`.
function Cx:line(i) end

---Every line, for a generic `for`, without copying them.
---
---*For plugins only.*
---
---Example:
---```lua
---for i, line in cx:lines() do
---  if line.text == "" then cx:flash(("line %d is empty"):format(i)) end
---end
---```
---@return (fun(cx: moosub.Cx, i: integer): integer?, moosub.Line?) next The iterator function.
---@return moosub.Cx cx Its state, `cx`.
---@return integer start Its start, 0.
function Cx:lines() end

---The lines whose fields have all the values given, compared
---without reading every line into Lua: a whole-document search
---that costs only the lines it finds.
---
---*For plugins only.*
---
---Errors: When a field is as `cx:edit` refuses.
---
---Example:
---```lua
---for _, i in ipairs(cx:find({actor = "Bob"})) do
---  cx:edit(i, {actor = "Carol"})
---end
---```
---@param fields moosub.LineFields The values to look for, as `cx:edit` takes them.
---@return integer[] lines Their numbers, from 1, in order; empty when none match.
function Cx:find(fields) end

---The line the cursor is on.
---
---*For plugins only.*
---@return integer? i Its number, from 1; nil when the document has no lines.
function Cx:current() end

---The lines the command works on: the selection, the range of
---`:A,Bname`, or the current line when nothing is selected.
---
---*For plugins only.*
---@return integer[] lines Their numbers, from 1, in order; empty when there are none.
function Cx:selection() end

---The span of lines the command works on: from the selection's
---first line to its last, the range of `:A,Bname`, or the
---current line when nothing is selected.
---
---*For plugins only.*
---@return integer? first Its first line, from 1; nil when there are no lines.
---@return integer? last Its last line.
function Cx:range() end

---The time `time` names, from `from_ms` when it's relative:
---frames count on the video's frame times.
---
---*For plugins only.*
---@param time moosub.Time The time.
---@param from_ms integer What a relative time moves from, in ms.
---@return integer? ms The time in ms (a relative one in ms stops at 0); nil when it's in frames and no video is open.
---@return string? error Why not (`times in frames need a video`).
function Cx:resolve_time(time, from_ms) end

---Moves line `i`'s start or end to `ms`, as the timing
---commands do: with the `timing_autoglue` setting, the
---neighbour ending (or starting) on the same frame goes along.
---
---*For plugins only.*
---
---Errors: When there's no line `i`, or `edge` is neither.
---@param i integer The line's number, from 1.
---@param edge string `"start"` or `"end"`.
---@param ms integer The new time in ms.
function Cx:set_boundary(i, edge, ms) end

---The visual selection's first and last line; nil when there's
---none. Unlike `range`, never the current line alone.
---
---*For plugins only.*
---@return integer? first Its first line, from 1.
---@return integer? last Its last line.
function Cx:visual() end

---Makes lines `first` to `last` the visual selection, or
---clears it when called with no lines. The lines aren't
---checked against the document: a selection can outlast the
---lines it covered.
---
---*For plugins only.*
---@param first? integer Where it starts, from 1.
---@param last? integer Where it ends.
function Cx:set_visual(first, last) end

---Makes the other end of the visual selection the active one,
---and the current line: where the cursor goes on `o`. Does
---nothing without a selection.
---
---*For plugins only.*
function Cx:swap_visual_ends() end

---Toggles the current line in the selection: selected when it
---was not, left out when it was, the selection gone when it
---ends up empty.
---
---*For plugins only.*
function Cx:toggle_current_selected() end

---Moves `lines` one slot up (`direction` -1) or down (1) each,
---past whatever line is there, keeping their order; the current
---line and the selection go with them.
---
---*For plugins only.*
---
---Example:
---```lua
---local lines = cx:selection()
---if cx:move_lines(lines, -1) then
---  for k, i in ipairs(lines) do lines[k] = i - 1 end
---end
---```
---@param lines integer[] The lines' numbers, from 1.
---@param direction integer -1 or 1.
---@return boolean moved False when a line was already at the edge: nothing moved.
function Cx:move_lines(lines, direction) end

---Reorders the lines from `first` on: the line now `order[1]`
---goes first, and so on. Each line keeps its fields, and the
---current line and the selection stay where they are.
---
---*For plugins only.*
---
---Errors: When `order` isn't such a reordering.
---
---Example:
---```lua
----- reverses lines 3 to 5
---cx:permute(3, {5, 4, 3})
---```
---@param first integer Where the reordered lines start, from 1.
---@param order integer[] Line numbers from `first` to `first + #order - 1`, each once.
function Cx:permute(first, order) end

---Changes some of line `i`'s fields.
---
---*For plugins only.*
---
---Errors: When there's no line `i`, when a field isn't one lines have, or when a value has the wrong type (`start_time wants an integer`).
---
---Example:
---```lua
---local line = cx:line(i)
---cx:edit(i, {end_time = line.end_time + 500, note = "extended"})
---```
---@param i integer The line's number, from 1.
---@param fields moosub.LineFields The fields to set; the others stay as they are.
function Cx:edit(i, fields) end

---Inserts a blank line before line `i`, as the editor's own
---insert does: it takes the gap's times (up to five seconds
---after the line before, ending by the line after), becomes
---the current line, and the selection is cleared.
---
---`i` may be one past the last line, to append; a document
---with no lines takes `i` 1.
---
---*For plugins only.*
---
---Errors: When `i` is past the end by more than one.
---@param i integer The line to insert before, from 1.
function Cx:new_line(i) end

---Inserts a new line before line `i`.
---
---The new line is an empty dialogue line with the fields given.
---In a multilingual document it takes `texts` and `neutral`
---like the others, and its `text` is the language being
---edited. `i` may be one past the last line, to append.
---
---*For plugins only.*
---
---Errors: When `i` is out of range, or a field is as `cx:edit` refuses.
---
---Example:
---```lua
---local line = cx:line(i)
---cx:insert(i + 1, {
---  text = "(continued)",
---  start_time = line.end_time,
---  end_time = line.end_time + 1000,
---  style = line.style,
---})
---```
---@param i integer Where the new line goes, from 1 to `cx:count() + 1`.
---@param fields? moosub.LineFields Its fields; nil for an empty line.
function Cx:insert(i, fields) end

---Removes `n` lines starting at line `i`.
---
---Fewer go when the document ends first; an `n` under 1 removes
---one.
---
---*For plugins only.*
---
---Errors: When there's no line `i`.
---@param i integer The first line to remove, from 1.
---@param n? integer How many; default 1.
function Cx:remove(i, n) end

---Puts lines in a register, as yanking them does: whole
---subtitles, pasted back as lines. They need not be next to
---each other. The lines are shared with the document, not
---copied, so a long span costs the same as a short one.
---
---*For plugins only.*
---
---Errors: When one is not a line, or `reg` names no register.
---@param lines integer[]|moosub.Span The lines' numbers, from 1, kept in this order; or a `moosub.Span`, which is faster for a long one.
---@param reg? string The register's name: `"a"` to `"z"`, `"A"` to `"Z"` to add to one, `"0"` to `"9"`, `"-"`, `"_"` or `"\""` (the default). Like a yank, it sets `"0"` unless it is named.
function Cx:yank_lines(lines, reg) end

---What a register holds, for a command that shows or uses it.
---
---*For plugins only.*
---
---Errors: When `reg` names no register.
---
---Example:
---```lua
---local text, linewise = cx:register("a")
---```
---@param reg string The register's name, as for `reg` of `cx:yank_lines`.
---@return string? text Its text (whole subtitles a row each); nil when empty.
---@return boolean? linewise Whether it is whole lines, as a yank of lines leaves it.
---@return integer? lines How many subtitles, when it holds whole ones.
function Cx:register(reg) end

---Removes lines, all at once and as one edit: the cursor goes
---to the first removed position (or the last line if that is
---gone), and the selection is dropped. Unlike `cx:remove` the
---lines need not be next to each other. With `reg` the
---lines are also put in that register, as a delete does
---(it sets `"\""` and `"1"`, moving `"1"` to `"8"` down a
---place, but not `"0"`); without, they are not kept.
---
---*For plugins only.*
---
---Errors: When one is not a line, or `reg` names no register.
---@param lines integer[]|moosub.Span The lines' numbers, from 1, in any order; or a `moosub.Span`, which is faster for a long one.
---@param reg? string The register to keep them in, as for `cx:yank_lines`; nil to keep nothing.
function Cx:delete_lines(lines, reg) end

---A `[Script Info]` value.
---
---*For plugins only.*
---@param key string Its key, as written in the file: `"PlayResX"`.
---@return string? value The value; nil when the key isn't there.
function Cx:info(key) end

---Sets or removes a `[Script Info]` value.
---
---*For plugins only.*
---@param key string Its key.
---@param value? string The new value; nil removes the key.
function Cx:set_info(key, value) end

---The document's file.
---
---*For plugins only.*
---@return string? path Its path; nil for a document never saved.
function Cx:path() end

---Runs another command, as `:name words...` would, within this
---command's undo step.
---
---*For plugins only.*
---
---Errors: When the command doesn't exist or fails: the error is its message, shown as it is if not caught.
---
---Example:
---```lua
---cx:run("sub_delete")
---```
---@param name string The command's name or alias.
---@param ... string Its words.
function Cx:run(name, ...) end

---Runs another command with a count, as a key typed after
---`count` would, within this command's undo step.
---
---*For plugins only.*
---
---Errors: When the command doesn't exist or fails: the error is its message, shown as it is if not caught.
---
---Example:
---```lua
---cx:run_counted(3, "relative", "1") -- three lines down
---```
---@param count? integer The count; nil for none (which is not 1: some commands tell the two apart).
---@param name string The command's name or alias.
---@param ... string Its words.
function Cx:run_counted(count, name, ...) end

---Shows `message` in the editor's footer.
---
---*For plugins only.*
---@param message string What to show.
function Cx:flash(message) end

---Clears the message line.
---
---*For plugins only.*
function Cx:clear_flash() end

---Shows `rows` over the grid under `title`, as a popup list
---the user closes.
---
---*For plugins only.*
---
---Example:
---```lua
---cx:show_list("Actors", {"Mako (2)", "Guy (1)"})
---```
---@param title string The popup's title.
---@param rows string[] Its rows, top first.
function Cx:show_list(title, rows) end

---Everything the checkers (the editor's and the plugins') find
---in the document, the lines top first and each line's
---problems in the order its checkers found them. A checker
---sees the video's scene cuts and the document's language, as
---it does while the editor marks the grid.
---
---*For plugins only.*
---
---Example:
---```lua
---for _, found in ipairs(cx:problems()) do
---  print(found.line, found.message)
---end
---```
---@return moosub.DocumentProblem[] found The problems.
function Cx:problems() end

---The places marks, the jump list or the change list name that
---are still in the document, as `:marks`, `:jumps` and
---`:changes` list them: marks by name, the others oldest
---first.
---
---*For plugins only.*
---
---Errors: When `kind` is none of those.
---
---Example:
---```lua
---for _, spot in ipairs(cx:spots("marks")) do
---  print(spot.name, spot.line, spot.text)
---end
---```
---@param kind string `"marks"`, `"jumps"` or `"changes"`.
---@return moosub.Spot[] spots The places.
function Cx:spots(kind) end

---Every key binding, the bundled ones with the user's
---changes, sorted by mode and keys.
---
---*For plugins only.*
---
---Example:
---```lua
---for _, binding in ipairs(cx:bindings()) do
---  print(binding.mode, binding.keys, binding.command)
---end
---```
---@return moosub.KeyBinding[] bindings The bindings.
function Cx:bindings() end

---The player's speed, volume and mute.
---
---*For plugins only.*
---@return moosub.Playback state The player's state.
function Cx:playback() end

---Sets the player's speed, volume or mute: the fields given.
---
---The speed is clamped to what the player takes, the volume
---to 0..100; a field left out stays as it is.
---
---*For plugins only.*
---
---Errors: When a field has the wrong type.
---
---Example:
---```lua
---local volume = cx:playback().volume
---cx:set_playback({volume = volume + 5})
---```
---@param fields moosub.PlaybackEdit The fields to change.
function Cx:set_playback(fields) end

---Asks the frontend to size the video pane to the picture's
---aspect, so it shows no bars; a frontend without panes
---ignores it.
---
---*For plugins only.*
function Cx:fit_video() end

---Asks the frontend to move a splitter by `steps` of a
---twentieth of its length each: `media` grows the video and
---the spectrogram over the grid, `video` the video over the
---spectrogram; negative steps shrink them. A frontend
---without panes ignores it.
---
---*For plugins only.*
---@param split string `media` or `video`.
---@param steps integer How far, negative to shrink.
function Cx:resize_pane(split, steps) end

---Asks the frontend to switch its window in or out of
---fullscreen; a frontend without a window ignores it.
---
---*For plugins only.*
function Cx:toggle_fullscreen() end

---The style `name` as the document's lines use it: its own, or
---one its includes bring in (only its own while an include
---can't be read).
---
---The styles are read once, when a command first asks.
---
---*For plugins only.*
---@param name string The style's name.
---@return moosub.Style? style The style; nil when there's none of that name.
function Cx:style(name) end

---The names of the styles the document itself defines, in
---its order; the ones its includes bring in are not among
---them.
---
---*For plugins only.*
---@return string[] names The names.
function Cx:style_names() end

---The editor's mode: `"normal"`, `"timing"`, `"visual"`,
---`"op_pending"`, `"command_line"`, `"text_normal"`,
---`"text_insert"`, `"text_visual"` or `"overlay"`.
---
---*For plugins only.*
---@return string mode The mode's name.
function Cx:mode() end

---The grid's visible window: the line at its top and how many
---rows it shows.
---
---*For plugins only.*
---@return integer top The first visible line, from 1.
---@return integer height How many rows the grid shows.
function Cx:viewport() end

---Scrolls the grid so line `top` is its first visible one,
---leaving the cursor and the selection where they are. `top`
---is not clamped: past the document's end the grid shows
---nothing.
---
---*For plugins only.*
---
---Errors: When `top` is less than 1.
---@param top integer The line to show first, from 1.
function Cx:set_viewport_top(top) end

---Moves text normal mode's edit to line `i`, as a click on
---that line does: what was typed is written back to the old
---line, `i` becomes the current line, and the same field of it
---opens for editing. Does nothing in any other mode.
---
---*For plugins only.*
---
---Errors: When there's no line `i`.
---@param i integer The line's number, from 1.
function Cx:reopen_field_edit(i) end

---Borrows timing mode for the next key, as `<c-t>` does, like
---vim's insert-mode `<c-o>`: what was typed in the field is
---written to the line, the key runs in timing mode, then the
---mode and the edit come back. Does nothing while a key is
---already borrowed, or in the command line or an overlay.
---
---*For plugins only.*
function Cx:enter_timing_once() end

---Returns to normal mode, as an edit made from visual mode
---does once it's done.
---
---*For plugins only.*
function Cx:normal_mode() end

---The playhead, in ms; nil with no video.
---
---*For plugins only.*
---@return integer? ms Where the playhead is.
function Cx:position() end

---Whether the video is playing.
---
---*For plugins only.*
---@return boolean playing False when paused or with no video.
function Cx:playing() end

---Makes line `i` current; with `follow` false, the playhead
---stays where it is instead of seeking to the line.
---
---*For plugins only.*
---
---Errors: When there's no line `i`.
---@param i integer The line's number, from 1.
---@param follow? boolean Whether the playhead goes to the line. Default true.
function Cx:set_current(i, follow) end

---A setting's value, as `:set name` shows it: a boolean, an
---integer, a number, or a string (a color as `#rrggbb`).
---
---*For plugins only.*
---
---Errors: When there's no setting `name`.
---
---Example:
---```lua
---local ms = cx:setting("default_sub_duration_ms")
---```
---@param name string The setting's name.
---@return boolean|integer|number|string value Its value.
function Cx:setting(name) end

---Sets a setting, as `:set name=value` does: the value is
---checked and clamped to the setting's range.
---
---*For plugins only.*
---
---Errors: When there's no setting `name`, or `value` isn't one it takes.
---
---Example:
---```lua
---cx:set_setting("waveform_span_ms", 6000)
---```
---@param name string The setting's name.
---@param value boolean|integer|number|string Its new value.
function Cx:set_setting(name, value) end

---What is known of a setting: how `:set` shows it, and
---whether it is on/off, needs a restart or was changed.
---
---*For plugins only.*
---
---Example:
---```lua
---local info = cx:describe_setting("scrolloff")
---```
---@param name string The setting's name.
---@return moosub.SettingInfo? info Its description; nil when there's no setting `name`.
function Cx:describe_setting(name) end

---Puts a setting back to its default, as `:set name&` does.
---
---*For plugins only.*
---
---Errors: When there's no setting `name`.
---@param name string The setting's name.
function Cx:reset_setting(name) end

---`ms` moved `delta` frames along the video (back when
---negative), stopping at the first and last frame; `ms` as it
---is with no video.
---
---*For plugins only.*
---@param ms integer Where to start, in ms.
---@param delta integer How many frames to move.
---@return integer ms Where that lands, in ms.
function Cx:step_frames(ms, delta) end

---The frame nearest `ms` (the earlier one on a tie); nil with
---no video.
---
---*For plugins only.*
---@param ms integer The time, in ms.
---@return integer? ms The frame's time, in ms.
function Cx:nearest_frame(ms) end

---The nearest keyframe (or scene change the video band found)
---before or after `ms`.
---
---*For plugins only.*
---
---Errors: When `kind` or `direction` is neither.
---@param kind string `"keyframe"` or `"scene"`.
---@param ms integer The time, in ms.
---@param direction string `"prev"` (strictly before) or `"next"` (strictly after).
---@param steps? integer How many marks that way; held to the last one there is. Defaults to 1.
---@return integer? ms The mark's time, in ms; nil when there's none that way.
---@return string? error Why there are no marks at all (`No scene changes (yet)`); nil when there are.
function Cx:mark(kind, ms, direction, steps) end

---What line `i`'s text would be with the soft breaks autobreak
---puts in it, as the file would be written: the text with
---ASS's soft break, a backslash and a lower-case `n`, at each
---break. Nil when the line needs none, has a break of its
---own, isn't a line to break, or when there is no text
---measurer (the editor has no renderer).
---
---The breaks are computed for the whole document when first
---asked, and not again: ask in a command that hasn't edited
---the lines.
---
---*For plugins only.*
---
---Errors: When there is no such line.
---
---Example:
---```lua
---local broken = cx:soft_broken(1)
---if broken then cx:flash(broken) end
---```
---@param i integer The line's number, from 1.
---@return string? text The text with breaks; nil when it stays as it is.
function Cx:soft_broken(i) end

---The language (or `"note"`) the side column shows next to the
---text being edited, which `line.note` holds in each line.
---
---*For plugins only.*
---@return string? side The key; nil in a single-language document.
function Cx:side_column() end

---The document's audio file, as the spectrogram would load it
---(no fallback to the video).
---
---*For plugins only.*
---@return string? path The path; nil when the document has no audio file that exists.
function Cx:audio_path() end

---The document's video file.
---
---*For plugins only.*
---@return string? path The path; nil when the document has no video file that exists.
function Cx:video_path() end

---When each frame of the video starts, in ms, sorted.
---
---*For plugins only.*
---@return integer[] times The times; empty without a video.
function Cx:frame_times() end

---The video's keyframes, in ms, sorted.
---
---*For plugins only.*
---@return integer[] times The times; empty without a video.
function Cx:keyframes() end

---The scene changes the video band has found so far, in ms,
---sorted.
---
---*For plugins only.*
---@return integer[] times The times; empty with none found.
function Cx:scene_cuts() end

---Why there's no video to play: its error, or `No active
---video`.
---
---*For plugins only.*
---@return string reason What to tell the user.
function Cx:no_video() end

---Auditions the half second either side of `ms` when the
---`timing_preview` setting is on, then puts the playhead back,
---as the timing commands do after moving a boundary. Not while
---playing.
---
---*For plugins only.*
---@param ms integer The boundary, in ms.
function Cx:preview(ms) end

---Jumps the playhead to `ms` (at least 0), dropping a range
---that was playing. Nothing is shown of the line the
---playhead lands in; see `set_current` for that.
---
---*For plugins only.*
---@param ms integer Where to go, in ms.
---@param pause? boolean Whether to pause there too. Default false.
---@return boolean done False, and nothing done, with no video ready.
function Cx:seek(ms, pause) end

---The first line showing at `ms`, else the earliest one
---starting after it; nil when there is neither (or no
---document).
---
---*For plugins only.*
---@param ms integer The time, in ms.
---@return integer? i The line's number, from 1.
function Cx:line_at(ms) end

---The lines `ms` falls strictly inside: starting before it and
---ending after it.
---
---*For plugins only.*
---@param ms integer The time, in ms.
---@return integer[] lines Their numbers, from 1, in order; empty when there are none.
function Cx:lines_spanning(ms) end

---The first line, in document order, that starts after `ms`.
---
---*For plugins only.*
---@param ms integer The time, in ms.
---@return integer? i The line's number, from 1; nil when there is none.
function Cx:first_starting_after(ms) end

---Inserts a copy of line `i`, with a new identity, right after
---it: every field and language's text the same. The current
---line and the selection stay as they are.
---
---*For plugins only.*
---
---Errors: When there's no line `i`.
---@param i integer The line's number, from 1.
function Cx:duplicate(i) end

---The karaoke boundary picked on line `i` (`sl`, `sh` in timing
---mode), from 1 between the first two syllables; nil when none
---is picked, or the pick is on another line.
---
---*For plugins only.*
---
---Errors: When there's no line `i`.
---@param i integer The line's number, from 1.
---@return integer? boundary The boundary.
function Cx:picked_boundary(i) end

---Picks karaoke boundary `boundary` of line `i`, as the pick
---keys do: the next ones work from it.
---
---*For plugins only.*
---
---Errors: When there's no line `i`.
---@param i integer The line's number, from 1.
---@param boundary integer The boundary, from 1 between the first two syllables.
function Cx:pick_boundary(i, boundary) end

---Cuts line `i` into `pieces`: the first one is line `i`
---itself with new times and text, the others new lines after
---it, copies of it with their own times and text. They get no
---note, and in a multilingual document no text in the other
---languages. The current line and the selection stay as they
---are, counting lines as before.
---
---*For plugins only.*
---
---Errors: When there's no line `i`, or no pieces.
---@param i integer The line's number, from 1.
---@param pieces moosub.LinePiece[] What it becomes, in order; at least one.
function Cx:split_line(i, pieces) end

---Makes lines `first` to `last` one new line: a copy of line
---`first` with a new identity, ending where line `last` does,
---with `text` and `note`. In a multilingual document the other
---languages' texts are the lines' own, one after the other.
---
---*For plugins only.*
---
---Errors: When there's no line `first` to `last`.
---@param first integer The first line's number, from 1.
---@param last integer The last line's number.
---@param text string The new text.
---@param note string The new note.
---@param rows? boolean Whether the other languages' texts go a row each, their own leading and trailing breaks trimmed and empty ones left out, instead of running together. Default false.
function Cx:merge_lines(first, last, text, note, rows) end

---Lines the edges of the lines that line `i` includes up with
---this video's scene cuts, where they sit a frame or two off
---the included file's own, and keeps the moves in the line's
---snap field, as `:snap` does.
---
---*For plugins only.*
---
---Errors: When there's no line `i`; fails the command when `i` includes nothing (`Not a line that includes another file`) or the cuts can't be found (`Cannot snap: no video backend`).
---@param i integer The line's number, from 1.
---@return integer on_cuts How many edges already sit on a cut.
---@return integer moved How many edges were moved.
---@return integer[] unmatched The times, in the included file, of the edges on a cut there that found none here.
function Cx:snap_includes(i) end

---Pauses the video if it is playing, else resumes it.
---
---*For plugins only.*
---@return boolean done False, and nothing done, with no video ready.
function Cx:toggle_pause() end

---Plays the video from `start` to `stop`, then pauses there,
---or, given `restore`, goes back to `restore` and pauses.
---
---*For plugins only.*
---@param start integer Where to start, in ms.
---@param stop? integer Where to stop, in ms. Nil plays on.
---@param restore? integer Where the playhead goes back to when the range is done, in ms. Nil leaves it at `stop`.
---@return boolean done False, and nothing done, with no video ready.
function Cx:play_range(start, stop, restore) end

---A motion's handle on the editor: what `moosub.motion`'s `run` gets. It only reads, and is valid only while `run` runs. Lines are numbered from 1.
---
---*For plugins only.*
---@class moosub.MotionCx
local MotionCx = {}

---How many lines the document has.
---
---*For plugins only.*
---@return integer n The number of lines.
function MotionCx:count() end

---Line `i`, as it is now.
---
---*For plugins only.*
---@param i integer The line's number, from 1.
---@return moosub.Line? line The line; nil when there's no line `i`.
function MotionCx:line(i) end

---The line the cursor is on.
---
---*For plugins only.*
---@return integer? i Its number, from 1; nil when the document has no lines.
function MotionCx:current() end

---The grid's visible window: the line at its top and how
---many rows it shows.
---
---*For plugins only.*
---@return integer top The first visible line, from 1.
---@return integer height How many rows the grid shows.
function MotionCx:viewport() end

---The lines an operator acts on, worked out as the editor does: the selected lines; or up to the motion's target; or for the key typed twice, the current line and as many after it as the count says. An operator is not run on a document without lines.
---
---*For plugins only.*
---@class moosub.Span
---@field first integer The first line, from 1.
---@field last integer The last line, from 1.
---@field count integer How many lines it covers.
---@field contiguous boolean Whether it is every line from `first` to `last`. False for a selection, which need not be.
---@field doubled boolean Whether the operator's key was typed twice (`dd`), rather than followed by a motion; true with a selection too.
local Span = {}

---Every line of the span, in order, as a list: for a long
---span prefer passing it to `cx:yank_lines` or
---`cx:delete_lines` whole. A selection need not be
---contiguous: `first` and `last` are only its ends.
---
---*For plugins only.*
---@return integer[] lines The lines' numbers, from 1, ascending.
function Span:lines() end

---What `moosub.job` starts.
---
---*For plugins only.*
---@class moosub.JobSpec
---@field name string Shown in the footer, and what `moosub.stop_job` takes.
---@field work fun(job: moosub.Job): any The job's steps; what it returns goes to `apply`.
---@field apply? (fun(cx: moosub.Cx, result: any)) Changes the document once `work` returned, as one undo step.

---What `moosub.spawn` starts.
---
---*For plugins only.*
---@class moosub.SpawnSpec
---@field argv string[] The program, then its arguments; no shell reads them.
---@field stdin? (string|boolean) A text to write to its input, which is closed after it; `true` keeps the input open for `proc:write`. Without it the process reads nothing.
---@field cwd? string The directory it runs in.
---@field label? string What the footer calls it outside a job (the program's name).
---@field on_line? (fun(line: string, stream: string)) Called with each line it prints: the line without its end, and `out` or `err`.
---@field on_exit? (fun(code: integer)) Called with its exit code (`-1` when a signal ended it).

---A running job.
---
---*For plugins only.*
---@class moosub.Job
local Job = {}

---Shows how far the job is in the footer.
---
---*For plugins only.*
---
---Errors: When an argument has the wrong type.
---
---Example:
---```lua
---job:progress(0.5, "uploading")
---```
---@param fraction? number From 0 to 1; nil when not known.
---@param label? string What to call the job from now on.
function Job:progress(fraction, label) end

---Stops the job: its processes are killed, and `work`
---is resumed with the error `stopped` at its next wait.
---Nothing is applied.
---
---*For plugins only.*
---
---Errors: Never.
---
---Example:
---```lua
---job:stop()
---```
function Job:stop() end

---Whether the job still runs.
---
---*For plugins only.*
---
---Errors: Never.
---
---Example:
---```lua
---if job:running() then job:stop() end
---```
---@return boolean running True until `work` ended and `apply` ran.
function Job:running() end

---Waits, inside `work`.
---
---*For plugins only.*
---
---Errors: When called outside `work`, or the job was stopped.
---
---Example:
---```lua
---job:sleep(2)
---```
---@param seconds number How long.
function Job:sleep(seconds) end

---A process `moosub.spawn` started.
---
---*For plugins only.*
---@class moosub.Proc
local Proc = {}

---Writes to its input.
---
---*For plugins only.*
---
---Errors: When its input is closed or was never kept open (`stdin = true`).
---
---Example:
---```lua
---proc:write("hello\n")
---```
---@param text string The text.
function Proc:write(text) end

---Closes its input, so a program reading it sees the end.
---
---*For plugins only.*
---
---Errors: Never.
---
---Example:
---```lua
---proc:close_stdin()
---```
function Proc:close_stdin() end

---Kills it.
---
---*For plugins only.*
---
---Errors: Never.
---
---Example:
---```lua
---proc:kill()
---```
function Proc:kill() end

---Its process number.
---
---*For plugins only.*
---
---Errors: Never.
---
---Example:
---```lua
---local pid = proc:pid()
---```
---@return integer pid The pid.
function Proc:pid() end

---Its exit code, once it ended.
---
---*For plugins only.*
---
---Errors: Never.
---
---Example:
---```lua
---local code = proc:exit_code()
---```
---@return integer? code The code (`-1` when a signal ended it); nil while it runs.
function Proc:exit_code() end

---Waits for it to end, inside a job's `work`.
---
---*For plugins only.*
---
---Errors: When called outside `work`, or the job was stopped.
---
---Example:
---```lua
---local code = proc:wait()
---```
---@return integer code Its exit code.
function Proc:wait() end

---Waits for its next line, inside a job's `work`; lines
---not given to an `on_line` wait here.
---
---*For plugins only.*
---
---Errors: When called outside `work`, or the job was stopped.
---
---Example:
---```lua
---local line = proc:read_line()
---```
---@return string? line The line without its end; nil once it ended and none is left.
---@return string? stream `out` or `err`.
function Proc:read_line() end

