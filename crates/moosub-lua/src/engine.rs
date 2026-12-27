//! The Lua state document scripts run in, and what they may call.
//!
//! Each version of a document's scripts loads once, into a namespace of
//! its own (a table standing for its globals), kept by the source's
//! digest: calling a function again finds it there, compiled. The
//! namespace sees a sandbox, not the state's globals: `string`, `table`,
//! `math`, `utf8`, `coroutine`, `os.clock`, `os.time`, `os.date`,
//! `os.difftime`, the base functions that can't reach outside (no
//! `load`, `dofile`, `require`, `print`, `collectgarbage`), and the
//! `moosub` helpers: `split_tags`, `tag_args`, `without_tags` and
//! `shift_times`. Python's scripts could import anything; a .bsub comes
//! from someone else, so here they get no `io` and no `os.execute`.
//!
//! A call that runs past its time limit (30 s, as Python's warning) is
//! stopped with an error, where Python only warned: an export would
//! otherwise wait for ever. The error is sticky: `pcall`, `xpcall` and
//! `coroutine.resume` raise it again, so a script can't catch it and
//! carry on; `coroutine.close`, which catches a `__close`'s error, does
//! too. A finalizer runs with Lua's hooks off, where no limit could stop
//! it, so `setmetatable` refuses a metatable with a `__gc`. What the
//! limit can't stop is one long call into C, as a `find` that backtracks
//! for minutes: the clock is only read between instructions. The state's memory is capped at [`MEMORY_LIMIT`], so a
//! `("x"):rep(2^34)` fails rather than bring in the OOM killer.
//! `getmetatable` sees tables' metatables only: the string metatable is
//! the state's, shared by every document's scripts, and so are the
//! userdata ones.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{Function, HookTriggers, IntoLuaMulti, Lua, Result, Table, Value, Variadic, VmState};
use moosub_core::scripting::{self, Call, Literal};

use crate::api::{self, Group, InstallCx, lua_api};

/// How long a script may run, as Python's `SLOW_CALL_SECONDS`.
pub const TIME_LIMIT: Duration = Duration::from_secs(30);
/// What the Lua state may allocate, every namespace in it included.
pub(crate) const MEMORY_LIMIT: usize = 512 * 1024 * 1024;
/// Instructions between two looks at the clock.
const HOOK_EVERY: u32 = 10_000;
/// Namespaces kept: one per version of the scripts an edit made.
pub(crate) const KEPT: usize = 16;

/// The base functions a script gets as they are.
pub(crate) const BASE: &[&str] = &[
    "assert", "error", "ipairs", "next", "pairs", "rawequal", "rawlen", "select", "tonumber",
    "tostring", "type",
];
/// The libraries a script gets a copy of.
pub(crate) const LIBRARIES: &[&str] = &["string", "table", "math", "utf8", "coroutine"];
/// What a script's `os` keeps.
pub(crate) const OS: &[&str] = &["clock", "time", "date", "difftime"];
/// The base functions a script gets wrapped by [`GUARDS`].
pub(crate) const GUARDED: &[&str] = &["pcall", "xpcall", "getmetatable", "setmetatable"];

pub struct Engine {
    lua: Lua,
    namespaces: HashMap<String, std::result::Result<Table, String>>,
    /// When the running call times out, and after how long.
    deadline: Rc<Cell<Option<(Instant, Duration)>>>,
    /// The limit the running call ran past, until the outermost call
    /// returns.
    expired: Rc<Cell<Option<Duration>>>,
    /// `pcall`, `xpcall`, `getmetatable`, `setmetatable` and the
    /// coroutine ones for the sandbox.
    guards: Table,
    limit: Duration,
    loads: usize,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("namespaces", &self.namespaces.len())
            .field("loads", &self.loads)
            .finish_non_exhaustive()
    }
}

impl Engine {
    pub fn new() -> Self {
        let lua = Lua::new();
        let deadline: Rc<Cell<Option<(Instant, Duration)>>> = Rc::default();
        let expired: Rc<Cell<Option<Duration>>> = Rc::default();
        let watched = Rc::clone(&deadline);
        let marked = Rc::clone(&expired);
        lua.set_global_hook(
            HookTriggers::new().every_nth_instruction(HOOK_EVERY),
            move |_, _| match watched.get() {
                Some((at, limit)) if Instant::now() >= at => {
                    marked.set(Some(limit));
                    Err(mlua::Error::runtime(timeout(limit)))
                }
                _ => Ok(VmState::Continue),
            },
        )
        .expect("the main state takes a hook");
        lua.set_memory_limit(MEMORY_LIMIT)
            .expect("a vendored state takes a memory limit");
        let guards = guards(&lua, &expired).expect("the guards load");
        lua.set_app_data(Clock {
            deadline: Rc::clone(&deadline),
            expired: Rc::clone(&expired),
        });
        Self {
            lua,
            namespaces: HashMap::new(),
            deadline,
            expired,
            guards,
            limit: TIME_LIMIT,
            loads: 0,
        }
    }

