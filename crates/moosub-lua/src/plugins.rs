//! The user's Lua plugins and what they may call.
//!
//! The editor's own commands are Lua too: the repo's `commands/*.lua`,
//! built in (see `build.rs`) and loaded first, as `builtin/<name>`, even
//! when the user's plugins don't load. They're written as plugins are,
//! with `cx`'s primitives (`cx:fit_video()`) for what only Rust can do.
//!
//! A plugin is `<config>/plugins/<name>.lua` or `<name>/init.lua` (a
//! link to one is fine); entries starting with `.` or `_` are skipped. A
//! plugin that fails to load is reported as `<name>: <error>` and the
//! others still load. Plugins are the user's own code, as Python's were,
//! so they get the standard library but `debug` (`io`, `os`), each in its own
//! globals over the shared ones. A package plugin's `require` looks in
//! its own directory first, with modules of its own: two plugins can
//! each have a `util.lua`. What isn't there comes from Lua's `require`.
//!
//! The API is one table, `moosub`, declared in `REGISTRATION` (with
//! the tag helpers scripts get) and, for a command's `cx`, in
//! `COMMAND_CONTEXT`; `docs/lua-api.md` is generated from them. A
//! command runs as one undo step: a Lua error undoes nothing it did so
//! far, and shows as `Error: <message>`, as Python showed an exception;
//! `moosub.fail`'s message shows as it is, as Python's `CommandError`.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

use self::line_set::{LineSet, Picked};
use mlua::{Function, Lua, Table, UserData, UserDataMethods, Value, Variadic};
use moosub_core::cmd::argparse::{ArgType, ArgValue, Argument, Namespace, Nargs, Parser};
use moosub_core::cmd::{
    ArgError, Argv, CommandError, CommandResult, Cx, Edge, Edit, Handler, ParseArgs, Registry,
    Spec, enter_timing_once, marks, nearest_frame, no_video, preview_around, reopen_field_edit,
    set_boundary, step_frames,
};
use moosub_core::document::languages::{
    arrange_keeping_text, join_rows, merged_contents, tail_fields,
};
use moosub_core::document::subtitle::SubtitleLine;
use moosub_core::document::{AssStyle, Document, Selection, SubsNamespace};
use moosub_core::editor::{Editor, Overlay};
use moosub_core::include_snap::snap;
use moosub_core::includes::{IncludeCache, format_snap};
use moosub_core::karaoke::{
    join_syllable, move_boundary, parse_syllables, split_on_karaoke_tags, split_syllable,
};
use moosub_core::key_observer::{KeyPress, UsedBinding};
use moosub_core::marks::MarkPos;
use moosub_core::media::managers;
use moosub_core::problems::{Environment, checking_language};
use moosub_core::quote::quoted;
use moosub_core::registers::{RegisterName, WriteKind};
use moosub_core::settings::{
    Entry, Settings, Value as SettingValue, entry, is_bool_setting, iter_setting_names,
    needs_restart,
};
use moosub_core::state::VimMode;
use moosub_core::theme::theme_names;
use moosub_core::timeparse::{TimeArg, format_time, parse_time_arg};

use crate::api::{self, Class, Field, Group, InstallCx, Scope, lua_api, lua_fields};
use crate::engine;
use crate::jobs;
use crate::line::{self, LineView, style_table};
use crate::runner::{LintContext, LintInput, LintProblem, problems};

mod kinds;
mod line_set;

include!(concat!(env!("OUT_DIR"), "/bundled.rs"));

/// Iterates `cx:lines()` without copying them: `(next, cx, 0)`.
const NEXT_LINE: &str =
    "return function(cx, i) i = i + 1 local l = cx:line(i) if l then return i, l end end";

/// Makes a package plugin's `require(name)`: `<dir>/<name>.lua` (dots
/// as slashes) run in the plugin's globals, kept in a `loaded` of its
/// own; Lua's `require` for anything else.
const REQUIRE: &str = r#"
local require, loadfile, open, assert = require, loadfile, io.open, assert
return function(dir, env)
  local loaded = {}
  return function(name)
    local found = loaded[name]
    if found ~= nil then return found end
    local path = dir .. "/" .. name:gsub("%.", "/") .. ".lua"
    local file = open(path)
    if not file then return require(name) end
    file:close()
    local module = assert(loadfile(path, "t", env))(name, path)
    if module == nil then module = true end
    loaded[name] = module
    return module
  end
end
"#;

/// What plugins add to `moosub`: commands, line checkers, failing.
pub(crate) const REGISTRATION: Group = Group {
    title: "Plugin registration",
    module: "moosub",
    doc: "A plugin's file runs once, when the editor starts; what it \
          registers then stays for the session. These live in `moosub` \
          next to the tag helpers.",
    aliases: &[],
    functions: lua_api! {
        /// Registers an ex command.
        ///
        /// `:name args...` then calls `spec.run(cx, args)`. Whatever `run`
        /// changes in the document is one undo step. When `run` raises an
        /// error, everything it changed so far is undone and the error
        /// shows as `Error: <message>`; `moosub.fail` shows its message as
        /// it is. A name another command (or plugin) already has makes the
        /// plugin fail to load, and the editor lists it as
        /// `<plugin>: command <name>: ...`.
        fn "moosub.command"(
            /// The command's name, aliases, description and `run`.
            spec: "moosub.CommandSpec",
        )
        errors "When `spec.name` or `spec.run` is missing or of the wrong type, or `spec.args` doesn't declare arguments."
        example r#"moosub.command{
  name = "upper",
  description = "upper-case the selected lines",
  range = true,
  run = function(cx, args)
    for _, i in ipairs(cx:selection()) do
      cx:edit(i, {text = cx:line(i).text:upper()})
    end
  end,
}"#
        scope Plugin since 1
        = |lua, _| {
            let command = lua.create_function(|lua, spec: Table| gather(lua, &spec, Kind::Edit))?;
            Ok(Value::Function(command))
        };

        /// Registers a motion: a command that says where the cursor goes,
        /// for a key to move by, or for an operator to act up to
        /// (`dj`).
        ///
        /// `spec.target(cx, args)` gets a read-only `moosub.MotionCx` and
        /// returns the line to go to, from 1, or nil to stay. A line past
        /// the document's ends is clamped. It cannot change the document.
        /// An error shows as the editor's own commands' do and the cursor
        /// stays. Names are as `moosub.command`'s.
        fn "moosub.motion"(
            /// The motion's name, aliases, description and `run`.
            spec: "moosub.MotionSpec",
        )
        errors "When `spec.name` or `spec.target` is missing or of the wrong type, or `spec.args` doesn't declare arguments."
        example r#"moosub.motion{
  name = "jump_ten",
  target = function(cx, args)
    local n = (args.count or 1) * 10
    return math.min((cx:current() or 1) + n, cx:count())
  end,
}"#
        scope Plugin since 7
        = |lua, _| {
            let motion = lua.create_function(|lua, spec: Table| gather(lua, &spec, Kind::Motion))?;
            Ok(Value::Function(motion))
        };

        /// Registers an operator: a command that acts on the lines a
        /// motion covers (`dj`), the lines selected, or with the key
        /// typed twice (`dd`), the current line and as many after it as
        /// the count says.
        ///
        /// `spec.run(cx, span, args)` gets the ordinary `cx` and the
        /// `moosub.Span` it acts on, and is one undo step, as a command is.
        /// Names are as `moosub.command`'s.
        fn "moosub.operator"(
            /// The operator's name, aliases, description and `run`.
            spec: "moosub.OperatorSpec",
        )
        errors "When `spec.name` or `spec.run` is missing or of the wrong type, or `spec.args` doesn't declare arguments."
        example r#"moosub.operator{
  name = "shout",
  run = function(cx, span, args)
    for _, i in ipairs(span:lines()) do
      cx:edit(i, {text = cx:line(i).text:upper()})
    end
  end,
}"#
        scope Plugin since 7
        = |lua, _| {
            let operator =
                lua.create_function(|lua, spec: Table| gather(lua, &spec, Kind::Operator))?;
            Ok(Value::Function(operator))
        };

        /// Stops the running command and shows `message` as it is.
        ///
        /// Use it for an error the user should read, such as a bad
        /// argument: other errors show as `Error: <message>`, with Lua's
        /// position in front. Like any error in a command, it undoes what
        /// the command changed so far. It never returns.
        fn "moosub.fail"(
            /// What to show.
            message: "string",
        )
        errors "Always: that is how it stops the command."
        example r#"local ms = math.tointeger(tonumber(args[1]))
    if not ms then moosub.fail("nudge: give a whole number of ms") end"#
        scope Plugin since 1
        = |lua, _| {
            let fail = lua.create_function(|_, message: String| {
                Err::<(), _>(mlua::Error::external(Fail(message)))
            })?;
            Ok(Value::Function(fail))
        };

        /// Stops the running command over a bad argument, as the editor's
        /// own commands do: `message` shows as `<command>: <message>`.
        ///
        /// Like `moosub.fail` otherwise: it undoes what the command
        /// changed so far, and never returns.
        fn "moosub.usage"(
            /// What's wrong with the arguments.
            message: "string",
        )
        errors "Always: that is how it stops the command."
        example r#"if not args[1] then moosub.usage("needs a name") end"#
        scope Plugin since 6
        = |lua, _| {
            let usage = lua.create_function(|_, message: String| {
                Err::<(), _>(mlua::Error::external(Usage(message)))
            })?;
            Ok(Value::Function(usage))
        };

        /// Reads a time argument as the timing commands take it: `1:02.5`,
        /// `300ms`, `2.5s`, `12f` (frames), any of them signed (`+300ms`)
        /// to be relative.
        fn "moosub.time"(
            /// The word.
            word: "string",
        ) -> (
            /// The time; nil when `word` isn't one.
            time: "moosub.Time?",
            /// Why not, when it isn't (`invalid time "x"`).
            error: "string?",
        )
        example r"local time, err = moosub.time(args[1])
    if not time then moosub.usage(err) end"
        scope Plugin since 6
        = |lua, _| {
            let time = lua.create_function(|lua, word: String| {
                Ok(match parse_time_arg(&word) {
                    Ok(time) => (Some(time_table(lua, time)?), None),
                    Err(error) => (None, Some(error.to_string())),
                })
            })?;
            Ok(Value::Function(time))
        };

        /// The names of all the settings, sorted.
        fn "moosub.setting_names"() -> (
            /// The names.
            names: "string[]",
        )
        scope Plugin since 7
        = |lua, _| {
            let names = lua.create_function(|lua, ()| {
                let mut names: Vec<&str> = iter_setting_names().collect();
                names.sort_unstable();
                lua.create_sequence_from(names)
            })?;
            Ok(Value::Function(names))
        };

        /// Writes `ms` as the editor shows times: `0:01:02.500`.
        fn "moosub.format_time"(
            /// The time in ms.
            ms: "integer",
        ) -> (
            /// The text.
            text: "string",
        )
        scope Plugin since 6
        = |lua, _| {
            let format = lua.create_function(|_, ms: i64| Ok(format_time(ms)))?;
            Ok(Value::Function(format))
        };

        /// Cuts `text` at its karaoke tags (`\k`, `\K`, `\kf`, `\ko`): each
        /// tag times the text that follows it, and the other override tags
        /// in its block go with that text. What comes before the first tag
        /// is dropped when it has neither tags nor text. Nil without
        /// karaoke tags.
        fn "moosub.split_karaoke"(
            /// The line's text.
            text: "string",
        ) -> (
            /// How long each syllable lasts, in ms.
            durations: "integer[]?",
            /// What each one holds: its text, behind a block of the other
            /// tags it had.
            texts: "string[]?",
        )
        scope Plugin since 7
        = |lua, _| {
            let split = lua.create_function(|lua, text: mlua::String| {
                let text = text.to_str()?;
                let Some(pieces) = split_on_karaoke_tags(&text) else {
                    return Ok((Value::Nil, Value::Nil));
                };
                let durations = lua.create_sequence_from(pieces.iter().map(|(ms, _)| *ms))?;
                let texts = lua.create_sequence_from(pieces.into_iter().map(|(_, text)| text))?;
                Ok((Value::Table(durations), Value::Table(texts)))
            })?;
            Ok(Value::Function(split))
        };

        /// Where each syllable of `text` ends, in ms after the line's
        /// start: its karaoke tags (`\k`, `\K`, `\kf`, `\ko`) time the
        /// text that follows them, one syllable each. Empty without tags.
        /// Syllable `n` lasts from `ends[n - 1]` (0 for the first) to
        /// `ends[n]`; boundary `n` is between syllables `n` and `n + 1`, at
        /// `ends[n]`.
        fn "moosub.karaoke_ends"(
            /// The line's text.
            text: "string",
        ) -> (
            /// The syllables' ends.
            ends: "integer[]",
        )
        scope Plugin since 7
        = |lua, _| {
            let ends = lua.create_function(|lua, text: mlua::String| {
                let syllables = parse_syllables(&text.to_str()?);
                let ends = lua.create_sequence_from(syllables.iter().map(|s| s.end_ms))?;
                Ok(ends)
            })?;
            Ok(Value::Function(ends))
        };

        /// `text` with karaoke boundary `boundary` moved to `offset_ms` after
        /// the line's start, to the nearest centisecond.
        ///
        /// Only the two syllables on either side of it change, and the
        /// boundary stays between them: a syllable can shrink to nothing,
        /// never turn inside out. The last syllable then ends where the
        /// line does (`duration_ms`), taking up or giving back whatever the
        /// tags were off by. A boundary that doesn't exist leaves `text`
        /// as it is.
        fn "moosub.karaoke_move_boundary"(
            /// The line's text.
            text: "string",
            /// The boundary, from 1.
            boundary: "integer",
            /// Where it goes, in ms after the line's start.
            offset_ms: "integer",
            /// How long the line lasts, in ms.
            duration_ms: "integer",
        ) -> (
            /// The new text.
            text: "string",
        )
        scope Plugin since 7
        = |lua, _| {
            let moved = lua.create_function(
                |_, (text, boundary, offset, duration): (mlua::String, i64, i64, i64)| {
                    let boundary = usize::try_from(boundary - 1).unwrap_or(usize::MAX);
                    Ok(move_boundary(&text.to_str()?, boundary, offset, duration))
                },
            )?;
            Ok(Value::Function(moved))
        };

        /// `text` with the karaoke syllable that `offset_ms` after the
        /// line's start falls in cut in two there; the new tag goes in a
        /// block of its own. A syllable of one character (or none) keeps it
        /// and the right half is a held note with no text.
        fn "moosub.karaoke_split_syllable"(
            /// The line's text.
            text: "string",
            /// Where to cut, in ms after the line's start.
            offset_ms: "integer",
        ) -> (
            /// The new text; nil when no syllable runs there, or a half
            /// would last nothing.
            text: "string?",
            /// The boundary the cut made, from 1.
            boundary: "integer?",
        )
        scope Plugin since 7
        = |lua, _| {
            let split = lua.create_function(|_, (text, offset): (mlua::String, i64)| {
                Ok(match split_syllable(&text.to_str()?, offset) {
                    Some((text, boundary)) => (Some(text), Some(boundary + 1)),
                    None => (None, None),
                })
            })?;
            Ok(Value::Function(split))
        };

        /// `text` with karaoke syllable `syllable` and the one after it made
        /// one: their durations add up in the first's tag and the second's
        /// tag goes. Nil without both.
        fn "moosub.karaoke_join_syllable"(
            /// The line's text.
            text: "string",
            /// The first of the two syllables, from 1.
            syllable: "integer",
        ) -> (
            /// The new text.
            text: "string?",
        )
        scope Plugin since 7
        = |lua, _| {
            let join = lua.create_function(|_, (text, syllable): (mlua::String, i64)| {
                let syllable = usize::try_from(syllable - 1).unwrap_or(usize::MAX);
                Ok(join_syllable(&text.to_str()?, syllable))
            })?;
            Ok(Value::Function(join))
        };

        /// Adds a line checker, which runs on every line of every document
        /// the editor checks.
        ///
        /// The checker gets the same context and returns the same problems
        /// as a document's own `lint` (see `moosub.Checker`). A checker that
        /// raises an error, or returns something that isn't a list of
        /// problems, finds nothing; the editor says why once per message.
        fn "moosub.lint"(
            /// The checker.
            checker: "moosub.Checker",
        )
        errors "When `checker` isn't a function."
        example r#"moosub.lint(function(context)
  local text = context.line.text
  local first, last = text:find("%.%.%.")
  if not first then return {} end
  return {{first = first, last = last, message = "use an ellipsis", fix = "…"}}
