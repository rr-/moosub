//! The Lua state document scripts run in, and what they may call.
//!
//! Each version of a document's scripts loads once, into a namespace of
//! its own (a table standing for its globals), kept by the source's
//! digest: calling a function again finds it there, compiled. The
//! namespace sees a sandbox, not the state's globals: `string`, `table`,
//! `math`, `utf8`, `coroutine`, `os.clock`, `os.time`, `os.date`,
//! `os.difftime`, the base functions that can't reach outside (no
//! `load`, `dofile`, `require`, `print`, `collectgarbage`), and the
//! `visub` helpers: `split_tags`, `tag_args`, `without_tags` and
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
use visub_core::scripting::{self, Call, Literal};

/// How long a script may run, as Python's `SLOW_CALL_SECONDS`.
pub const TIME_LIMIT: Duration = Duration::from_secs(30);
/// What the Lua state may allocate, every namespace in it included.
pub(crate) const MEMORY_LIMIT: usize = 512 * 1024 * 1024;
/// Instructions between two looks at the clock.
const HOOK_EVERY: u32 = 10_000;
/// Namespaces kept: one per version of the scripts an edit made.
pub(crate) const KEPT: usize = 16;

const BASE: &[&str] = &[
    "assert",
    "error",
    "ipairs",
    "next",
    "pairs",
    "rawequal",
    "rawlen",
    "select",
    "setmetatable",
    "tonumber",
    "tostring",
    "type",
];
const LIBRARIES: &[&str] = &["string", "table", "math", "utf8", "coroutine"];
const OS: &[&str] = &["clock", "time", "date", "difftime"];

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
    fn sandbox(&self) -> Result<Table> {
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
        env.set("visub", helpers(lua)?)?;
        Ok(env)
    }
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

/// The `visub` table of tag helpers (core's `scripting` helpers).
pub(crate) fn helpers(lua: &Lua) -> Result<Table> {
    let table = lua.create_table()?;
    table.set(
        "split_tags",
        lua.create_function(|_, text: mlua::String| {
            let text = text.to_str()?;
            let (tags, rest) = scripting::split_tags(&text);
            Ok((tags.to_owned(), rest.to_owned()))
        })?,
    )?;
    table.set(
        "tag_args",
        lua.create_function(|lua, (tags, name): (mlua::String, mlua::String)| {
            let tags = tags.to_str()?;
            match scripting::tag_args(&tags, &name.to_str()?) {
                Some(args) => lua.create_sequence_from(args).map(Value::Table),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    table.set(
        "without_tags",
        lua.create_function(|_, (tags, names): (mlua::String, Variadic<String>)| {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            Ok(scripting::without_tags(&tags.to_str()?, &names).into_owned())
        })?,
    )?;
    table.set(
        "shift_times",
        lua.create_function(|_, (tags, offset, duration): (mlua::String, i64, i64)| {
            Ok(scripting::shift_times(&tags.to_str()?, offset, duration))
        })?,
    )?;
    Ok(table)
}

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