    pub fn lua(&self) -> &Lua {
        &self.lua
    }

    /// Times out calls after `limit` (tests use a short one).
    pub fn set_time_limit(&mut self, limit: Duration) {
        self.limit = limit;
    }

    /// How many times scripts were compiled.
    pub fn loads(&self) -> usize {
        self.loads
    }

    /// The namespace `source` (by `digest`) loads into, loading it once.
    pub fn namespace(&mut self, digest: &str, source: &str) -> std::result::Result<Table, String> {
        if let Some(namespace) = self.namespaces.get(digest) {
            return namespace.clone();
        }
        if self.namespaces.len() >= KEPT {
            self.namespaces.clear();
        }
        self.loads += 1;
        let loaded = self
            .sandbox()
            .and_then(|env| {
                let chunk = self
                    .lua
                    .load(source)
                    .set_name("=scripts")
                    .set_environment(env.clone());
                self.timed(|| chunk.exec())?;
                Ok(env)
            })
            .map_err(|error| format!("scripts don't load: {}", message(&error)));
        self.namespaces.insert(digest.to_owned(), loaded.clone());
        loaded
    }

    /// Runs `f` under the time limit.
    pub fn timed<R>(&self, f: impl FnOnce() -> Result<R>) -> Result<R> {
        let outer = self.deadline.get();
        let ours = (Instant::now() + self.limit, self.limit);
        self.deadline
            .set(Some(outer.map_or(ours, |outer| outer.min(ours))));
        if outer.is_none() {
            self.expired.set(None);
        }
        let result = f();
        self.deadline.set(outer);
        result
    }

    /// Calls `function` under the time limit.
    pub fn call(&self, function: &Function, args: impl IntoLuaMulti) -> Result<Value> {
        self.timed(|| function.call(args))
    }

    /// A fresh table of what scripts may use.
    pub(crate) fn sandbox(&self) -> Result<Table> {
        let lua = &self.lua;
        let globals = lua.globals();
        let env = lua.create_table()?;
        for name in BASE {
            env.set(*name, globals.get::<Value>(*name)?)?;
        }
        // copies, so a script changing `string.upper` changes its own
        for name in LIBRARIES {
            let library: Table = globals.get(*name)?;
            let copy = lua.create_table()?;
            for pair in library.pairs::<Value, Value>() {
                let (key, value) = pair?;
                copy.set(key, value)?;
            }
            env.set(*name, copy)?;
        }
        for pair in self.guards.pairs::<String, Value>() {
            let (name, guard) = pair?;
            if matches!(name.as_str(), "resume" | "close") {
                env.get::<Table>("coroutine")?.set(name, guard)?;
            } else {
                env.set(name, guard)?;
            }
        }
        let os: Table = globals.get("os")?;
        let safe_os = lua.create_table()?;
        for name in OS {
            safe_os.set(*name, os.get::<Value>(*name)?)?;
        }
        env.set("os", safe_os)?;
        let unpack: Value = globals.get::<Table>("table")?.get("unpack")?;
        env.set("unpack", unpack)?;
        env.set("moosub", api::moosub_table(lua, &InstallCx::SCRIPT)?)?;
        Ok(env)
    }
}

/// The running call's deadline, for natives that work long enough to
/// check it themselves: the hook only fires between Lua instructions.
struct Clock {
    deadline: Rc<Cell<Option<(Instant, Duration)>>>,
    expired: Rc<Cell<Option<Duration>>>,
}

/// An error once the running call is past its time limit, marked as the
/// hook marks it; for natives to call between frames.
pub(crate) fn check_clock(lua: &Lua) -> Result<()> {
    let Some(clock) = lua.app_data_ref::<Clock>() else {
        return Ok(());
    };
    match clock.deadline.get() {
        Some((at, limit)) if Instant::now() >= at => {
            clock.expired.set(Some(limit));
            Err(mlua::Error::runtime(timeout(limit)))
        }
        _ => Ok(()),
    }
}

/// When the running call's time is up, if it has a limit.
pub(crate) fn clock_deadline(lua: &Lua) -> Option<Instant> {
    lua.app_data_ref::<Clock>()?
        .deadline
        .get()
        .map(|(at, _)| at)
}

fn timeout(limit: Duration) -> String {
    format!("still running after {} s", limit.as_secs_f64())
}