end)"#
        scope Plugin since 1
        = |lua, _| {
            let lint = lua.create_function(|lua, checker: Function| {
                lua.app_data_mut::<Gathered>()
                    .expect("installed")
                    .checkers
                    .push(checker);
                Ok(())
            })?;
            Ok(Value::Function(lint))
        };

        /// Adds a text checker, which runs on the text of every line the
        /// editor checks, and on the text being typed in the editing field.
        ///
        /// The checker gets the text as the document holds it (a hard line
        /// break is `\N`) and the language it is checked as, and returns
        /// problems as `moosub.lint` does. Unlike a line checker it sees no
        /// context, so the editor can ask it about text that isn't in the
        /// document yet, and applies the `fix` of its problems with `:fix`.
        /// One that raises an error, or returns something that isn't a list
        /// of problems, finds nothing; the editor says why once per message.
        fn "moosub.lint_text"(
            /// The checker.
            checker: "moosub.TextChecker",
        )
        errors "When `checker` isn't a function."
        example r#"moosub.lint_text(function(text, language)
  local first, last = text:find("%.%.%.")
  if not first then return {} end
  return {{first = first, last = last, message = "use an ellipsis", fix = "…"}}
end)"#
        scope Plugin since 2
        = |lua, _| {
            let lint = lua.create_function(|lua, checker: Function| {
                lua.app_data_mut::<Gathered>()
                    .expect("installed")
                    .text_checkers
                    .push(checker);
                Ok(())
            })?;
            Ok(Value::Function(lint))
        };

        /// Calls `handler` whenever the editor has an event of kind
        /// `event`. The one kind so far is `"key"`: a key chord finished
        /// (a binding with its count and register, an operator with its
        /// motion, a key bound to nothing, or a character typed), and the
        /// handler gets a `moosub.KeyPress`. Typed text is only counted.
        /// A handler that raises an error is told about once per message,
        /// and called again on the next event.
        fn "moosub.on"(
            /// The kind of event: `"key"`.
            event: "string",
            /// What to call.
            handler: "moosub.KeyHandler",
        )
        errors "When `event` isn't a kind the editor has, or `handler` isn't a \
                function."
        example r#"local count = 0
