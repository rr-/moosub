moosub runs Lua 5.4 in two places:

- **Document scripts**, in a document's `[scripts]` section, travel with
  the file. They turn lines into the events an export writes
  (postprocess functions) and check lines (`lint`). Since the file may
  come from someone else, they run only once you trust them
  (`:trust_scripts`), in a sandbox with no file, process or network
  access, under a time limit.
- **Plugins**, files in `plugins/` under the configuration directory
  (`~/.config/bubblesub2/plugins` on Linux), are your own code. They add
  ex commands and line checkers, and get the standard library (all of it
  but `debug`).

Both see one global table, `moosub`. The sections below list it
function by function; each says whether it is for document scripts,
plugins or both. Times are integers in milliseconds and line numbers
start at 1, as Lua's lists do.

For editor support, point lua-language-server at the generated stubs
with a `.luarc.json` next to your code: `docs/lua/script/moosub.lua` for
document scripts, `docs/lua/plugin/moosub.lua` for plugins (or make one
with `moosub --lua-api-docs=luacats --scope script > moosub.lua`), so it
offers only what that kind of code gets:

```json
{ "workspace.library": ["path/to/docs/lua/script"] }
```

### Document scripts

A document's `[scripts]` section holds Lua that runs once when you trust
the scripts and again after each change to them, defining global
functions. Edit it with `:edit_scripts`.
A document can also take scripts from the files its header includes;
those load first.

**Postprocess functions.** A line names a function in its `postprocess`
field, with optional arguments in Python's literal syntax:
`postprocess: shadowed` or `postprocess: shadowed(dx=4)`. When the
document is exported (or previewed), the function is called with the
line (a `moosub.ScriptLine`) and its arguments (a `moosub.Args` table), and
the events it returns (`moosub.Event` tables) replace the line. Each event
needs only `text`; any other field it leaves out is the line's. This one
draws a shadow under a sign:

```lua
{{postprocess.lua}}
```

A line calling it, as it appears under `[Events]`:

```
{{postprocess.bsub}}
```

The export then writes two events: the shadow
`{\pos(324,44)\1c&H000000&\blur4}Kitchen` on layer 0 and the line itself
on layer 1. A line without a `\pos` raises the error, so the export keeps
it as written and the editor shows `Script shadowed failed: shadowed
needs a \pos`.

Results are cached by what goes into the call, so a function must give
the same events for the same line and arguments.

**`lint`.** A global function named `lint` checks each line the editor
checks, alongside its own checks and the plugins'. It gets a
`moosub.LintContext` and returns a list of `moosub.Problem` tables, each
marking a span of the line's text by byte position (as `string.find`
returns them) and optionally giving a fix that `:fix` applies:

```lua
{{lint.lua}}
```

### Plugins

A plugin is `<config>/plugins/<name>.lua`, or a directory
`<config>/plugins/<name>/` with an `init.lua`, whose `require` finds the
directory's own modules first. Plugins load when the editor starts, in
name order; a plugin that fails to load is reported and the others still
load. Entries whose names start with `.` or `_` are skipped.

A plugin registers ex commands with `moosub.command` and line checkers
with `moosub.lint`. A command's `run` gets `cx` (a `moosub.Cx`, its handle
on the active document) and the words typed after the command. All its
edits are one undo step; an error undoes them all. This one moves the
selected lines in time:

```lua
{{plugin.lua}}
```

`:nudge 250` moves the selected lines 250 ms later; `:3,7nudge -40`
moves lines 3 to 7 earlier; `:nudge soon` fails with `nudge: not a whole
number of ms: soon` and changes nothing.