/// Wrappers that raise the time limit's error again once it fired, a
/// `getmetatable` that shows no string's or userdata's metatable, and a
/// `setmetatable` that takes no `__gc`.
fn guards(lua: &Lua, expired: &Rc<Cell<Option<Duration>>>) -> Result<Table> {
    let expired = Rc::clone(expired);
    let check = lua.create_function(move |_, ()| Ok(expired.get().map(timeout)))?;
    let globals = lua.globals();
    let coroutine: Table = globals.get("coroutine")?;
    let table: Table = globals.get("table")?;
    lua.load(GUARDS).set_name("=guards").call((
        check,
        globals.get::<Function>("pcall")?,
        globals.get::<Function>("xpcall")?,
        coroutine.get::<Function>("resume")?,
        coroutine.get::<Function>("close")?,
        globals.get::<Function>("getmetatable")?,
        globals.get::<Function>("setmetatable")?,
        globals.get::<Function>("rawget")?,
        table.get::<Function>("pack")?,
        table.get::<Function>("unpack")?,
    ))
}

const GUARDS: &str = r#"
local expired, pcall, xpcall, resume, close, getmetatable, setmetatable, rawget, pack, unpack = ...
local function after(results)
  local timeout = expired()
  if timeout then error(timeout, 0) end
  return unpack(results, 1, results.n)
end
return {
  pcall = function(...) return after(pack(pcall(...))) end,
  xpcall = function(...) return after(pack(xpcall(...))) end,
  resume = function(...) return after(pack(resume(...))) end,
  close = function(...) return after(pack(close(...))) end,
  getmetatable = function(value)
    if type(value) == "table" then return getmetatable(value) end
    return nil
  end,
  setmetatable = function(value, meta)
    if type(meta) == "table" and rawget(meta, "__gc") ~= nil then
      error("setmetatable: scripts can't have finalizers (__gc)", 2)
    end
    return setmetatable(value, meta)
  end,
}
"#;

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// The tag helpers, in `moosub` for scripts and plugins alike (core's
/// `scripting` helpers).
pub(crate) const TAG_HELPERS: Group = Group {
    title: "Tag helpers",
    module: "moosub",
    doc: "Functions on a line's leading override block, the `{...}` at the \
          start of its text, for scripts and plugins alike. They read and \
          write the block's contents as a string, without the braces.",
    aliases: &[],
    fields: &[],
    classes: &[],
    functions: lua_api! {
        /// Splits a text into its leading override block's contents and the
        /// text after the block.
        ///
        /// Only a block at the very start counts: in `Hi {\i1}there` there
        /// is none, and the whole text is the rest. Only the first block is
        /// split off; a second one right after it stays in the rest.
        fn "moosub.split_tags"(
            /// The text to split, usually `line.text`.
            text: "string",
        ) -> (
            /// The contents of the leading `{...}`, without the braces; `""`
            /// when the text doesn't start with one.
            tags: "string",
            /// The text after the block; all of `text` when there is none.
            rest: "string",
        )
        errors "When `text` is neither a string nor a number (a number \
               is taken as its decimal text)."
        example r#"local tags, rest = moosub.split_tags("{\\pos(320,40)\\blur3}Hi")
    -- tags == "\\pos(320,40)\\blur3", rest == "Hi""#
        scope Both since 1
        = |lua, _| {
            let split = lua.create_function(|_, text: mlua::String| {
                let text = text.to_str()?;
                let (tags, rest) = scripting::split_tags(&text);
                Ok((tags.to_owned(), rest.to_owned()))
            })?;
            Ok(Value::Function(split))
        };

        /// The arguments of the last `\name` tag in an override block.
        ///
        /// A tag with parentheses gives its comma-separated arguments,
        /// trimmed: `{"320", "40"}` for `\pos(320,40)`. A tag without them
        /// gives its value as the one argument: `{"8"}` for `\an8`,
        /// `{"Arial"}` for `\fnArial`. The arguments stay strings; convert
        /// them with `tonumber`. When the tag appears more than once, the
        /// last one wins, as it does in libass.
        fn "moosub.tag_args"(
            /// An override block's contents, as `moosub.split_tags` returns
            /// them.
            tags: "string",
            /// The tag's name without the backslash: `"pos"`, `"an"`, `"1c"`.
            name: "string",
        ) -> (
            /// The arguments, from 1; nil when the tag isn't there.
            args: "string[]?",
        )
        errors "When `tags` or `name` is neither a string nor a number."
        example r#"local tags = moosub.split_tags(line.text)
local pos = moosub.tag_args(tags, "pos")
if pos then
  local x, y = tonumber(pos[1]), tonumber(pos[2])
end"#
        scope Both since 1
        = |lua, _| {
            let args = lua.create_function(|lua, (tags, name): (mlua::String, mlua::String)| {
                let tags = tags.to_str()?;
                match scripting::tag_args(&tags, &name.to_str()?) {
                    Some(args) => lua.create_sequence_from(args).map(Value::Table),
                    None => Ok(Value::Nil),
                }
            })?;
            Ok(Value::Function(args))
        };

        /// An override block's contents without every tag of the given
        /// names.
        ///
        /// Each name drops all of its tags, with their arguments:
        /// `moosub.without_tags("\\pos(1,2)\\blur3", "pos")` is `"\\blur3"`.
        /// Names that aren't there are ignored.
        fn "moosub.without_tags"(
            /// An override block's contents.
            tags: "string",
            /// The names of the tags to drop, without the backslash.
            vararg: "string",
        ) -> (
            /// What is left of `tags`.
            tags: "string",
        )
        errors "When `tags` or a name is neither a string nor a number."
        example r#"local tags, rest = moosub.split_tags(line.text)
-- the same line, moved by the caller: drop its own position
local text = "{" .. moosub.without_tags(tags, "pos", "move") .. "}" .. rest"#
        scope Both since 1
        = |lua, _| {
            let without = lua.create_function(
                |_, (tags, names): (mlua::String, Variadic<String>)| {
                    let names: Vec<&str> = names.iter().map(String::as_str).collect();
                    Ok(scripting::without_tags(&tags.to_str()?, &names).into_owned())
                },
            )?;
            Ok(Value::Function(without))
        };

        /// An override block's contents fixed for an event cut out of the
        /// line, starting `offset` ms after the line's start.
        ///
        /// A script that splits a line into several events in time (one
        /// per frame, say) needs each piece's tags to pick up where the
        /// line was at that moment. `\t` times move back by `offset`: a
        /// transform already over becomes its end state, and one under
        /// way keeps a start before the event, which libass follows. A
        /// `\fad` becomes the `\fade` that keeps the line's fade at that
        /// point.
        fn "moosub.shift_times"(
            /// An override block's contents.
            tags: "string",
            /// Where the event starts, in ms after the line's start.
            offset: "integer",
            /// The whole line's duration, in ms.
            duration: "integer",
        ) -> (
            /// The tags for the event.
            tags: "string",
        )
        errors "When `offset` or `duration` isn't an integer (a float such \
                as `1.5` is refused too)."
        example r#"local tags, rest = moosub.split_tags(line.text)
local length = line.end_time - line.start_time
local events = {}
for offset = 0, length - 1, 1000 do
  events[#events + 1] = {
    text = "{" .. moosub.shift_times(tags, offset, length) .. "}" .. rest,
    start_time = line.start_time + offset,
    end_time = math.min(line.start_time + offset + 1000, line.end_time),
  }
end
return events"#
        scope Both since 1
        = |lua, _| {
            let shift = lua.create_function(
                |_, (tags, offset, duration): (mlua::String, i64, i64)| {
                    Ok(scripting::shift_times(&tags.to_str()?, offset, duration))
                },
            )?;
            Ok(Value::Function(shift))
        };
    },
};