moosub.on("key", function(press)
  count = count + #press.bindings
end)"#
        scope Plugin since 8
        = |lua, _| {
            let on = lua.create_function(|lua, (event, handler): (String, Function)| {
                if event != "key" {
                    return Err(mlua::Error::runtime(format!("no event {event:?}")));
                }
                lua.app_data_mut::<Gathered>()
                    .expect("installed")
                    .key_handlers
                    .push(handler);
                Ok(())
            })?;
            Ok(Value::Function(on))
        };
    },
    fields: lua_fields![scope Plugin since 1;
        /// The editor's configuration directory, where `plugins/` is: the
        /// place for a plugin's own settings files.
        config_dir: "string" = |lua, cx| {
            let dir = cx.config_dir.unwrap_or_default();
            Ok(Value::String(lua.create_string(dir)?))
        },
    ],
    classes: &[
        Class {
            name: "moosub.Time",
            scope: Scope::Plugin,
            since: 6,
            doc: "A time argument, as `moosub.time` reads it; \
                  `cx:resolve_time` turns it into ms.",
            fields: lua_fields![scope Plugin since 6;
                /// The time in ms; 0 for one in frames.
                ms: "integer",
                /// Whether it was signed: a move from a time, not a time.
                relative: "boolean",
                /// The frames, for one in frames (`12f`, `-1f`).
                frames: "integer?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.KeyPress",
            scope: Scope::Plugin,
            since: 8,
            doc: "A finished key chord, as a `moosub.on(\"key\", ...)` handler \
                  gets it.",
            fields: lua_fields![scope Plugin since 8;
                /// The editor's mode when the chord started, as
                /// `bindings.txt` names it: `timing`, `text_normal`, ...
                mode: "string",
                /// The chord's keys, joined (`3dd`, `"ayy`, `<c-d>`); a
                /// character typed as text is left out.
                keys: "string",
                /// The bindings it ran, in order (an operator, then its
                /// motion); empty for typing or a key bound to nothing.
                bindings: "moosub.KeyBinding[]",
                /// How many characters it typed into a field, the command
                /// line or a list's filter.
                typed: "integer",
                /// The active document's file, if it has one.
                document: "string?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.KeyBinding",
            scope: Scope::Plugin,
            since: 8,
            doc: "A key binding, as `cx:bindings` lists it and a \
                  `moosub.KeyPress` names the ones it ran.",
            fields: lua_fields![scope Plugin since 8;
                /// The mode it is bound in, as `bindings.txt` names it
                /// (`any` for every mode).
                mode: "string",
                /// Its keys, joined (`gK`, `<c-d>`).
                keys: "string",
                /// Its command line; a sequence's steps are joined by
                /// ` ; `.
                command: "string",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Spot",
            scope: Scope::Plugin,
            since: 8,
            doc: "A place in the document, as `cx:spots` lists them.",
            fields: lua_fields![scope Plugin since 8;
                /// The mark's name; nil for a jump or a change.
                name: "string?",
                /// The line's number, from 1.
                line: "integer",
                /// The column, from 0, in characters of the text.
                column: "integer",
                /// The line's text.
                text: "string",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Playback",
            scope: Scope::Plugin,
            since: 6,
            doc: "The player's state, as `cx:playback` gives it.",
            fields: lua_fields![scope Plugin since 6;
                /// The speed, a factor: 1.0 is normal.
                speed: "number",
                /// The volume, 0 to 100.
                volume: "integer",
                /// Whether the audio is muted.
                muted: "boolean",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.SettingInfo",
            scope: Scope::Plugin,
            since: 7,
            doc: "What `cx:describe_setting` tells of a setting.",
            fields: lua_fields![scope Plugin since 7;
                /// The setting as `:set name?` shows it: `name=value`.
                text: "string",
                /// Whether it is an on/off setting.
                boolean: "boolean",
                /// Whether it is only read at startup.
                restart: "boolean",
                /// Whether its value differs from its default.
                changed: "boolean",
                /// What the setting's doc comment says; empty when it has none.
                doc: "string",
                /// Whether it is the program's own memory (window size, waveform zoom, `ui.` settings) rather than a choice.
                state: "boolean",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.PlaybackEdit",
            scope: Scope::Plugin,
            since: 6,
            doc: "What `cx:set_playback` changes: any of the player's state.",
            fields: lua_fields![scope Plugin since 6;
                /// The speed, a factor: 1.0 is normal.
                speed: "number?",
                /// The volume, 0 to 100.
                volume: "integer?",
                /// Whether the audio is muted.
                muted: "boolean?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.LinePiece",
            scope: Scope::Plugin,
            since: 7,
            doc: "One of the lines `cx:split_line` cuts a line into.",
            fields: lua_fields![scope Plugin since 7;
                /// Where it starts, in ms.
                start_time: "integer",
                /// Where it ends, in ms.
                end_time: "integer",
                /// Its text.
                text: "string",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.CommandSpec",
            scope: Scope::Plugin,
            since: 1,
            doc: "What `moosub.command` registers.",
            fields: lua_fields![scope Plugin since 1;
                /// The command's name, typed after `:`.
                name: "string",
                /// Runs the command; `args` holds the words typed after the
                /// name.
                run: "fun(cx: moosub.Cx, args: moosub.CommandArgs)",
                /// Other names the command answers to.
                aliases: "string[]?",
                /// One line for the command list and completion.
                description: "string?",
                /// Whether it takes a range (`:3,7name`): the lines in it are
                /// selected while it runs, so `cx:selection()` is the range.
                /// Without it a range is an error. Default false.
                range: "boolean?";
                scope Plugin since 6;
                /// The words the command line offers after the name, besides
                /// the options and choices `args` declares.
                complete: "string[]?",
                /// The arguments the command takes, declared as Python's
                /// argparse does (without abbreviations or `-h`): the words
                /// typed are read by them, a bad one refused with argparse's
                /// message and the usage line (`sort_subs: argument field:
                /// invalid choice: 'x' (choose from actor, end) (usage:
                /// sort_subs [--reverse] {actor,end})`), and `run`'s `args`
                /// holds each one's value by its `dest`. Without it, `run`
                /// gets the words as they are.
                args: "(string|moosub.Arg|moosub.ArgGroup)[]?",
                /// With `args`: every word is a positional, even one starting
                /// with `-` (`:shift -1.2s`), as after argparse's `--`.
                /// Default false.
                positional_only: "boolean?";
                scope Plugin since 7;
                /// Whether the command is left out of the command list and
                /// completion; it can still be run by name or key. Default
                /// false.
                hidden: "boolean?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Arg",
            scope: Scope::Plugin,
            since: 6,
            doc: "One argument in `moosub.CommandSpec.args`: its names first, \
                  (`args[1]` onwards: one for a positional, the spellings of an \
                  option), then argparse's `add_argument` keywords. A name starting \
                  with `-` makes an option (`--name value` or \
                  `--name=value`), else a positional. A bare string stands \
                  for `{name}`, but an option given so is a flag \
                  (`action = \"store_true\"`). Its value in `args` is under \
                  its `dest`: the first long name without its dashes, `-` \
                  read as `_`; nil when not given and without a default.",
            fields: lua_fields![scope Plugin since 6;
                /// `\"store_true\"` for a flag: true when given, else false.
                action: "\"store_true\"?",
                /// What its words are read as: `\"string\"` (the default),
                /// `\"int\"`, `\"float\"`, `\"time\"` (a `moosub.Time`,
                /// as `moosub.time` reads it), or a function of the word
                /// giving its value (a string, number or boolean), or nil
                /// and the message to refuse it with (`unknown color 'x'`),
                /// as argparse's `type=` function does.
                type: "string|fun(word: string): (string|number|boolean|nil)",
                /// A positional's word count: `\"?\"` (one if there is one),
                /// `\"*\"` (any), `\"+\"` (at least one) or `\"...\"` (every
                /// word left, options too). Those but `\"?\"` give a list.
                nargs: "string?",
                /// The only values it takes, of its type.
                choices: "(string|integer|number)[]?",
                /// Its value when not given.
                default: "any",
                /// Whether an option must be given. Default false.
                required: "boolean?",
                /// What stands for its value in the usage line.
                metavar: "string?",
                /// The key of its value in `args`.
                dest: "string?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.ArgGroup",
            scope: Scope::Plugin,
            since: 6,
            doc: "Options of which at most one may be given (argparse's \
                  mutually exclusive group), in `moosub.CommandSpec.args`.",
            fields: lua_fields![scope Plugin since 6;
                /// The options, each as in a command's `args`.
                one_of: "(string|moosub.Arg)[]",
                /// Whether one must be given. Default false.
                required: "boolean?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.MotionSpec",
            scope: Scope::Plugin,
            since: 7,
            doc: "What `moosub.motion` registers.",
            fields: lua_fields![scope Plugin since 7;
                /// The motion's name, typed after `:` or bound to a key.
                name: "string",
                /// Returns the line to go to, from 1; nil to stay. `args`
                /// is as a command's, with `args.count` the count typed.
                target: "fun(cx: moosub.MotionCx, args: moosub.CommandArgs): integer?",
                /// Other names the motion answers to.
                aliases: "string[]?",
                /// One line for the command list and completion.
                description: "string?",
                /// Whether it is left out of the command list and
                /// completion. Default false.
                hidden: "boolean?",
                /// The words completion offers after the name.
                complete: "string[]?",
                /// The arguments it takes, declared as a command's `args` are.
                args: "(string|moosub.Arg|moosub.ArgGroup)[]?",
                /// With `args`: every word is a positional, even one
                /// starting with `-` (`:relative -1`). Default false.
                positional_only: "boolean?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.OperatorSpec",
            scope: Scope::Plugin,
            since: 7,
            doc: "What `moosub.operator` registers.",
            fields: lua_fields![scope Plugin since 7;
                /// The operator's name, typed after `:` or bound to a key.
                name: "string",
                /// Acts on `span`; `args` is as a command's.
                run: "fun(cx: moosub.Cx, span: moosub.Span, args: moosub.CommandArgs)",
                /// Other names the operator answers to.
                aliases: "string[]?",
                /// One line for the command list and completion.
                description: "string?",
                /// Whether it is left out of the command list and
                /// completion. Default false.
                hidden: "boolean?",
                /// The words completion offers after the name.
                complete: "string[]?",
                /// The arguments it takes, declared as a command's `args` are.
                args: "(string|moosub.Arg|moosub.ArgGroup)[]?",
                /// With `args`: every word is a positional, even one
                /// starting with `-`. Default false.
                positional_only: "boolean?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.CommandArgs",
            scope: Scope::Plugin,
            since: 1,
            doc: "What a command's `run` gets after `cx`: the words typed \
                  after its name, `args[1]` onwards, split as a shell would \
                  (quotes keep spaces). `:upper a 'b c'` gives \
                  `{\"a\", \"b c\"}`.",
            fields: &[
                Field::index("[integer]", "string", "A word, from 1.", Scope::Plugin),
                Field {
                    name: "count",
                    ty: "integer?",
                    doc: "The count the command was run with, as a key binding \
                          passes one; nil when there is none (a command typed \
                          after `:` has none).",
                    scope: Scope::Plugin,
                    since: 1,
                    install: None,
                },
                Field {
                    name: "register",
                    ty: "string?",
                    doc: "The register typed before the command (`\"a` gives \
                          `\"a\"`), for it to pass on to `cx:yank_lines` and \
                          `cx:delete_lines`; nil when none was typed.",
                    scope: Scope::Plugin,
                    since: 7,
                    install: None,
                },
            ],
            methods: &[],
        },
    ],
};

/// What `cx`, a command's handle on the editor, offers.
pub(crate) const COMMAND_CONTEXT: Group = Group {
    title: "Command context",
    module: "moosub",
    doc: "A command's `run` gets `cx`, its handle on the editor and the \
          active document. It is valid only while `run` runs: keep the \
          values its methods return, not `cx` itself. Lines are numbered \
          from 1, as Lua's lists are; the editor shows them the same way. \
          The methods that read or change the document raise `No \
          document open` when there is none; `run` and `flash` work \
          without one, and `lines` raises on its first step.",
    aliases: &[],
    functions: &[],
    fields: &[],
    classes: &[
        Class {
            name: "moosub.Cx",
            scope: Scope::Plugin,
            since: 1,
            doc: "A command's handle on the editor (see above).",
            fields: &[],
            methods: lua_api! {
                /// How many lines the document has.
                fn "count"() -> (
                    /// The number of lines.
                    n: "integer",
                )
                scope Plugin since 1;

                /// Line `i`, as it is now.
                ///
                /// The view keeps the line as it was read: after `cx:edit(i, ...)`
                /// read it again for the new values.
                fn "line"(
                    /// The line's number, from 1.
                    i: "integer",
                ) -> (
                    /// The line; nil when there's no line `i`.
                    line: "moosub.Line?",
                )
                scope Plugin since 1;

                /// Every line, for a generic `for`, without copying them.
                fn "lines"() -> (
                    /// The iterator function.
                    next: "fun(cx: moosub.Cx, i: integer): integer?, moosub.Line?",
                    /// Its state, `cx`.
                    cx: "moosub.Cx",
                    /// Its start, 0.
                    start: "integer",
                )
                example r#"for i, line in cx:lines() do
  if line.text == "" then cx:flash(("line %d is empty"):format(i)) end
end"#
                scope Plugin since 1;

                /// The lines whose fields have all the values given, compared
                /// without reading every line into Lua: a whole-document search
                /// that costs only the lines it finds.
                fn "find"(
                    /// The values to look for, as `cx:edit` takes them.
                    fields: "moosub.LineFields",
                ) -> (
                    /// Their numbers, from 1, in order; empty when none match.
                    lines: "integer[]",
                )
                errors "When a field is as `cx:edit` refuses."
                example r#"for _, i in ipairs(cx:find({actor = "Bob"})) do
  cx:edit(i, {actor = "Carol"})
end"#
                scope Plugin since 6;

                /// The line the cursor is on.
                fn "current"() -> (
                    /// Its number, from 1; nil when the document has no lines.
                    i: "integer?",
                )
                scope Plugin since 1;

                /// The lines the command works on: the selection, the range of
                /// `:A,Bname`, or the current line when nothing is selected.
                fn "selection"() -> (
                    /// Their numbers, from 1, in order; empty when there are none.
                    lines: "integer[]",
                )
                scope Plugin since 1;

                /// The span of lines the command works on: from the selection's
                /// first line to its last, the range of `:A,Bname`, or the
                /// current line when nothing is selected.
                fn "range"() -> (
                    /// Its first line, from 1; nil when there are no lines.
                    first: "integer?",
                    /// Its last line.
                    last: "integer?",
                )
                scope Plugin since 6;

                /// The time `time` names, from `from_ms` when it's relative:
                /// frames count on the video's frame times.
                fn "resolve_time"(
                    /// The time.
                    time: "moosub.Time",
                    /// What a relative time moves from, in ms.
                    from_ms: "integer",
                ) -> (
                    /// The time in ms (a relative one in ms stops at 0); nil
                    /// when it's in frames and no video is open.
                    ms: "integer?",
                    /// Why not (`times in frames need a video`).
                    error: "string?",
                )
                scope Plugin since 6;

                /// Moves line `i`'s start or end to `ms`, as the timing
                /// commands do: with the `timing_autoglue` setting, the
                /// neighbour ending (or starting) on the same frame goes along.
                fn "set_boundary"(
                    /// The line's number, from 1.
                    i: "integer",
                    /// `"start"` or `"end"`.
                    edge: "string",
                    /// The new time in ms.
                    ms: "integer",
                )
                errors "When there's no line `i`, or `edge` is neither."
                scope Plugin since 6;

                /// The visual selection's first and last line; nil when there's
                /// none. Unlike `range`, never the current line alone.
                fn "visual"() -> (
                    /// Its first line, from 1.
                    first: "integer?",
                    /// Its last line.
                    last: "integer?",
                )
                scope Plugin since 6;

                /// Makes lines `first` to `last` the visual selection, or
                /// clears it when called with no lines. The lines aren't
                /// checked against the document: a selection can outlast the
                /// lines it covered.
                fn "set_visual"(
                    /// Where it starts, from 1.
                    first: "integer?",
                    /// Where it ends.
                    last: "integer?",
                )
                scope Plugin since 7;

                /// Makes the other end of the visual selection the active one,
                /// and the current line: where the cursor goes on `o`. Does
                /// nothing without a selection.
                fn "swap_visual_ends"()
                scope Plugin since 7;

                /// Toggles the current line in the selection: selected when it
                /// was not, left out when it was, the selection gone when it
                /// ends up empty.
                fn "toggle_current_selected"()
                scope Plugin since 7;

                /// Moves `lines` one slot up (`direction` -1) or down (1) each,
                /// past whatever line is there, keeping their order; the current
                /// line and the selection go with them.
                fn "move_lines"(
                    /// The lines' numbers, from 1.
                    lines: "integer[]",
                    /// -1 or 1.
                    direction: "integer",
                ) -> (
                    /// False when a line was already at the edge: nothing moved.
                    moved: "boolean",
                )
                example r"local lines = cx:selection()
    if cx:move_lines(lines, -1) then
      for k, i in ipairs(lines) do lines[k] = i - 1 end
    end"
                scope Plugin since 6;

                /// Reorders the lines from `first` on: the line now `order[1]`
                /// goes first, and so on. Each line keeps its fields, and the
                /// current line and the selection stay where they are.
                fn "permute"(
                    /// Where the reordered lines start, from 1.
                    first: "integer",
                    /// Line numbers from `first` to `first + #order - 1`, each
                    /// once.
                    order: "integer[]",
                )
                errors "When `order` isn't such a reordering."
                example r"-- reverses lines 3 to 5
            cx:permute(3, {5, 4, 3})"
                scope Plugin since 6;

                /// Changes some of line `i`'s fields.
                fn "edit"(
                    /// The line's number, from 1.
                    i: "integer",
                    /// The fields to set; the others stay as they are.
                    fields: "moosub.LineFields",
                )
                errors "When there's no line `i`, when a field isn't one lines \
                        have, or when a value has the wrong type (`start_time \
                        wants an integer`)."
                example r#"local line = cx:line(i)
            cx:edit(i, {end_time = line.end_time + 500, note = "extended"})"#
                scope Plugin since 1;

                /// Inserts a blank line before line `i`, as the editor's own
                /// insert does: it takes the gap's times (up to five seconds
                /// after the line before, ending by the line after), becomes
                /// the current line, and the selection is cleared.
                ///
                /// `i` may be one past the last line, to append; a document
                /// with no lines takes `i` 1.
                fn "new_line"(
                    /// The line to insert before, from 1.
                    i: "integer",
                )
                errors "When `i` is past the end by more than one."
                scope Plugin since 7;

                /// Inserts a new line before line `i`.
                ///
                /// The new line is an empty dialogue line with the fields given.
                /// In a multilingual document it takes `texts` and `neutral`
                /// like the others, and its `text` is the language being
                /// edited. `i` may be one past the last line, to append.
                fn "insert"(
                    /// Where the new line goes, from 1 to `cx:count() + 1`.
                    i: "integer",
                    /// Its fields; nil for an empty line.
                    fields: "moosub.LineFields?",
                )
                errors "When `i` is out of range, or a field is as `cx:edit` refuses."
                example r#"local line = cx:line(i)
cx:insert(i + 1, {
  text = "(continued)",
  start_time = line.end_time,
  end_time = line.end_time + 1000,
  style = line.style,
})"#
                scope Plugin since 1;

                /// Removes `n` lines starting at line `i`.
                ///
                /// Fewer go when the document ends first; an `n` under 1 removes
                /// one.
                fn "remove"(
                    /// The first line to remove, from 1.
                    i: "integer",
                    /// How many; default 1.
                    n: "integer?",
                )
                errors "When there's no line `i`."
                scope Plugin since 1;

                /// Puts lines in a register, as yanking them does: whole
                /// subtitles, pasted back as lines. They need not be next to
                /// each other. The lines are shared with the document, not
                /// copied, so a long span costs the same as a short one.
                fn "yank_lines"(
                    /// The lines' numbers, from 1, kept in this order; or a
                    /// `moosub.Span`, which is faster for a long one.
                    lines: "integer[]|moosub.Span",
                    /// The register's name: `"a"` to `"z"`, `"A"` to `"Z"` to
                    /// add to one, `"0"` to `"9"`, `"-"`, `"_"` or `"\""` (the
                    /// default). Like a yank, it sets `"0"` unless it is named.
                    reg: "string?",
                )
                errors "When one is not a line, or `reg` names no register."
                scope Plugin since 7;

                /// What a register holds, for a command that shows or uses it.
                fn "register"(
                    /// The register's name, as for `reg` of `cx:yank_lines`.
                    reg: "string",
                ) -> (
                    /// Its text (whole subtitles a row each); nil when empty.
                    text: "string?",
                    /// Whether it is whole lines, as a yank of lines leaves it.
                    linewise: "boolean?",
                    /// How many subtitles, when it holds whole ones.
                    lines: "integer?",
                )
                errors "When `reg` names no register."
                example r#"local text, linewise = cx:register("a")"#
                scope Plugin since 7;

                /// Removes lines, all at once and as one edit: the cursor goes
                /// to the first removed position (or the last line if that is
                /// gone), and the selection is dropped. Unlike `cx:remove` the
                /// lines need not be next to each other. With `reg` the
                /// lines are also put in that register, as a delete does
                /// (it sets `"\""` and `"1"`, moving `"1"` to `"8"` down a
                /// place, but not `"0"`); without, they are not kept.
                fn "delete_lines"(
                    /// The lines' numbers, from 1, in any order; or a
                    /// `moosub.Span`, which is faster for a long one.
                    lines: "integer[]|moosub.Span",
                    /// The register to keep them in, as for `cx:yank_lines`;
                    /// nil to keep nothing.
                    reg: "string?",
                )
                errors "When one is not a line, or `reg` names no register."
                scope Plugin since 7;

                /// A `[Script Info]` value.
                fn "info"(
                    /// Its key, as written in the file: `"PlayResX"`.
                    key: "string",
                ) -> (
                    /// The value; nil when the key isn't there.
                    value: "string?",
                )
                scope Plugin since 1;

                /// Sets or removes a `[Script Info]` value.
                fn "set_info"(
                    /// Its key.
                    key: "string",
                    /// The new value; nil removes the key.
                    value: "string?",
                )
                scope Plugin since 1;

                /// The document's file.
                fn "path"() -> (
                    /// Its path; nil for a document never saved.
                    path: "string?",
                )
                scope Plugin since 1;

                /// Runs another command, as `:name words...` would, within this
                /// command's undo step.
                fn "run"(
                    /// The command's name or alias.
                    name: "string",
                    /// Its words.
                    vararg: "string",
                )
                errors "When the command doesn't exist or fails: the error is its \
                        message, shown as it is if not caught."
                example r#"cx:run("sub_delete")"#
                scope Plugin since 1;

                /// Runs another command with a count, as a key typed after
                /// `count` would, within this command's undo step.
                fn "run_counted"(
                    /// The count; nil for none (which is not 1: some commands
                    /// tell the two apart).
                    count: "integer?",
                    /// The command's name or alias.
                    name: "string",
                    /// Its words.
                    vararg: "string",
                )
                errors "When the command doesn't exist or fails: the error is its \
                        message, shown as it is if not caught."
                example r#"cx:run_counted(3, "relative", "1") -- three lines down"#
                scope Plugin since 7;

                /// Shows `message` in the editor's footer.
                fn "flash"(
                    /// What to show.
                    message: "string",
                )
                scope Plugin since 1;

                /// Clears the message line.
                fn "clear_flash"()
                scope Plugin since 6;

                /// Shows `rows` over the grid under `title`, as a popup list
                /// the user closes.
                fn "show_list"(
                    /// The popup's title.
                    title: "string",
                    /// Its rows, top first.
                    rows: "string[]",
                )
                example r#"cx:show_list("Actors", {"Mako (2)", "Guy (1)"})"#
                scope Plugin since 6;

                /// Everything the checkers (the editor's and the plugins') find
                /// in the document, the lines top first and each line's
                /// problems in the order its checkers found them. A checker
                /// sees the video's scene cuts and the document's language, as
                /// it does while the editor marks the grid.
                fn "problems"() -> (
                    /// The problems.
                    found: "moosub.DocumentProblem[]",
                )
                example r"for _, found in ipairs(cx:problems()) do
  print(found.line, found.message)
end"
                scope Plugin since 7;

                /// The places marks, the jump list or the change list name that
                /// are still in the document, as `:marks`, `:jumps` and
                /// `:changes` list them: marks by name, the others oldest
                /// first.
                fn "spots"(
                    /// `"marks"`, `"jumps"` or `"changes"`.
                    kind: "string",
                ) -> (
                    /// The places.
                    spots: "moosub.Spot[]",
                )
                errors "When `kind` is none of those."
                example r#"for _, spot in ipairs(cx:spots("marks")) do
  print(spot.name, spot.line, spot.text)
end"#
                scope Plugin since 8;

                /// Every key binding, the bundled ones with the user's
                /// changes, sorted by mode and keys.
                fn "bindings"() -> (
                    /// The bindings.
                    bindings: "moosub.KeyBinding[]",
                )
                example r"for _, binding in ipairs(cx:bindings()) do
  print(binding.mode, binding.keys, binding.command)
end"
                scope Plugin since 8;

                /// The player's speed, volume and mute.
                fn "playback"() -> (
                    /// The player's state.
                    state: "moosub.Playback",
                )
                scope Plugin since 6;

                /// Sets the player's speed, volume or mute: the fields given.
                ///
                /// The speed is clamped to what the player takes, the volume
                /// to 0..100; a field left out stays as it is.
                fn "set_playback"(
                    /// The fields to change.
                    fields: "moosub.PlaybackEdit",
                )
                errors "When a field has the wrong type."
                example r"local volume = cx:playback().volume
            cx:set_playback({volume = volume + 5})"
                scope Plugin since 6;

                /// Asks the frontend to size the video pane to the picture's
                /// aspect, so it shows no bars; a frontend without panes
                /// ignores it.
                fn "fit_video"()
                scope Plugin since 6;

                /// Asks the frontend to move a splitter by `steps` of a
                /// twentieth of its length each: `media` grows the video and
                /// the spectrogram over the grid, `video` the video over the
                /// spectrogram; negative steps shrink them. A frontend
                /// without panes ignores it.
                fn "resize_pane"(
                    /// `media` or `video`.
                    split: "string",
                    /// How far, negative to shrink.
                    steps: "integer",
                )
                scope Plugin since 8;

                /// Asks the frontend to switch its window in or out of
                /// fullscreen; a frontend without a window ignores it.
                fn "toggle_fullscreen"()
                scope Plugin since 6;

                /// The style `name` as the document's lines use it: its own, or
                /// one its includes bring in (only its own while an include
                /// can't be read).
                ///
                /// The styles are read once, when a command first asks.
                fn "style"(
                    /// The style's name.
                    name: "string",
                ) -> (
                    /// The style; nil when there's none of that name.
                    style: "moosub.Style?",
                )
                scope Plugin since 6;

                /// The names of the styles the document itself defines, in
                /// its order; the ones its includes bring in are not among
                /// them.
                fn "style_names"() -> (
                    /// The names.
                    names: "string[]",
                )
                scope Plugin since 7;

                /// The editor's mode: `"normal"`, `"timing"`, `"visual"`,
                /// `"op_pending"`, `"command_line"`, `"text_normal"`,
                /// `"text_insert"`, `"text_visual"` or `"overlay"`.
                fn "mode"() -> (
                    /// The mode's name.
                    mode: "string",
                )
                scope Plugin since 7;

                /// The grid's visible window: the line at its top and how many
                /// rows it shows.
                fn "viewport"() -> (
                    /// The first visible line, from 1.
                    top: "integer",
                    /// How many rows the grid shows.
                    height: "integer",
                )
                scope Plugin since 7;

                /// Scrolls the grid so line `top` is its first visible one,
                /// leaving the cursor and the selection where they are. `top`
                /// is not clamped: past the document's end the grid shows
                /// nothing.
                fn "set_viewport_top"(
                    /// The line to show first, from 1.
                    top: "integer",
                )
                errors "When `top` is less than 1."
                scope Plugin since 7;

                /// Moves text normal mode's edit to line `i`, as a click on
                /// that line does: what was typed is written back to the old
                /// line, `i` becomes the current line, and the same field of it
                /// opens for editing. Does nothing in any other mode.
                fn "reopen_field_edit"(
                    /// The line's number, from 1.
                    i: "integer",
                )
                errors "When there's no line `i`."
                scope Plugin since 7;

                /// Borrows timing mode for the next key, as `<c-t>` does, like
                /// vim's insert-mode `<c-o>`: what was typed in the field is
                /// written to the line, the key runs in timing mode, then the
                /// mode and the edit come back. Does nothing while a key is
                /// already borrowed, or in the command line or an overlay.
                fn "enter_timing_once"()
                scope Plugin since 7;

                /// Returns to normal mode, as an edit made from visual mode
                /// does once it's done.
                fn "normal_mode"()
                scope Plugin since 6;

                /// The playhead, in ms; nil with no video.
                fn "position"() -> (
                    /// Where the playhead is.
                    ms: "integer?",
                )
                scope Plugin since 6;

                /// Whether the video is playing.
                fn "playing"() -> (
                    /// False when paused or with no video.
                    playing: "boolean",
                )
                scope Plugin since 6;

                /// Makes line `i` current; with `follow` false, the playhead
                /// stays where it is instead of seeking to the line.
                fn "set_current"(
                    /// The line's number, from 1.
                    i: "integer",
                    /// Whether the playhead goes to the line. Default true.
                    follow: "boolean?",
                )
                errors "When there's no line `i`."
                scope Plugin since 6;

                /// A setting's value, as `:set name` shows it: a boolean, an
                /// integer, a number, or a string (a color as `#rrggbb`).
                fn "setting"(
                    /// The setting's name.
                    name: "string",
                ) -> (
                    /// Its value.
                    value: "boolean|integer|number|string",
                )
                errors "When there's no setting `name`."
                example r#"local ms = cx:setting("default_sub_duration_ms")"#
                scope Plugin since 6;

                /// Sets a setting, as `:set name=value` does: the value is
                /// checked and clamped to the setting's range.
                fn "set_setting"(
                    /// The setting's name.
                    name: "string",
                    /// Its new value.
                    value: "boolean|integer|number|string",
                )
                errors "When there's no setting `name`, or `value` isn't one it \
                        takes."
                example r#"cx:set_setting("waveform_span_ms", 6000)"#
                scope Plugin since 7;

                /// What is known of a setting: how `:set` shows it, and
                /// whether it is on/off, needs a restart or was changed.
                fn "describe_setting"(
                    /// The setting's name.
                    name: "string",
                ) -> (
                    /// Its description; nil when there's no setting `name`.
                    info: "moosub.SettingInfo?",
                )
                example r#"local info = cx:describe_setting("scrolloff")"#
                scope Plugin since 7;

                /// Puts a setting back to its default, as `:set name&` does.
                fn "reset_setting"(
                    /// The setting's name.
                    name: "string",
                )
                errors "When there's no setting `name`."
                scope Plugin since 7;

                /// `ms` moved `delta` frames along the video (back when
                /// negative), stopping at the first and last frame; `ms` as it
                /// is with no video.
                fn "step_frames"(
                    /// Where to start, in ms.
                    ms: "integer",
                    /// How many frames to move.
                    delta: "integer",
                ) -> (
                    /// Where that lands, in ms.
                    ms: "integer",
                )
                scope Plugin since 6;

                /// The frame nearest `ms` (the earlier one on a tie); nil with
                /// no video.
                fn "nearest_frame"(
                    /// The time, in ms.
                    ms: "integer",
                ) -> (
                    /// The frame's time, in ms.
                    ms: "integer?",
                )
                scope Plugin since 6;

                /// The nearest keyframe (or scene change the video band found)
                /// before or after `ms`.
                fn "mark"(
                    /// `"keyframe"` or `"scene"`.
                    kind: "string",
                    /// The time, in ms.
                    ms: "integer",
                    /// `"prev"` (strictly before) or `"next"` (strictly after).
                    direction: "string",
                    /// How many marks that way; held to the last one there is.
                    /// Defaults to 1.
                    steps: "integer?",
                ) -> (
                    /// The mark's time, in ms; nil when there's none that way.
                    ms: "integer?",
                    /// Why there are no marks at all (`No scene changes
                    /// (yet)`); nil when there are.
                    error: "string?",
                )
                errors "When `kind` or `direction` is neither."
                scope Plugin since 6;

                /// What line `i`'s text would be with the soft breaks autobreak
                /// puts in it, as the file would be written: the text with
                /// ASS's soft break, a backslash and a lower-case `n`, at each
                /// break. Nil when the line needs none, has a break of its
                /// own, isn't a line to break, or when there is no text
                /// measurer (the editor has no renderer).
                ///
                /// The breaks are computed for the whole document when first
                /// asked, and not again: ask in a command that hasn't edited
                /// the lines.
                fn "soft_broken"(
                    /// The line's number, from 1.
                    i: "integer",
                ) -> (
                    /// The text with breaks; nil when it stays as it is.
                    text: "string?",
                )
                errors "When there is no such line."
                example r"local broken = cx:soft_broken(1)
            if broken then cx:flash(broken) end"
                scope Plugin since 7;

                /// The language (or `"note"`) the side column shows next to the
                /// text being edited, which `line.note` holds in each line.
                fn "side_column"() -> (
                    /// The key; nil in a single-language document.
                    side: "string?",
                )
                scope Plugin since 7;

                /// The document's audio file, as the spectrogram would load it
                /// (no fallback to the video).
                fn "audio_path"() -> (
                    /// The path; nil when the document has no audio file that
                    /// exists.
                    path: "string?",
                )
                scope Plugin since 7;

                /// The document's video file.
                fn "video_path"() -> (
                    /// The path; nil when the document has no video file that
                    /// exists.
                    path: "string?",
                )
                scope Plugin since 7;

                /// When each frame of the video starts, in ms, sorted.
                fn "frame_times"() -> (
                    /// The times; empty without a video.
                    times: "integer[]",
                )
                scope Plugin since 7;

                /// The video's keyframes, in ms, sorted.
                fn "keyframes"() -> (
                    /// The times; empty without a video.
                    times: "integer[]",
                )
                scope Plugin since 7;

                /// The scene changes the video band has found so far, in ms,
                /// sorted.
                fn "scene_cuts"() -> (
                    /// The times; empty with none found.
                    times: "integer[]",
                )
                scope Plugin since 7;

                /// Why there's no video to play: its error, or `No active
                /// video`.
                fn "no_video"() -> (
                    /// What to tell the user.
                    reason: "string",
                )
                scope Plugin since 6;

                /// Auditions the half second either side of `ms` when the
                /// `timing_preview` setting is on, then puts the playhead back,
                /// as the timing commands do after moving a boundary. Not while
                /// playing.
                fn "preview"(
                    /// The boundary, in ms.
                    ms: "integer",
                )
                scope Plugin since 6;

                /// Jumps the playhead to `ms` (at least 0), dropping a range
                /// that was playing. Nothing is shown of the line the
                /// playhead lands in; see `set_current` for that.
                fn "seek"(
                    /// Where to go, in ms.
                    ms: "integer",
                    /// Whether to pause there too. Default false.
                    pause: "boolean?",
                ) -> (
                    /// False, and nothing done, with no video ready.
                    done: "boolean",
                )
                scope Plugin since 6;

                /// The first line showing at `ms`, else the earliest one
                /// starting after it; nil when there is neither (or no
                /// document).
                fn "line_at"(
                    /// The time, in ms.
                    ms: "integer",
                ) -> (
                    /// The line's number, from 1.
                    i: "integer?",
                )
                scope Plugin since 6;

                /// The lines `ms` falls strictly inside: starting before it and
                /// ending after it.
                fn "lines_spanning"(
                    /// The time, in ms.
                    ms: "integer",
                ) -> (
                    /// Their numbers, from 1, in order; empty when there are
                    /// none.
                    lines: "integer[]",
                )
                scope Plugin since 6;

                /// The first line, in document order, that starts after `ms`.
                fn "first_starting_after"(
                    /// The time, in ms.
                    ms: "integer",
                ) -> (
                    /// The line's number, from 1; nil when there is none.
                    i: "integer?",
                )
                scope Plugin since 6;

                /// Inserts a copy of line `i`, with a new identity, right after
                /// it: every field and language's text the same. The current
                /// line and the selection stay as they are.
                fn "duplicate"(
                    /// The line's number, from 1.
                    i: "integer",
                )
                errors "When there's no line `i`."
                scope Plugin since 6;

                /// The karaoke boundary picked on line `i` (`sl`, `sh` in timing
                /// mode), from 1 between the first two syllables; nil when none
                /// is picked, or the pick is on another line.
                fn "picked_boundary"(
                    /// The line's number, from 1.
                    i: "integer",
                ) -> (
                    /// The boundary.
                    boundary: "integer?",
                )
                errors "When there's no line `i`."
                scope Plugin since 7;

                /// Picks karaoke boundary `boundary` of line `i`, as the pick
                /// keys do: the next ones work from it.
                fn "pick_boundary"(
                    /// The line's number, from 1.
                    i: "integer",
                    /// The boundary, from 1 between the first two syllables.
                    boundary: "integer",
                )
                errors "When there's no line `i`."
                scope Plugin since 7;

                /// Cuts line `i` into `pieces`: the first one is line `i`
                /// itself with new times and text, the others new lines after
                /// it, copies of it with their own times and text. They get no
                /// note, and in a multilingual document no text in the other
                /// languages. The current line and the selection stay as they
                /// are, counting lines as before.
                fn "split_line"(
                    /// The line's number, from 1.
                    i: "integer",
                    /// What it becomes, in order; at least one.
                    pieces: "moosub.LinePiece[]",
                )
                errors "When there's no line `i`, or no pieces."
                scope Plugin since 7;

                /// Makes lines `first` to `last` one new line: a copy of line
                /// `first` with a new identity, ending where line `last` does,
                /// with `text` and `note`. In a multilingual document the other
                /// languages' texts are the lines' own, one after the other.
                fn "merge_lines"(
                    /// The first line's number, from 1.
                    first: "integer",
                    /// The last line's number.
                    last: "integer",
                    /// The new text.
                    text: "string",
                    /// The new note.
                    note: "string",
                    /// Whether the other languages' texts go a row each, their
                    /// own leading and trailing breaks trimmed and empty ones
                    /// left out, instead of running together. Default false.
                    rows: "boolean?",
                )
                errors "When there's no line `first` to `last`."
                scope Plugin since 7;

                /// Lines the edges of the lines that line `i` includes up with
                /// this video's scene cuts, where they sit a frame or two off
                /// the included file's own, and keeps the moves in the line's
                /// snap field, as `:snap` does.
                fn "snap_includes"(
                    /// The line's number, from 1.
                    i: "integer",
                ) -> (
                    /// How many edges already sit on a cut.
                    on_cuts: "integer",
                    /// How many edges were moved.
                    moved: "integer",
                    /// The times, in the included file, of the edges on a cut
                    /// there that found none here.
                    unmatched: "integer[]",
                )
                errors "When there's no line `i`; fails the command when `i` \
                        includes nothing (`Not a line that includes another \
                        file`) or the cuts can't be found (`Cannot snap: no \
                        video backend`)."
                scope Plugin since 7;

                /// Pauses the video if it is playing, else resumes it.
                fn "toggle_pause"() -> (
                    /// False, and nothing done, with no video ready.
                    done: "boolean",
                )
                scope Plugin since 6;

                /// Plays the video from `start` to `stop`, then pauses there,
                /// or, given `restore`, goes back to `restore` and pauses.
                fn "play_range"(
                    /// Where to start, in ms.
                    start: "integer",
                    /// Where to stop, in ms. Nil plays on.
                    stop: "integer?",
                    /// Where the playhead goes back to when the range is
                    /// done, in ms. Nil leaves it at `stop`.
                    restore: "integer?",
                ) -> (
                    /// False, and nothing done, with no video ready.
                    done: "boolean",
                )
                scope Plugin since 6;
            },
        },
        Class {
            name: "moosub.MotionCx",
            scope: Scope::Plugin,
            since: 7,
            doc: "A motion's handle on the editor: what `moosub.motion`'s \
                  `run` gets. It only reads, and is valid only while `run` \
                  runs. Lines are numbered from 1.",
            fields: &[],
            methods: lua_api! {
                /// How many lines the document has.
                fn "count"() -> (
                    /// The number of lines.
                    n: "integer",
                )
                scope Plugin since 7;

                /// Line `i`, as it is now.
                fn "line"(
                    /// The line's number, from 1.
                    i: "integer",
                ) -> (
                    /// The line; nil when there's no line `i`.
                    line: "moosub.Line?",
                )
                scope Plugin since 7;

                /// The line the cursor is on.
                fn "current"() -> (
                    /// Its number, from 1; nil when the document has no lines.
                    i: "integer?",
                )
                scope Plugin since 7;

                /// The grid's visible window: the line at its top and how
                /// many rows it shows.
                fn "viewport"() -> (
                    /// The first visible line, from 1.
                    top: "integer",
                    /// How many rows the grid shows.
                    height: "integer",
                )
                scope Plugin since 7;
            },
        },
        Class {
            name: "moosub.Span",
            scope: Scope::Plugin,
            since: 7,
            doc: "The lines an operator acts on, worked out as the editor \
                  does: the selected lines; or up to the motion's target; or \
                  for the key typed twice, the current line and as many \
                  after it as the count says. An operator is not run on a \
                  document without lines.",
            fields: lua_fields![scope Plugin since 7;
                /// The first line, from 1.
                first: "integer",
                /// The last line, from 1.
                last: "integer",
                /// How many lines it covers.
                count: "integer",
                /// Whether it is every line from `first` to `last`. False
                /// for a selection, which need not be.
                contiguous: "boolean",
                /// Whether the operator's key was typed twice (`dd`), rather
                /// than followed by a motion; true with a selection too.
                doubled: "boolean",
            ],
            methods: lua_api! {
                /// Every line of the span, in order, as a list: for a long
                /// span prefer passing it to `cx:yank_lines` or
                /// `cx:delete_lines` whole. A selection need not be
                /// contiguous: `first` and `last` are only its ends.
                fn "lines"() -> (
                    /// The lines' numbers, from 1, ascending.
                    lines: "integer[]",
                )
                scope Plugin since 7;
            },
        },
    ],
};

/// Failures told, before they're forgotten all at once.
const FAILURES_KEPT: usize = 256;

/// The plugins loaded, and what failed to.
#[derive(Debug)]
pub struct Plugins {
    lua: Lua,
    checkers: Vec<Function>,
    text_checkers: Vec<Function>,
    /// What `moosub.on("key", ...)` registered.
    key_handlers: Vec<Function>,
    errors: Vec<String>,
    failures: Vec<String>,
    told: HashSet<String>,
    /// The included files' styles a line checker sees, read when they
    /// change.
    includes: IncludeCache,
}

/// One `moosub.command`.
struct Gathering {
    spec: Spec,
    kind: Kind,
    name: String,
    run: Function,
    complete: Vec<String>,
    parser: Option<Parser>,
}

/// What `moosub.command`, `moosub.motion` and `moosub.operator` register.
#[derive(Clone, Copy)]
enum Kind {
    Edit,
    Motion,
    Operator,
}

/// Reads a `moosub.CommandSpec` and gathers it as a command of `kind`.
fn gather(lua: &Lua, spec: &Table, kind: Kind) -> mlua::Result<()> {
    let name: String = spec.get("name")?;
    // a motion's function is `target`, as `Motion::target` is
    let run: Function = spec.get(if matches!(kind, Kind::Motion) {
        "target"
    } else {
        "run"
    })?;
    let mut command = Spec::new(&name);
    if let Some(aliases) = spec.get::<Option<Vec<String>>>("aliases")? {
        for alias in &aliases {
            command = command.alias(alias);
        }
    }
    if let Some(description) = spec.get::<Option<String>>("description")? {
        command = command.describe(&description);
    }
    if spec.get::<Option<bool>>("range")?.unwrap_or(false) {
        command = command.takes_range();
    }
    if spec.get::<Option<bool>>("hidden")?.unwrap_or(false) {
        command = command.hidden();
    }
    let complete = spec.get::<Option<Vec<String>>>("complete")?;
    let parser = match spec.get::<Option<Table>>("args")? {
        Some(args) => {
            let parser = arg_parser(&name, &args);
            let parser = parser.map_err(|e| mlua::Error::runtime(format!("{name}: args: {e}")))?;
            let positional = spec.get::<Option<bool>>("positional_only")?;
            Some(if positional.unwrap_or(false) {
                parser.positional_only()
            } else {
                parser
            })
        }
        None => None,
    };
    if let Some(parser) = &parser {
        command = command.usage(&parser.usage());
    }
    let mut gathered = lua.app_data_mut::<Gathered>().expect("installed");
    gathered.commands.push(Gathering {
        spec: command,
        kind,
        name,
        run,
        complete: complete.unwrap_or_default(),
        parser,
    });
    Ok(())
}

/// What `moosub.command` and `moosub.lint` gathered while a plugin loaded.
#[derive(Default)]
struct Gathered {
    /// Each command, in the order the plugin registered them.
    commands: Vec<Gathering>,
    checkers: Vec<Function>,
    text_checkers: Vec<Function>,
    key_handlers: Vec<Function>,
}

impl Plugins {
    /// Loads the built-in commands, then every plugin in `dir` (none when
    /// it's `None` or doesn't exist), registering their commands in
    /// `registry`; `config_dir` is where plugins keep their settings.
    pub fn load(dir: Option<&Path>, config_dir: Option<&Path>, registry: &mut Registry) -> Self {
        let lua = Lua::new();
        let mut plugins = Self {
            lua,
            checkers: Vec::new(),
            text_checkers: Vec::new(),
            key_handlers: Vec::new(),
            errors: Vec::new(),
            failures: Vec::new(),
            told: HashSet::new(),
            includes: IncludeCache::new(),
        };
        if let Err(error) = plugins.install(config_dir) {
            plugins
                .errors
                .push(format!("plugins: {}", engine::message(&error)));
            return plugins;
        }
        for (name, source) in BUNDLED {
            let chunk = format!("=builtin/{name}.lua");
            if let Err(error) = plugins.load_source(source, chunk, None, registry) {
                plugins.errors.push(format!("builtin/{name}: {error}"));
            }
        }
        for (name, path) in dir.map_or_default(entries) {
            if let Err(error) = plugins.load_one(&path, registry) {
                plugins.errors.push(format!("{name}: {error}"));
            }
        }
        plugins
    }

    /// The state the plugins run in.
    #[cfg(test)]
    pub(crate) fn lua(&self) -> &Lua {
        &self.lua
    }

    /// Frees what finished commands and checkers left for Lua's garbage
    /// collector, which otherwise runs when the heap has grown enough.
    ///
    /// # Errors
    ///
    /// When a finalizer raises an error.
    pub fn collect_garbage(&self) -> mlua::Result<()> {
        self.lua.gc_collect()
    }

    /// `name: error` for each plugin that didn't load.
    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// Why line checkers failed since the last call, each once.
    pub fn take_failures(&mut self) -> Vec<String> {
        std::mem::take(&mut self.failures)
    }

    /// The problems the plugins' line checkers find; one that fails
    /// finds none.
    pub fn lint(&mut self, document: &Document, input: LintInput<'_>) -> Vec<LintProblem> {
        let Some(text) = document.subs.get(input.index).map(|l| l.text.as_str()) else {
            return Vec::new();
        };
        let styles = self.includes.styles_in_effect(document);
        let lua = &self.lua;
        let mut found = Vec::new();
        let mut failed = Vec::new();
        let checked = lua.scope(|scope| {
            let context = LintContext::new(lua, scope, document, &styles)?;
            let context = context.at(scope, document, input)?;
            for checker in &self.checkers {
                match checker
                    .call::<Value>(context)
                    .map_err(|e| failure(&e))
                    .and_then(|v| problems(text, v).map_err(|e| format!("Error: {e}")))
                {
                    Ok(problems) => found.extend(problems),
                    Err(message) => failed.push(message),
                }
            }
            Ok(())
        });
        if let Err(error) = checked {
            failed.push(failure(&error));
        }
        for message in failed {
            self.tell(format!("Line checker failed: {message}"));
        }
        found.sort_by_key(|p| (p.start, p.end));
        found
    }

    /// The problems the plugins' text checkers find in `text`; one that
    /// fails finds none.
    pub fn lint_text(&mut self, text: &str, language: &str) -> Vec<LintProblem> {
        let mut found = Vec::new();
        let mut failed = Vec::new();
        for checker in &self.text_checkers {
            match checker
                .call::<Value>((text, language))
                .map_err(|e| failure(&e))
                .and_then(|v| problems(text, v).map_err(|e| format!("Error: {e}")))
            {
                Ok(problems) => found.extend(problems),
                Err(message) => failed.push(message),
            }
        }
        for message in failed {
            self.tell(format!("Text checker failed: {message}"));
        }
        found.sort_by_key(|p| (p.start, p.end));
        found
    }

    /// Whether a plugin listens for keys.
    pub fn hears_keys(&self) -> bool {
        !self.key_handlers.is_empty()
    }

    /// Calls the plugins' key handlers with `press`.
    pub fn key_pressed(&mut self, press: &KeyPress) {
        let mut failed = Vec::new();
        match key_press_table(&self.lua, press) {
            Ok(table) => {
                for handler in &self.key_handlers {
                    if let Err(error) = handler.call::<()>(&table) {
                        failed.push(failure(&error));
                    }
                }
            }
            Err(error) => failed.push(failure(&error)),
        }
        for message in failed {
            self.tell(format!("Key handler failed: {message}"));
        }
    }

    fn tell(&mut self, message: String) {
        if self.told.contains(&message) {
            return;
        }
        if self.told.len() >= FAILURES_KEPT {
            self.told.clear();
        }
        self.told.insert(message.clone());
        self.failures.push(message);
    }

    fn install(&self, config_dir: Option<&Path>) -> mlua::Result<()> {
        let lua = &self.lua;
        lua.set_app_data(Gathered::default());
        let config_dir = config_dir.map(Path::to_string_lossy);
        let cx = InstallCx {
            scope: Scope::Plugin,
            config_dir: config_dir.as_deref(),
        };
        let api = api::moosub_table(lua, &cx)?;
        lua.globals().set("moosub", api)?;
        let next: Function = lua.load(NEXT_LINE).set_name("=moosub").eval()?;
        lua.set_named_registry_value("moosub.next_line", next)?;
        let require: Function = lua.load(REQUIRE).set_name("=moosub").eval()?;
        lua.set_named_registry_value("moosub.require", require)?;
        Ok(())
    }

    fn load_one(&mut self, path: &Path, registry: &mut Registry) -> Result<(), String> {
        let source = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let package = path.ends_with("init.lua").then(|| path.parent()).flatten();
        let chunk = format!("@{}", path.display());
        self.load_source(&source, chunk, package, registry)
    }

    /// Runs one plugin's `source`, named `chunk` in its errors; `package`
    /// is a package plugin's directory, where its `require` looks.
    fn load_source(
        &mut self,
        source: &str,
        chunk: String,
        package: Option<&Path>,
        registry: &mut Registry,
    ) -> Result<(), String> {
        let lua = &self.lua;
        let load = || -> mlua::Result<()> {
            let env = lua.create_table()?;
            let meta = lua.create_table()?;
            meta.set("__index", lua.globals())?;
            env.set_metatable(Some(meta))?;
            if let Some(dir) = package {
                let require: Function = lua.named_registry_value("moosub.require")?;
                let own: Function = require.call((dir.to_string_lossy().as_ref(), &env))?;
                env.set("require", own)?;
            }
            lua.load(source).set_name(chunk).set_environment(env).exec()
        };
        let loaded = load();
        let gathered = std::mem::take(&mut *lua.app_data_mut::<Gathered>().expect("installed"));
        loaded.map_err(|e| engine::message(&e))?;
        for Gathering {
            spec,
            kind,
            name,
            run,
            complete,
            parser,
        } in gathered.commands
        {
            let command = LuaCommand {
                lua: lua.clone(),
                name: name.clone(),
                run,
                complete,
                parser,
            };
            let handler = match kind {
                Kind::Edit => Handler::edit(command),
                Kind::Motion => Handler::motion(kinds::LuaMotion(command)),
                Kind::Operator => Handler::operator(kinds::LuaOperator(command)),
            };
            registry
                .register(spec, handler)
                .map_err(|e| format!("command {name}: {e}"))?;
        }
        self.checkers.extend(gathered.checkers);
        self.text_checkers.extend(gathered.text_checkers);
        self.key_handlers.extend(gathered.key_handlers);
        Ok(())
    }
}

/// `press` as Lua sees it, a `moosub.KeyPress`.
fn key_press_table(lua: &Lua, press: &KeyPress) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("mode", press.mode)?;
    table.set("keys", press.keys.as_str())?;
    let bindings = press
        .bindings
        .iter()
        .map(|binding| key_binding_table(lua, binding))
        .collect::<mlua::Result<Vec<_>>>()?;
    table.set("bindings", bindings)?;
    table.set("typed", press.typed)?;
    let document = press.document.as_deref().map(Path::to_string_lossy);
    table.set("document", document.as_deref())?;
    Ok(table)
}

/// `binding` as Lua sees it, a `moosub.KeyBinding`.
fn key_binding_table(lua: &Lua, binding: &UsedBinding) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("mode", binding.mode)?;
    table.set("keys", binding.keys.as_str())?;
    table.set("command", binding.command.as_str())?;
    Ok(table)
}

/// The plugins in `dir`, by name, sorted.
fn entries(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(listing) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = listing
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file = entry.file_name().into_string().ok()?;
            if file.starts_with(['.', '_']) {
                return None;
            }
            let path = entry.path();
            if let Some(name) = file.strip_suffix(".lua") {
                return path.is_file().then(|| (name.to_owned(), path));
            }
            let init = path.join("init.lua");
            init.is_file().then_some((file, init))
        })
        .collect();
    found.sort();
    found
}

/// The parser `args`, a `moosub.CommandSpec`'s, declares for the command
/// `name`.
fn arg_parser(name: &str, args: &Table) -> Result<Parser, String> {
    let mut parser = Parser::new(name);
    for entry in args.sequence_values::<Value>() {
        let entry = entry.map_err(|e| e.to_string())?;
        let group = match &entry {
            Value::Table(table) => table
                .get::<Option<Table>>("one_of")
                .map_err(|e| e.to_string())?,
            _ => None,
        };
        if let (Some(members), Value::Table(table)) = (group, &entry) {
            let required = table
                .get::<Option<bool>>("required")
                .map_err(|e| e.to_string())?;
            let members = members
                .sequence_values::<Value>()
                .map(|member| member.map_err(|e| e.to_string()).and_then(|m| argument(&m)))
                .collect::<Result<Vec<_>, _>>()?;
            parser.add_group(members, required.unwrap_or(false))?;
        } else {
            let argument = argument(&entry)?;
            parser.add(argument)?;
        }
    }
    Ok(parser)
}

/// One `moosub.Arg`, or the bare string standing for one.
fn argument(entry: &Value) -> Result<Argument, String> {
    let table = match entry {
        Value::String(name) => {
            let name = name.to_str().map_err(|e| e.to_string())?;
            let argument = Argument::new(&[&name])?;
            return Ok(if name.starts_with('-') {
                argument.store_true()
            } else {
                argument
            });
        }
        Value::Table(table) => table,
        other => {
            return Err(format!(
                "an argument is a string or a table, not {}",
                other.type_name()
            ));
        }
    };
    let get = |key: &str| table.get::<Value>(key).map_err(|e| e.to_string());
    let text = |key: &str| -> Result<Option<String>, String> {
        match get(key)? {
            Value::Nil => Ok(None),
            Value::String(text) => Ok(Some(text.to_str().map_err(|e| e.to_string())?.to_owned())),
            other => Err(format!("{key} is a string, not {}", other.type_name())),
        }
    };
    let names: Vec<String> = table
        .sequence_values::<String>()
        .collect::<mlua::Result<_>>()
        .map_err(|e| e.to_string())?;
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut argument = Argument::new(&names)?;
    let ty = if let Value::Function(convert) = get("type")? {
        argument = argument.convert_with(move |word| lua_convert(&convert, word));
        ArgType::Str
    } else {
        match text("type")?.as_deref() {
            None | Some("string") => ArgType::Str,
            Some("int") => ArgType::Int,
            Some("float") => ArgType::Float,
            Some("time") => ArgType::Time,
            Some(other) => {
                return Err(format!(
                    "no type {other:?}: string, int, float, time or a function"
                ));
            }
        }
    };
    argument = argument.ty(ty);
    match text("action")?.as_deref() {
        None => {}
        Some("store_true") => argument = argument.store_true(),
        Some(other) => return Err(format!("no action {other:?}: only store_true")),
    }
    argument = argument.nargs(match text("nargs")?.as_deref() {
        None => Nargs::One,
        Some("?") => Nargs::Optional,
        Some("*") => Nargs::ZeroOrMore,
        Some("+") => Nargs::OneOrMore,
        Some("...") => Nargs::Remainder,
        Some(other) => return Err(format!("no nargs {other:?}: ?, *, + or ...")),
    });
    if let Value::Table(choices) = get("choices")? {
        let choices = choices
            .sequence_values::<Value>()
            .map(|choice| {
                choice
                    .map_err(|e| e.to_string())
                    .and_then(|c| lua_arg_value(&c, ty))
            })
            .collect::<Result<_, _>>()?;
        argument = argument.choices(choices);
    }
    match get("default")? {
        Value::Nil => {}
        default => argument = argument.default(lua_arg_value(&default, ty)?),
    }
    if get("required")?.as_boolean() == Some(true) {
        argument = argument.required();
    }
    if let Some(metavar) = text("metavar")? {
        argument = argument.metavar(&metavar);
    }
    if let Some(dest) = text("dest")? {
        argument = argument.dest(&dest);
    }
    Ok(argument)
}

/// A choice or default given in Lua, as an argument of type `ty` holds it.
/// `word` as an argument's `type` function reads it.
fn lua_convert(convert: &Function, word: &str) -> Result<ArgValue, String> {
    let (value, message): (Value, Option<String>) =
        convert.call(word).map_err(|e| e.to_string())?;
    match value {
        Value::Nil => Err(message.unwrap_or_else(|| format!("invalid value: {}", quoted(word)))),
        value => lua_arg_value(&value, ArgType::Str),
    }
}

fn lua_arg_value(value: &Value, ty: ArgType) -> Result<ArgValue, String> {
    Ok(match (value, ty) {
        (Value::Boolean(on), _) => ArgValue::Bool(*on),
        (Value::Integer(n), ArgType::Float) => {
            #[expect(
                clippy::cast_precision_loss,
                reason = "as Lua reads an integer as a float"
            )]
            let x = *n as f64;
            ArgValue::Float(x)
        }
        (Value::Integer(n), _) => ArgValue::Int(*n),
        (Value::Number(x), _) => ArgValue::Float(*x),
        (Value::String(text), ArgType::Time) => {
            let text = text.to_str().map_err(|e| e.to_string())?;
            ArgValue::Time(parse_time_arg(&text).map_err(|e| e.to_string())?)
        }
        (Value::String(text), _) => {
            ArgValue::Str(text.to_str().map_err(|e| e.to_string())?.to_owned())
        }
        (other, _) => {
            return Err(format!(
                "a value is a string or a number, not {}",
                other.type_name()
            ));
        }
    })
}

/// A parsed argument's value as Lua sees it.
fn arg_value(lua: &Lua, value: &ArgValue) -> mlua::Result<Value> {
    Ok(match value {
        ArgValue::Bool(on) => Value::Boolean(*on),
        ArgValue::Int(n) => Value::Integer(*n),
        ArgValue::Float(x) => Value::Number(*x),
        ArgValue::Str(text) => Value::String(lua.create_string(text)?),
        ArgValue::Time(time) => Value::Table(time_table(lua, *time)?),
        ArgValue::List(items) => {
            let list = lua.create_table_with_capacity(items.len(), 0)?;
            for item in items {
                list.raw_push(arg_value(lua, item)?)?;
            }
            Value::Table(list)
        }
    })
}

/// A setting's `value` as Lua sees it.
fn setting_value(lua: &Lua, value: SettingValue) -> mlua::Result<Value> {
    Ok(match value {
        SettingValue::Bool(on) => Value::Boolean(on),
        SettingValue::Int(n) => Value::Integer(n),
        SettingValue::Float(x) => Value::Number(x),
        SettingValue::Xterm(n) => Value::Integer(n.into()),
        text @ (SettingValue::Text(_) | SettingValue::Color(_)) => {
            Value::String(lua.create_string(text.to_string())?)
        }
    })
}

/// `time` as Lua sees it: a `moosub.Time`.
fn time_table(lua: &Lua, time: TimeArg) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("ms", time.ms)?;
    table.set("relative", time.relative)?;
    table.set("frames", time.frames)?;
    Ok(table)
}

/// A plugin's command: an edit, so whatever it does is one undo step.
struct LuaCommand {
    lua: Lua,
    /// Its name, which a `moosub.usage` message starts with.
    name: String,
    run: Function,
    /// Its spec's `complete`.
    complete: Vec<String>,
    /// What its spec's `args` declares.
    parser: Option<Parser>,
}

impl ParseArgs for LuaCommand {
    type Args<'a> = (Argv<'a>, Option<Namespace>);

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Self::Args<'a>, ArgError> {
        let parsed = self.parser.as_ref().map(|parser| parser.parse(argv.iter()));
        Ok((argv, parsed.transpose()?))
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        let declared = self.parser.iter().flat_map(Parser::candidates);
        let words = declared.chain(self.complete.iter().cloned());
        words.map(Cow::Owned).collect()
    }
}

impl LuaCommand {
    /// The `args` of a call: the words, `count`, and each declared
    /// argument by its `dest`.
    fn arguments(
        &self,
        argv: Argv<'_>,
        count: Option<u32>,
        parsed: Option<&Namespace>,
        register: Option<RegisterName>,
    ) -> mlua::Result<Table> {
        let arguments = self.lua.create_sequence_from(argv.iter())?;
        if let Some(count) = count {
            arguments.set("count", count)?;
        }
        if let Some(register) = register {
            arguments.set("register", register.as_char().to_string())?;
        }
        for (dest, value) in parsed.into_iter().flat_map(Namespace::iter) {
            if let Some(value) = value {
                arguments.set(dest, arg_value(&self.lua, value)?)?;
            }
        }
        Ok(arguments)
    }
}

impl Edit for LuaCommand {
    fn run(
        &self,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        (argv, parsed): (Argv<'_>, Option<Namespace>),
    ) -> CommandResult {
        let lua = &self.lua;
        let host = jobs::host(lua).map_err(|e| CommandError::Failed(e.to_string()))?;
        host.enter(cx.editor_mut().services.jobs.poster(), cx.document_key());
        let ran = (|| {
            let register = cx.editor().modal.input.register;
            let arguments = self.arguments(argv, count, parsed.as_ref(), register)?;
            lend(lua, cx, |handle| self.run.call::<()>((handle, arguments)))
        })();
        host.leave();
        ran.map_err(|e| match cause::<Usage>(&e) {
            Some(usage) => CommandError::Args {
                command: self.name.clone(),
                message: usage.0.clone(),
            },
            None => CommandError::Failed(failure(&e)),
        })
    }
}

/// `moosub.usage`'s message: a bad argument, shown after the command's
/// name.
#[derive(Debug)]
struct Usage(String);

impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Usage {}

/// The `T` that raised `error`, through the callbacks it passed.
fn cause<T: std::error::Error + Send + Sync + 'static>(error: &mlua::Error) -> Option<&T> {
    match error {
        mlua::Error::CallbackError { cause: inner, .. } => cause::<T>(inner),
        other => other.downcast_ref::<T>(),
    }
}

/// What a plugin wants the user to read as it is: `moosub.fail`'s
/// message, or a command's error from `cx:run`.
#[derive(Debug)]
struct Fail(String);

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Fail {}

/// A plugin's error as the user reads it: a [`Fail`] as it is, any other
/// as `Error: <message>`.
pub(crate) fn failure(error: &mlua::Error) -> String {
    cause::<Fail>(error).map_or_else(
        || format!("Error: {}", engine::message(error)),
        |fail| fail.0.clone(),
    )
}

/// Calls `function(cx, extra)` with `cx` as a plugin's command has it,
/// for work that runs after the command ended.
pub(crate) fn call_with_cx(
    lua: &Lua,
    cx: &mut Cx<'_>,
    function: &Function,
    extra: Value,
) -> CommandResult {
    lend(lua, cx, |handle| function.call::<()>((handle, extra)))
        .map_err(|e| CommandError::Failed(failure(&e)))
}

/// The `cx` a command's Lua sees: a handle on the `LuaCx` of the call
/// that made it, which works until that call returns.
///
/// It is a plain `'static` userdata, so mlua builds its metatable once
/// for all calls; a scoped one is rebuilt, method by method, on every call.
struct CxHandle {
    slot: Rc<Slot>,
}

/// Where a call's `LuaCx` is lent to its handle.
#[derive(Default)]
struct Slot {
    /// The call's `LuaCx`, while the call runs and no method of this
    /// handle is running; its lifetimes are erased.
    cx: Cell<Option<NonNull<LuaCx<'static, 'static>>>>,
    /// Whether the call has returned.
    ended: Cell<bool>,
}

/// Ends a call's loan when dropped, on every way out of the call.
struct Loan(Rc<Slot>);

impl Drop for Loan {
    fn drop(&mut self) {
        self.0.ended.set(true);
        self.0.cx.set(None);
    }
}

/// Puts the `LuaCx` back in its slot when a method returns or unwinds.
struct Return<'s>(&'s Slot, NonNull<LuaCx<'static, 'static>>);

impl Drop for Return<'_> {
    fn drop(&mut self) {
        // not after the call ended: the loan has been settled
        if !self.0.ended.get() {
            self.0.cx.set(Some(self.1));
        }
    }
}

impl CxHandle {
    /// Runs `method` on the call's `LuaCx`, or raises when the call has
    /// returned (a `cx` kept past it) or when this handle's `cx` is
    /// already in use (a method of it reached itself again).
    fn with<R>(
        &self,
        method: impl for<'c, 'a> FnOnce(&mut LuaCx<'c, 'a>) -> mlua::Result<R>,
    ) -> mlua::Result<R> {
        let slot = &*self.slot;
        let Some(mut cx) = slot.cx.take() else {
            let message = if slot.ended.get() {
                "cx works only while its command runs: it was kept past the call"
            } else {
                "cx is already in use"
            };
            return Err(mlua::Error::runtime(message));
        };
        let _back = Return(slot, cx);
        #[expect(
            unsafe_code,
            reason = "lends the call's LuaCx to a 'static userdata; see the SAFETY note"
        )]
        // SAFETY: the pointer was made from the call's `&mut LuaCx` in
        // `lend`, which clears it (`Loan`) before the `LuaCx` goes away, so
        // while it is in the slot the `LuaCx` is alive; it was taken out of
        // the slot above, so no other reference to it is made until
        // `_back` puts it back, after `method` is done with this one. The
        // erased lifetimes don't leak: `method` must work for any lifetimes
        // of `LuaCx`, so it can't keep a borrow of it past its own run.
        let cx = unsafe { cx.as_mut() };
        method(cx)
    }
}