/// A postprocess call's arguments, as the one table a function gets:
/// positional ones from 1, named ones by name.
pub(crate) fn arguments(lua: &Lua, call: &Call) -> Result<Table> {
    let table = lua.create_table_with_capacity(call.args.len(), call.kwargs.len())?;
    for argument in &call.args {
        table.push(literal(lua, argument)?)?;
    }
    for (name, value) in &call.kwargs {
        table.set(name.as_str(), literal(lua, value)?)?;
    }
    Ok(table)
}

fn literal(lua: &Lua, value: &Literal) -> Result<Value> {
    Ok(match value {
        Literal::None => Value::Nil,
        Literal::Bool(flag) => Value::Boolean(*flag),
        Literal::Int(number) => Value::Integer(*number),
        Literal::Float(number) => Value::Number(*number),
        Literal::Str(text) => Value::String(lua.create_string(text)?),
        Literal::List(items) => {
            let table = lua.create_table_with_capacity(items.len(), 0)?;
            for item in items {
                table.push(literal(lua, item)?)?;
            }
            Value::Table(table)
        }
    })
}

/// An error as a user reads it: the message, without Lua's traceback.
pub(crate) fn message(error: &mlua::Error) -> String {
    match error {
        mlua::Error::CallbackError { cause, .. } => message(cause),
        mlua::Error::RuntimeError(text) | mlua::Error::SyntaxError { message: text, .. } => text
            .split_once("\nstack traceback:")
            .map_or(text.as_str(), |(message, _)| message)
            .to_owned(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guarded_globals_are_the_guards() {
        let engine = Engine::default();
        let mut guarded: Vec<String> = engine
            .guards
            .pairs::<String, Value>()
            .map(|pair| pair.unwrap().0)
            .filter(|name| !matches!(name.as_str(), "resume" | "close"))
            .collect();
        guarded.sort();
        let mut documented: Vec<&str> = GUARDED.to_vec();
        documented.sort_unstable();
        assert_eq!(guarded, documented);
        assert!(BASE.iter().all(|name| !GUARDED.contains(name)));
    }
}