/// What the `LuaCx` methods register themselves with: the methods of
/// [`CxHandle`], each run on the call's `LuaCx`.
trait CxMethods {
    fn add_method_mut<M, A, R>(&mut self, name: &str, method: M)
    where
        M: for<'c, 'a> Fn(&Lua, &mut LuaCx<'c, 'a>, A) -> mlua::Result<R> + 'static,
        A: mlua::FromLuaMulti,
        R: mlua::IntoLuaMulti;

    fn add_function<F, A, R>(&mut self, name: &str, function: F)
    where
        F: Fn(&Lua, A) -> mlua::Result<R> + 'static,
        A: mlua::FromLuaMulti,
        R: mlua::IntoLuaMulti;
}

struct Adapter<'m, M>(&'m mut M);

/// The places of `kind` (`marks`, `jumps` or `changes`) that are still in
/// `subs`: a mark's name, and where.
fn spots_of(
    editor: &Editor,
    subs: &SubsNamespace,
    kind: &str,
) -> mlua::Result<Vec<(Option<char>, MarkPos)>> {
    let mut found: Vec<(Option<char>, MarkPos)> = match kind {
        "marks" => {
            let mut marks: Vec<_> = editor
                .marks
                .iter()
                .map(|(name, at)| (Some(name), at))
                .collect();
            marks.sort_by_key(|&(name, _)| name);
            marks
        }
        "jumps" => editor
            .jumps
            .entries()
            .iter()
            .map(|&line| (None, MarkPos { line, column: 0 }))
            .collect(),
        "changes" => editor
            .change_list
            .entries()
            .iter()
            .map(|&at| (None, at))
            .collect(),
        other => {
            return Err(mlua::Error::runtime(format!(
                "no list of {other}: marks, jumps or changes"
            )));
        }
    };
    found.retain(|(_, at)| subs.iter().any(|line| line.id == at.line));
    Ok(found)
}

impl<M: UserDataMethods<CxHandle>> CxMethods for Adapter<'_, M> {
    fn add_method_mut<F, A, R>(&mut self, name: &str, method: F)
    where
        F: for<'c, 'a> Fn(&Lua, &mut LuaCx<'c, 'a>, A) -> mlua::Result<R> + 'static,
        A: mlua::FromLuaMulti,
        R: mlua::IntoLuaMulti,
    {
        self.0
            .add_method(name, move |lua, handle: &CxHandle, args| {
                handle.with(|cx| method(lua, cx, args))
            });
    }

    fn add_function<F, A, R>(&mut self, name: &str, function: F)
    where
        F: Fn(&Lua, A) -> mlua::Result<R> + 'static,
        A: mlua::FromLuaMulti,
        R: mlua::IntoLuaMulti,
    {
        self.0.add_function(name, function);
    }
}

/// Runs `call` with a `cx` for `cx`, valid until `call` returns.
fn lend<R>(
    lua: &Lua,
    cx: &mut Cx<'_>,
    call: impl FnOnce(mlua::AnyUserData) -> mlua::Result<R>,
) -> mlua::Result<R> {
    let mut lua_cx = LuaCx {
        cx,
        styles: None,
        soft: None,
    };
    let slot = Rc::new(Slot::default());
    // the lifetimes are erased: `Loan` takes the pointer back before
    // `lua_cx` goes, however `call` ends
    slot.cx.set(Some(NonNull::from(&mut lua_cx).cast()));
    let _loan = Loan(Rc::clone(&slot));
    let handle = lua.create_userdata(CxHandle { slot })?;
    call(handle)
}

/// `cx` in a plugin's command.
struct LuaCx<'c, 'a> {
    cx: &'c mut Cx<'a>,
    /// The styles in effect, read when `cx:style` first asks.
    styles: Option<Vec<AssStyle>>,
    /// Each line's text with soft breaks, read when `cx:soft_broken`
    /// first asks; empty without a measurer.
    soft: Option<HashMap<usize, String>>,
}

/// The error of a primitive that needs a document when none is open.
fn no_document() -> mlua::Error {
    mlua::Error::runtime(CommandError::NoDocument.to_string())
}

impl LuaCx<'_, '_> {
    /// Runs command `name` with `words`, as `cx:run` and `cx:run_counted`.
    fn run_command(
        &mut self,
        name: &str,
        count: Option<u32>,
        words: &[String],
    ) -> mlua::Result<()> {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        self.cx
            .run(name, count, Argv::Strs(&words))
            .map_err(|e| mlua::Error::external(Fail(e.to_string())))
    }

    fn document(&mut self) -> mlua::Result<&mut Document> {
        self.cx
            .document()
            .map_err(|e| mlua::Error::runtime(e.to_string()))
    }

    /// The 0-based index of line `at` (from 1), checked against `len`.
    /// The register a `reg` argument names; nil is none.
    fn register(reg: Option<String>) -> mlua::Result<Option<RegisterName>> {
        reg.map(|name| {
            RegisterName::parse(&name)
                .ok_or_else(|| mlua::Error::runtime(format!("no register '{name}'")))
        })
        .transpose()
    }

    pub(super) fn index(at: i64, len: usize) -> mlua::Result<usize> {
        usize::try_from(at - 1)
            .ok()
            .filter(|&i| i < len)
            .ok_or_else(|| mlua::Error::runtime(format!("no line {at}")))
    }
}

impl UserData for CxHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        let mut methods = Adapter(methods);
        LuaCx::add_document_methods(&mut methods);
        LuaCx::add_line_list_methods(&mut methods);
        LuaCx::add_range_methods(&mut methods);
        LuaCx::add_visual_methods(&mut methods);
        LuaCx::add_editor_methods(&mut methods);
        LuaCx::add_reading_methods(&mut methods);
        LuaCx::add_view_methods(&mut methods);
        LuaCx::add_media_methods(&mut methods);
        LuaCx::add_playhead_methods(&mut methods);
        LuaCx::add_line_search_methods(&mut methods);
        LuaCx::add_line_cut_methods(&mut methods);
        LuaCx::add_karaoke_methods(&mut methods);
    }
}

impl LuaCx<'_, '_> {
    /// The methods that take lines by number, any of them.
    fn add_line_list_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut(
            "yank_lines",
            |_, this, (wanted, reg): (LineSet, Option<String>)| {
                let name = Self::register(reg)?.unwrap_or(RegisterName::Unnamed);
                let (document, editor, _) = this.cx.parts();
                let subs = &document.ok_or_else(no_document)?.subs;
                let all = subs.lines();
                let picked = wanted.indices(all.len())?;
                editor
                    .registers
                    .set_lines(name, WriteKind::Yank, picked.iter().map(|at| &all[at]));
                Ok(())
            },
        );
        methods.add_method_mut("register", |_, this, reg: String| {
            let name = Self::register(Some(reg))?.unwrap_or_default();
            let held = this.cx.editor_mut().registers.get(name);
            Ok(if held.is_empty() {
                (None, None, None)
            } else {
                (
                    Some(held.text().to_owned()),
                    Some(held.linewise()),
                    held.lines().map(<[_]>::len),
                )
            })
        });
        methods.add_method_mut(
            "delete_lines",
            |_, this, (wanted, reg): (LineSet, Option<String>)| {
                let name = Self::register(reg)?;
                let (document, editor, _) = this.cx.parts();
                let subs = &mut document.ok_or_else(no_document)?.subs;
                let picked = wanted.indices(subs.count())?;
                if let Some(name) = name {
                    let all = subs.lines();
                    editor.registers.set_lines(
                        name,
                        WriteKind::Delete,
                        picked.iter().map(|at| &all[at]),
                    );
                }
                match picked {
                    Picked::Range(first, last) => subs.delete_range(first, last),
                    Picked::List(indices) => subs.delete_indices(indices),
                }
                Ok(())
            },
        );
    }

    /// The methods that read or change the active document.
    /// The playhead, the video's frames and marks, and the settings.
    fn add_media_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut("position", |_, this, ()| {
            Ok(this.cx.editor_mut().services.media.position_ms())
        });
        methods.add_method_mut("playing", |_, this, ()| {
            let media = &this.cx.editor_mut().services.media;
            Ok(media.host().is_some() && !media.playback.paused())
        });
        methods.add_method_mut(
            "set_current",
            |_, this, (at, follow): (i64, Option<bool>)| {
                let (document, editor, _) = this.cx.parts();
                let document = document.ok_or_else(no_document)?;
                let subs = &mut document.subs;
                let at = Self::index(at, subs.count())?;
                if !follow.unwrap_or(true) {
                    editor.services.media.skip_next_follow();
                }
                subs.set_current(Some(at));
                Ok(())
            },
        );
        methods.add_method_mut("setting", |lua, this, name: String| {
            let value = this.cx.editor_mut().settings.get_by_name(&name);
            let value = value.map_err(|e| mlua::Error::runtime(e.to_string()))?;
            setting_value(lua, value)
        });
        methods.add_method_mut("set_setting", |_, this, (name, value): (String, Value)| {
            let raw = match value {
                Value::Boolean(on) => on.to_string(),
                Value::Integer(n) => n.to_string(),
                Value::Number(x) => x.to_string(),
                Value::String(text) => text.to_str()?.to_owned(),
                other => {
                    let message = format!(
                        "a setting is a boolean, number or string, not {}",
                        other.type_name()
                    );
                    return Err(mlua::Error::runtime(message));
                }
            };
            if name == "theme" && !theme_names().any(|known| known == raw) {
                return Err(mlua::Error::runtime(format!("Unknown theme: {raw}")));
            }
            this.cx
                .editor_mut()
                .settings
                .set_by_name(&name, &raw)
                .map(drop)
                .map_err(|e| mlua::Error::runtime(e.to_string()))
        });
        methods.add_method_mut("describe_setting", |lua, this, name: String| {
            let settings = &this.cx.editor_mut().settings;
            let (Ok(text), Ok(boolean), Ok(restart)) = (
                settings.format(&name),
                is_bool_setting(&name),
                needs_restart(&name),
            ) else {
                return Ok(Value::Nil);
            };
            let info = lua.create_table()?;
            info.set("text", text)?;
            info.set("boolean", boolean)?;
            info.set("restart", restart)?;
            let found = entry(&name).ok();
            info.set("doc", found.map_or_else(String::new, Entry::doc))?;
            info.set("state", found.is_some_and(Entry::is_state))?;
            info.set(
                "changed",
                settings.get_by_name(&name).ok() != Settings::default().get_by_name(&name).ok(),
            )?;
            Ok(Value::Table(info))
        });
        methods.add_method_mut("reset_setting", |_, this, name: String| {
            this.cx
                .editor_mut()
                .settings
                .reset_by_name(&name)
                .map(drop)
                .map_err(|e| mlua::Error::runtime(e.to_string()))
        });
        methods.add_method_mut("step_frames", |_, this, (ms, delta): (i64, i64)| {
            let frames = this.cx.editor_mut().services.media.frame_times();
            Ok(step_frames(frames, ms, delta))
        });
        methods.add_method_mut("nearest_frame", |_, this, ms: i64| {
            let frames = this.cx.editor_mut().services.media.frame_times();
            Ok(nearest_frame(frames, ms))
        });
        methods.add_method_mut("no_video", |_, this, ()| {
            Ok(no_video(&this.cx.editor_mut().services.media).to_string())
        });
        methods.add_method_mut("preview", |_, this, ms: i64| {
            preview_around(this.cx.editor_mut(), ms);
            Ok(())
        });
    }

    /// Finding lines by their times, and copying one.
    fn add_line_search_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut("lines_spanning", |_, this, ms: i64| {
            let (document, _, _) = this.cx.parts();
            let spanning = document.map(|document| {
                let lines = document.subs.lines();
                (0..lines.len())
                    .filter(|&at| lines[at].start_time_ms < ms && ms < lines[at].end_time_ms)
                    .map(|at| at + 1)
                    .collect::<Vec<_>>()
            });
            Ok(spanning.unwrap_or_default())
        });
        methods.add_method_mut("first_starting_after", |_, this, ms: i64| {
            let (document, _, _) = this.cx.parts();
            let at = document.and_then(|document| {
                document
                    .subs
                    .lines()
                    .iter()
                    .position(|line| line.start_time_ms > ms)
            });
            Ok(at.map(|at| at + 1))
        });
        methods.add_method_mut("snap_includes", |_, this, at: i64| {
            let (document, editor, _) = this.cx.parts();
            let document = document.ok_or_else(no_document)?;
            let at = Self::index(at, document.subs.count())?;
            let fail = |message: String| mlua::Error::external(Fail(message));
            if document.subs.line(at).extras().include.is_empty() {
                return Err(fail("Not a line that includes another file".to_owned()));
            }
            let cannot = |why: &str| fail(format!("Cannot snap: {why}"));
            let cuts = editor
                .services
                .cuts
                .as_deref_mut()
                .ok_or_else(|| cannot("no video backend"))?;
            let snapped = snap(
                cuts,
                &mut IncludeCache::new(),
                document,
                document.subs.line(at),
            );
            let snapped = snapped.map_err(|error| cannot(&error.to_string()))?;
            let text = format_snap(&snapped.snaps);
            if text != document.subs.line(at).extras().snap {
                document.subs.line_mut(at).extras_mut().snap = text;
            }
            Ok((snapped.on_cuts, snapped.snaps.len(), snapped.unmatched))
        });
        methods.add_method_mut("duplicate", |_, this, at: i64| {
            let subs = &mut this.document()?.subs;
            let at = Self::index(at, subs.count())?;
            let copy = subs.line(at).duplicate();
            subs.insert(at + 1, copy);
            Ok(())
        });
    }

    /// The karaoke boundary the pick keys work from.
    fn add_karaoke_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut("picked_boundary", |_, this, at: i64| {
            let subs = &this.document()?.subs;
            let at = Self::index(at, subs.count())?;
            let picked = this.cx.editor().karaoke_boundary;
            let line = this.document()?.subs.line(at);
            Ok(picked
                .filter(|(id, _)| *id == line.id)
                .map(|(_, boundary)| boundary + 1))
        });
        methods.add_method_mut("pick_boundary", |_, this, (at, boundary): (i64, i64)| {
            let subs = &this.document()?.subs;
            let at = Self::index(at, subs.count())?;
            let id = subs.line(at).id;
            let boundary = usize::try_from(boundary - 1)
                .map_err(|_| mlua::Error::runtime(format!("no boundary {boundary}")))?;
            this.cx.editor_mut().karaoke_boundary = Some((id, boundary));
            Ok(())
        });
    }

    /// Cutting a line into several and making several one.
    fn add_line_cut_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut("split_line", |_, this, (at, pieces): (i64, Vec<Table>)| {
            let subs = &mut this.document()?.subs;
            let at = Self::index(at, subs.count())?;
            let mut pieces = pieces.into_iter();
            let first = pieces
                .next()
                .ok_or_else(|| mlua::Error::runtime("a line needs at least one piece"))?;
            let line = subs.line(at);
            let tail = tail_fields(line);
            let mut rest = Vec::new();
            for piece in pieces {
                let mut copy = line.duplicate();
                copy.start_time_ms = piece.get("start_time")?;
                copy.end_time_ms = piece.get("end_time")?;
                copy.text = piece.get("text")?;
                copy.note.clear();
                if let Some(tail) = tail.clone() {
                    tail.apply_to(&mut copy);
                }
                rest.push(Arc::new(copy));
            }
            let line = subs.line_mut(at);
            line.start_time_ms = first.get("start_time")?;
            line.end_time_ms = first.get("end_time")?;
            line.text = first.get("text")?;
            subs.splice((at + 1)..=at, rest);
            Ok(())
        });
        methods.add_method_mut(
            "merge_lines",
            |_, this, (first, last, text, note, rows): (i64, i64, String, String, Option<bool>)| {
                let subs = &mut this.document()?.subs;
                let first = Self::index(first, subs.count())?;
                let last = Self::index(last, subs.count())?;
                if last < first {
                    return Err(mlua::Error::runtime("line `last` comes before `first`"));
                }
                let segment = || (first..=last).map(|index| subs.line(index));
                let contents = if rows.unwrap_or(false) {
                    merged_contents(segment(), join_rows)
                } else {
                    merged_contents(segment(), |parts: &[&str]| parts.concat())
                };
                let mut merged = subs.line(first).duplicate();
                merged.end_time_ms = subs.line(last).end_time_ms;
                merged.text = text;
                merged.note = note;
                arrange_keeping_text(&mut merged, contents);
                subs.splice(first..=last, [Arc::new(merged)]);
                Ok(())
            },
        );
    }

    /// The playhead: where it goes and what plays.
    fn add_playhead_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut(
            "mark",
            |_, this, (kind, ms, direction, steps): (String, i64, String, Option<usize>)| {
                let media = &this.cx.editor_mut().services.media;
                let found = match kind.as_str() {
                    "keyframe" => marks::<false>(media),
                    "scene" => marks::<true>(media),
                    other => {
                        let message =
                            format!("kind must be \"keyframe\" or \"scene\", not {other:?}");
                        return Err(mlua::Error::runtime(message));
                    }
                };
                let marks = match found {
                    Ok(marks) => marks,
                    Err(error) => return Ok((None, Some(error.to_string()))),
                };
                let further = steps.unwrap_or(1).saturating_sub(1);
                let at = match direction.as_str() {
                    "prev" => marks
                        .partition_point(|&mark| mark < ms)
                        .checked_sub(1)
                        .map(|nearest| nearest.saturating_sub(further)),
                    "next" => {
                        let nearest = marks.partition_point(|&mark| mark <= ms);
                        (nearest < marks.len())
                            .then(|| nearest.saturating_add(further).min(marks.len() - 1))
                    }
                    other => {
                        let message =
                            format!("direction must be \"prev\" or \"next\", not {other:?}");
                        return Err(mlua::Error::runtime(message));
                    }
                };
                Ok((at.and_then(|at| marks.get(at)).copied(), None))
            },
        );
        methods.add_method_mut("seek", |_, this, (ms, pause): (i64, Option<bool>)| {
            let media = &mut this.cx.editor_mut().services.media;
            Ok(media.seek(ms, pause.unwrap_or(false)))
        });
        methods.add_method_mut("line_at", |_, this, ms: i64| {
            let (document, _, _) = this.cx.parts();
            let Some(document) = document else {
                return Ok(None);
            };
            let lines = document.subs.lines();
            let showing = lines
                .iter()
                .position(|line| line.start_time_ms <= ms && ms < line.end_time_ms);
            let at = showing.or_else(|| {
                lines
                    .iter()
                    .enumerate()
                    .filter(|(_, line)| line.start_time_ms >= ms)
                    .min_by_key(|&(index, line)| (line.start_time_ms, index))
                    .map(|(index, _)| index)
            });
            Ok(at.map(|at| at + 1))
        });
        methods.add_method_mut("toggle_pause", |_, this, ()| {
            let media = &mut this.cx.editor_mut().services.media;
            let (playback, target) = media.playback_with_target();
            Ok(playback.toggle_pause(target))
        });
        methods.add_method_mut(
            "play_range",
            |_, this, (start, stop, restore): (i64, Option<i64>, Option<i64>)| {
                let media = &mut this.cx.editor_mut().services.media;
                let (playback, target) = media.playback_with_target();
                Ok(playback.play_range(target, start, stop, restore))
            },
        );
    }

    /// The range, the order of lines and their times.
    /// The visual selection, read and set.
    fn add_visual_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut("visual", |_, this, ()| {
            let selection = this.document()?.subs.selection.as_ref();
            Ok(selection.map_or((None, None), |selection| {
                let (first, last) = selection.normalized();
                (Some(first + 1), Some(last + 1))
            }))
        });
        methods.add_method_mut("swap_visual_ends", |_, this, ()| {
            let subs = &mut this.document()?.subs;
            if let Some(selection) = &mut subs.selection {
                selection.swap_ends();
                let active = selection.active;
                subs.set_current(Some(active));
            }
            Ok(())
        });
        methods.add_method_mut("toggle_current_selected", |_, this, ()| {
            this.document()?.subs.toggle_current_in_selection();
            Ok(())
        });
        methods.add_method_mut(
            "set_visual",
            |_, this, (first, last): (Option<i64>, Option<i64>)| {
                let selection = match (first, last) {
                    (Some(first), Some(last)) => {
                        let at = |line: i64| {
                            usize::try_from(line - 1)
                                .map_err(|_| mlua::Error::runtime(format!("no line {line}")))
                        };
                        Some(Selection::range(at(first)?, at(last)?))
                    }
                    _ => None,
                };
                this.document()?.subs.selection = selection;
                Ok(())
            },
        );
    }

    fn add_range_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut("range", |_, this, ()| {
            let range = this.document()?.subs.effective_range();
            Ok(range.map_or((None, None), |(first, last)| {
                (Some(first + 1), Some(last + 1))
            }))
        });
        methods.add_method_mut(
            "set_boundary",
            |_, this, (at, edge, ms): (i64, String, i64)| {
                let edge = match edge.as_str() {
                    "start" => Edge::Start,
                    "end" => Edge::End,
                    other => {
                        let message = format!("edge must be \"start\" or \"end\", not {other:?}");
                        return Err(mlua::Error::runtime(message));
                    }
                };
                let (document, editor, _) = this.cx.parts();
                let document = document.ok_or_else(no_document)?;
                let subs = &mut document.subs;
                let at = Self::index(at, subs.count())?;
                let frames = editor.services.media.frame_times();
                set_boundary(subs, at, edge, ms, editor.autoglue(), frames);
                Ok(())
            },
        );
        methods.add_method_mut(
            "move_lines",
            |_, this, (lines, direction): (Vec<i64>, i32)| {
                let subs = &mut this.document()?.subs;
                let len = subs.count();
                let lines = lines
                    .into_iter()
                    .map(|at| Self::index(at, len))
                    .collect::<mlua::Result<Vec<_>>>()?;
                if !matches!(direction, -1 | 1) {
                    let message = format!("direction must be -1 or 1, not {direction}");
                    return Err(mlua::Error::runtime(message));
                }
                Ok(subs.move_indices(lines, direction))
            },
        );
        methods.add_method_mut("permute", |_, this, (first, order): (i64, Vec<i64>)| {
            let subs = &mut this.document()?.subs;
            let start = Self::index(first, subs.count().max(1))?;
            let end = start + order.len();
            let mut seen = vec![false; order.len()];
            let taken = order
                .iter()
                .map(|&at| {
                    let slot = usize::try_from(at - 1)
                        .ok()
                        .and_then(|at| at.checked_sub(start))
                        .filter(|&slot| slot < order.len() && end <= subs.count())
                        .filter(|&slot| !std::mem::replace(&mut seen[slot], true));
                    slot.ok_or_else(|| {
                        let message = format!(
                            "order must name lines {first} to {} once each, not {at}",
                            first + i64::try_from(order.len()).unwrap_or(i64::MAX) - 1
                        );
                        mlua::Error::runtime(message)
                    })
                })
                .collect::<mlua::Result<Vec<_>>>()?;
            let old = subs.splice(start..end, []);
            subs.splice(
                start..start,
                taken.into_iter().map(|slot| Arc::clone(&old[slot])),
            );
            Ok(())
        });
        methods.add_method_mut("resolve_time", |_, this, (time, from): (Table, i64)| {
            let time = TimeArg {
                ms: time.get("ms")?,
                relative: time.get("relative")?,
                frames: time.get("frames")?,
            };
            let frames = this.cx.editor_mut().services.media.frame_times();
            Ok(match time.resolve(from, frames) {
                Ok(ms) => (Some(ms), None),
                Err(error) => (None, Some(error.to_string())),
            })
        });
    }

    fn add_document_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut("count", |_, this, ()| Ok(this.document()?.subs.count()));
        methods.add_method_mut("line", |_, this, at: i64| {
            let lines = this.document()?.subs.lines();
            Ok(usize::try_from(at - 1)
                .ok()
                .and_then(|at| lines.get(at))
                .map(|line| LineView(Arc::clone(line))))
        });
        methods.add_function("lines", |lua, this: mlua::AnyUserData| {
            let next: Function = lua.named_registry_value("moosub.next_line")?;
            Ok((next, this, 0))
        });
        methods.add_method_mut("find", |_, this, fields: Table| {
            let wanted = line::wanted(&fields).map_err(mlua::Error::runtime)?;
            let subs = &this.document()?.subs;
            Ok(subs
                .iter()
                .enumerate()
                .filter(|(_, l)| line::matches(l, &wanted))
                .map(|(at, _)| at + 1)
                .collect::<Vec<_>>())
        });
        methods.add_method_mut("current", |_, this, ()| {
            Ok(this.document()?.subs.current_sub().map(|at| at + 1))
        });
        methods.add_method_mut("selection", |_, this, ()| {
            let targets = this.document()?.subs.target_indices();
            Ok(targets.into_iter().map(|at| at + 1).collect::<Vec<_>>())
        });
        methods.add_method_mut("edit", |_, this, (at, fields): (i64, Table)| {
            let subs = &mut this.document()?.subs;
            let at = Self::index(at, subs.count())?;
            line::apply(subs.line_mut(at), &fields).map_err(mlua::Error::runtime)
        });
        methods.add_method_mut("insert", |_, this, (at, fields): (i64, Option<Table>)| {
            let document = this.document()?;
            // a new line shows what the document does, so that it can take
            // texts in its languages
            let view = document.view.clone();
            let subs = &mut document.subs;
            let at = Self::index(at, subs.count() + 1)?;
            let mut new = SubtitleLine {
                view,
                ..SubtitleLine::default()
            };
            if let Some(fields) = fields {
                line::apply(&mut new, &fields).map_err(mlua::Error::runtime)?;
            }
            subs.insert(at, new);
            Ok(())
        });
        methods.add_method_mut("new_line", |_, this, at: i64| {
            let subs = &mut this.document()?.subs;
            let at = Self::index(at, subs.count() + 1)?;
            subs.insert_line(at, None);
            Ok(())
        });
        methods.add_method_mut("remove", |_, this, (at, n): (i64, Option<i64>)| {
            let subs = &mut this.document()?.subs;
            let start = Self::index(at, subs.count())?;
            let n = usize::try_from(n.unwrap_or(1).max(1)).unwrap_or(usize::MAX);
            let last = start.saturating_add(n - 1).min(subs.count() - 1);
            subs.delete_range(start, last);
            Ok(())
        });
        methods.add_method_mut("info", |_, this, key: String| {
            Ok(this.document()?.script_info.get(&key).cloned())
        });
        methods.add_method_mut(
            "set_info",
            |_, this, (key, value): (String, Option<String>)| {
                let info = &mut this.document()?.script_info;
                match value {
                    Some(value) => {
                        info.insert(&key, value);
                    }
                    None => {
                        info.remove(&key);
                    }
                }
                Ok(())
            },
        );
        methods.add_method_mut("path", |_, this, ()| {
            Ok(this
                .document()?
                .source_path
                .as_deref()
                .map(|path| path.to_string_lossy().into_owned()))
        });
    }

    /// The methods that reach the editor: commands, flashes, modes, the
    /// player and the frontend.
    /// What the command reads of the text and the media.
    fn add_reading_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut("spots", |lua, this, kind: String| {
            let (document, editor, _) = this.cx.parts();
            let subs = &document.ok_or_else(no_document)?.subs;
            let found = spots_of(editor, subs, &kind)?;
            let list = lua.create_table()?;
            for (name, at) in found {
                let Some(row) = subs.iter().position(|line| line.id == at.line) else {
                    continue;
                };
                let spot = lua.create_table()?;
                spot.set("name", name.map(String::from))?;
                spot.set("line", row + 1)?;
                spot.set("column", at.column)?;
                spot.set("text", subs.line(row).text.as_str())?;
                list.raw_push(spot)?;
            }
            Ok(list)
        });
        methods.add_method_mut("problems", |lua, this, ()| {
            let (document, editor, _) = this.cx.parts();
            let document = document.ok_or_else(no_document)?;
            let language = checking_language(document);
            let environment = Environment::for_editor(document, &language, editor);
            let by_line = editor.services.problems.borrow_mut().line_problems(
                document.subs.lines(),
                0..document.subs.count(),
                &environment,
            );
            let list = lua.create_table()?;
            for (index, found) in by_line {
                for problem in found.iter() {
                    let row = lua.create_table()?;
                    row.set("line", index + 1)?;
                    row.set("first", problem.start + 1)?;
                    row.set("last", problem.end)?;
                    row.set("message", &*problem.message)?;
                    row.set("fix", problem.fix.as_deref())?;
                    list.raw_push(row)?;
                }
            }
            Ok(list)
        });
        methods.add_method_mut("soft_broken", |_, this, at: i64| {
            if this.soft.is_none() {
                let (document, editor, _) = this.cx.parts();
                let document = document.ok_or_else(no_document)?;
                this.soft = Some(
                    editor
                        .services
                        .measurer
                        .soft_broken_texts(document, &mut IncludeCache::new())
                        .unwrap_or_default(),
                );
            }
            let len = this.document()?.subs.count();
            let index = Self::index(at, len)?;
            Ok(this
                .soft
                .as_ref()
                .and_then(|soft| soft.get(&index))
                .cloned())
        });
        methods.add_method_mut("side_column", |_, this, ()| {
            Ok(this.document()?.view.as_ref().map(|view| view.1.clone()))
        });
        methods.add_method_mut("audio_path", |_, this, ()| {
            Ok(managers::audio_entry(this.document()?)
                .ok()
                .map(|entry| entry.resolved_path.clone()))
        });
        methods.add_method_mut("video_path", |_, this, ()| {
            Ok(managers::video_entry(this.document()?)
                .ok()
                .map(|entry| entry.resolved_path.clone()))
        });
        methods.add_method_mut("frame_times", |_, this, ()| {
            Ok(this.cx.editor_mut().services.media.frame_times().to_vec())
        });
        methods.add_method_mut("keyframes", |_, this, ()| {
            Ok(this.cx.editor_mut().services.media.keyframes().to_vec())
        });
        methods.add_method_mut("scene_cuts", |_, this, ()| {
            Ok(this.cx.editor_mut().services.media.scene_cuts().to_vec())
        });
    }

    fn add_view_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut("bindings", |lua, this, ()| {
            let mut bindings: Vec<UsedBinding> = this
                .cx
                .editor()
                .keymap
                .iter()
                .map(UsedBinding::of)
                .collect();
            bindings.sort_by(|a, b| (a.mode, &a.keys).cmp(&(b.mode, &b.keys)));
            bindings
                .iter()
                .map(|binding| key_binding_table(lua, binding))
                .collect::<mlua::Result<Vec<_>>>()
        });
        methods.add_method_mut("viewport", |_, this, ()| {
            let viewport = &this.cx.editor_mut().viewport;
            Ok((viewport.top + 1, viewport.height))
        });
        methods.add_method_mut("reopen_field_edit", |_, this, at: i64| {
            let at = Self::index(at, this.document()?.subs.count())?;
            reopen_field_edit(this.cx, at).map_err(|e| mlua::Error::external(Fail(e.to_string())))
        });
        methods.add_method_mut("enter_timing_once", |_, this, ()| {
            enter_timing_once(this.cx).map_err(|e| mlua::Error::external(Fail(e.to_string())))
        });
        methods.add_method_mut("set_viewport_top", |_, this, top: i64| {
            let top = usize::try_from(top)
                .ok()
                .and_then(|top| top.checked_sub(1))
                .ok_or_else(|| mlua::Error::runtime(format!("top must be 1 or more, not {top}")))?;
            this.cx.editor_mut().set_viewport_top(top);
            Ok(())
        });
        methods.add_method_mut("resize_pane", |_, this, (split, steps): (String, i64)| {
            let requested = &mut this.cx.editor_mut().pane_resize_requested;
            let pending = match split.as_str() {
                "media" => &mut requested.media,
                "video" => &mut requested.video,
                _ => {
                    return Err(mlua::Error::runtime(format!(
                        "resize_pane: no split {split:?}; media or video"
                    )));
                }
            };
            *pending = pending.saturating_add(steps);
            Ok(())
        });
    }

    fn add_editor_methods<M: CxMethods>(methods: &mut M) {
        methods.add_method_mut(
            "run",
            |_, this, (name, words): (String, Variadic<String>)| {
                this.run_command(&name, None, &words)
            },
        );
        methods.add_method_mut(
            "run_counted",
            |_, this, (count, name, words): (Option<u32>, String, Variadic<String>)| {
                this.run_command(&name, count, &words)
            },
        );
        methods.add_method_mut("flash", |_, this, message: String| {
            this.cx.editor_mut().flash(message);
            Ok(())
        });
        methods.add_method_mut("clear_flash", |_, this, ()| {
            this.cx.editor_mut().clear_flash();
            Ok(())
        });
        methods.add_method_mut(
            "show_list",
            |_, this, (title, rows): (String, Vec<String>)| {
                this.cx
                    .editor_mut()
                    .enter_overlay_mode(Overlay::new(title, rows));
                Ok(())
            },
        );
        methods.add_method_mut("style", |lua, this, name: String| {
            if this.styles.is_none() {
                let styles = IncludeCache::new().styles_in_effect(this.document()?);
                this.styles = Some(styles);
            }
            let styles = this.styles.as_deref().unwrap_or_default();
            styles
                .iter()
                .find(|style| style.name == name)
                .map_or(Ok(Value::Nil), |style| style_table(lua, style))
        });
        methods.add_method_mut("style_names", |lua, this, ()| {
            let styles = &this.document()?.styles;
            lua.create_sequence_from(styles.iter().map(|style| style.name.as_str()))
        });
        methods.add_method_mut("mode", |_, this, ()| {
            Ok(match this.cx.editor_mut().modal.mode {
                VimMode::Normal => "normal",
                VimMode::Timing => "timing",
                VimMode::Visual => "visual",
                VimMode::OpPending => "op_pending",
                VimMode::CommandLine => "command_line",
                VimMode::TextNormal => "text_normal",
                VimMode::TextInsert => "text_insert",
                VimMode::TextVisual => "text_visual",
                VimMode::Overlay => "overlay",
            })
        });
        methods.add_method_mut("normal_mode", |_, this, ()| {
            this.cx.editor_mut().set_mode(VimMode::Normal);
            Ok(())
        });
        methods.add_method_mut("playback", |lua, this, ()| {
            let (playback, _) = this.cx.editor_mut().services.media.playback_with_target();
            let table = lua.create_table()?;
            table.set("speed", playback.speed())?;
            table.set("volume", playback.volume())?;
            table.set("muted", playback.muted())?;
            Ok(table)
        });
        methods.add_method_mut("set_playback", |_, this, fields: Table| {
            let speed: Option<f64> = fields.get("speed")?;
            let volume: Option<i64> = fields.get("volume")?;
            let muted: Option<bool> = fields.get("muted")?;
            let media = &mut this.cx.editor_mut().services.media;
            if let Some(speed) = speed {
                let (playback, target) = media.playback_with_target();
                playback.set_speed(target, speed);
            }
            if let Some(volume) = volume {
                let (playback, target) = media.playback_with_target();
                playback.set_volume(target, volume);
            }
            if let Some(muted) = muted {
                let (playback, target) = media.playback_with_target();
                playback.set_muted(target, muted);
            }
            Ok(())
        });
        methods.add_method_mut("fit_video", |_, this, ()| {
            this.cx.editor_mut().fit_video_requested = true;
            Ok(())
        });
        methods.add_method_mut("toggle_fullscreen", |_, this, ()| {
            this.cx.editor_mut().fullscreen_toggle_requested = true;
            Ok(())
        });
    }
}
