//! Port of `bubblesub2/plugins.py` and `bubblesub2/api.py`: the user's Lua
//! plugins and what they may call.
//!
//! A plugin is `<config>/plugins/<name>.lua` or `<name>/init.lua` (a
//! link to one is fine); entries starting with `.` or `_` are skipped. A
//! plugin that fails to load is reported as `<name>: <error>` and the
//! others still load. Plugins are the user's own code, as Python's were,
//! so they get the whole standard library (`io`, `os`), each in its own
//! globals over the shared ones. A package plugin's `require` looks in
//! its own directory first, with modules of its own: two plugins can
//! each have a `util.lua`. What isn't there comes from Lua's `require`.
//!
//! The API is one table, `visub`:
//!
//! - `visub.command{name =, run =, aliases =, description =, range =}`
//!   registers an ex command; `run(cx, args)` gets the words after it
//!   (`args[1]`..., `args.count` the count given, if any). It runs as one
//!   undo step: a Lua error undoes nothing it did so far, and shows as
//!   `Error: <message>`, as Python showed an exception.
//! - `visub.fail(message)` stops a command with `message` shown as it
//!   is, as Python's `CommandError`; so does a failing `cx:run`.
//! - `visub.lint(function(context) ... end)` adds a line checker, given
//!   what a document's own `lint` is. One that fails finds nothing, and
//!   says why once, in [`Plugins::take_failures`].
//! - `visub.config_dir`, and the tag helpers scripts get.
//!
//! `cx`, a command's handle on the editor, lives for its `run` only:
//! `cx:count()`, `cx:line(i)` (a line view, from 1), `cx:lines()` (for
//! `i, line in ...`), `cx:current()`, `cx:selection()`, `cx:edit(i,
//! fields)`, `cx:insert(i, fields)`, `cx:remove(i[, n])`, `cx:info(key)`,
//! `cx:set_info(key, value)`, `cx:path()`, `cx:run(name, ...)` and
//! `cx:flash(message)`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mlua::{Function, Lua, Table, UserData, UserDataMethods, Value, Variadic};
use visub_core::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec,
};
use visub_core::document::Document;
use visub_core::document::subtitle::SubtitleLine;

use crate::engine::{self, helpers};
use crate::line::{self, LineView};
use crate::runner::{LintContext, LintInput, LintProblem, problems};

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

/// Failures told, before they're forgotten all at once.
const FAILURES_KEPT: usize = 256;

/// The plugins loaded, and what failed to.
#[derive(Debug)]
pub struct Plugins {
    lua: Lua,
    checkers: Vec<Function>,
    errors: Vec<String>,
    failures: Vec<String>,
    told: HashSet<String>,
}

/// What `visub.command` and `visub.lint` gathered while a plugin loaded.
#[derive(Default)]
struct Gathered {
    commands: Vec<(Spec, Function)>,
    checkers: Vec<Function>,
}

impl Plugins {
    /// Loads every plugin in `dir` (none when it doesn't exist),
    /// registering their commands in `registry`.
    pub fn load(dir: &Path, config_dir: &Path, registry: &mut Registry) -> Self {
        let lua = Lua::new();
        let mut plugins = Self {
            lua,
            checkers: Vec::new(),
            errors: Vec::new(),
            failures: Vec::new(),
            told: HashSet::new(),
        };
        if let Err(error) = plugins.install(config_dir) {
            plugins
                .errors
                .push(format!("plugins: {}", engine::message(&error)));
            return plugins;
        }
        for (name, path) in entries(dir) {
            if let Err(error) = plugins.load_one(&path, registry) {
                plugins.errors.push(format!("{name}: {error}"));
            }
        }
        plugins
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
        let lua = &self.lua;
        let mut found = Vec::new();
        let mut failed = Vec::new();
        let checked = lua.scope(|scope| {
            let context = LintContext::new(lua, scope, document)?;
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

    fn install(&self, config_dir: &Path) -> mlua::Result<()> {
        let lua = &self.lua;
        lua.set_app_data(Gathered::default());
        let api = helpers(lua)?;
        api.set("config_dir", config_dir.to_string_lossy().as_ref())?;
        api.set(
            "command",
            lua.create_function(|lua, spec: Table| {
                let name: String = spec.get("name")?;
                let run: Function = spec.get("run")?;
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
                let mut gathered = lua.app_data_mut::<Gathered>().expect("installed");
                gathered.commands.push((command, run));
                Ok(())
            })?,
        )?;
        api.set(
            "fail",
            lua.create_function(|_, message: String| {
                Err::<(), _>(mlua::Error::external(Fail(message)))
            })?,
        )?;
        api.set(
            "lint",
            lua.create_function(|lua, checker: Function| {
                lua.app_data_mut::<Gathered>()
                    .expect("installed")
                    .checkers
                    .push(checker);
                Ok(())
            })?,
        )?;
        lua.globals().set("visub", api)?;
        let next: Function = lua.load(NEXT_LINE).set_name("=visub").eval()?;
        lua.set_named_registry_value("visub.next_line", next)?;
        let require: Function = lua.load(REQUIRE).set_name("=visub").eval()?;
        lua.set_named_registry_value("visub.require", require)?;
        Ok(())
    }

    fn load_one(&mut self, path: &Path, registry: &mut Registry) -> Result<(), String> {
        let lua = &self.lua;
        let source = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let load = || -> mlua::Result<()> {
            let env = lua.create_table()?;
            let meta = lua.create_table()?;
            meta.set("__index", lua.globals())?;
            env.set_metatable(Some(meta))?;
            if path.ends_with("init.lua")
                && let Some(dir) = path.parent()
            {
                let require: Function = lua.named_registry_value("visub.require")?;
                let own: Function = require.call((dir.to_string_lossy().as_ref(), &env))?;
                env.set("require", own)?;
            }
            let name = format!("@{}", path.display());
            lua.load(&source).set_name(name).set_environment(env).exec()
        };
        let loaded = load();
        let gathered = std::mem::take(&mut *lua.app_data_mut::<Gathered>().expect("installed"));
        loaded.map_err(|e| engine::message(&e))?;
        for (spec, run) in gathered.commands {
            let name = spec.name.to_string();
            registry
                .register(
                    spec,
                    Handler::edit(LuaCommand {
                        lua: lua.clone(),
                        run,
                    }),
                )
                .map_err(|e| format!("command {name}: {e}"))?;
        }
        self.checkers.extend(gathered.checkers);
        Ok(())
    }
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

/// A plugin's command: an edit, so whatever it does is one undo step.
struct LuaCommand {
    lua: Lua,
    run: Function,
}

impl ParseArgs for LuaCommand {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, String> {
        Ok(argv)
    }
}

impl Edit for LuaCommand {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, argv: Argv<'_>) -> CommandResult {
        let lua = &self.lua;
        let ran = lua.scope(|scope| {
            let arguments = lua.create_sequence_from(argv.iter())?;
            if let Some(count) = count {
                arguments.set("count", count)?;
            }
            let handle = scope.create_userdata(LuaCx { cx })?;
            self.run.call::<()>((handle, arguments))
        });
        ran.map_err(|e| CommandError::Failed(failure(&e)))
    }
}

/// What a plugin wants the user to read as it is: `visub.fail`'s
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
fn failure(error: &mlua::Error) -> String {
    fn told(error: &mlua::Error) -> Option<&str> {
        match error {
            mlua::Error::CallbackError { cause, .. } => told(cause),
            other => other.downcast_ref::<Fail>().map(|fail| fail.0.as_str()),
        }
    }
    told(error).map_or_else(
        || format!("Error: {}", engine::message(error)),
        str::to_owned,
    )
}

/// `cx` in a plugin's command.
struct LuaCx<'c, 'a> {
    cx: &'c mut Cx<'a>,
}

impl LuaCx<'_, '_> {
    fn document(&mut self) -> mlua::Result<&mut Document> {
        self.cx
            .document()
            .map_err(|e| mlua::Error::runtime(e.to_string()))
    }

    /// The 0-based index of line `at` (from 1), checked against `len`.
    fn index(at: i64, len: usize) -> mlua::Result<usize> {
        usize::try_from(at - 1)
            .ok()
            .filter(|&i| i < len)
            .ok_or_else(|| mlua::Error::runtime(format!("no line {at}")))
    }
}

impl UserData for LuaCx<'_, '_> {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("count", |_, this, ()| Ok(this.document()?.subs.count()));
        methods.add_method_mut("line", |_, this, at: i64| {
            let lines = this.document()?.subs.lines();
            Ok(usize::try_from(at - 1)
                .ok()
                .and_then(|at| lines.get(at))
                .map(|line| LineView(Arc::clone(line))))
        });
        methods.add_function("lines", |lua, this: mlua::AnyUserData| {
            let next: Function = lua.named_registry_value("visub.next_line")?;
            Ok((next, this, 0))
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
            let subs = &mut this.document()?.subs;
            let at = Self::index(at, subs.count() + 1)?;
            let mut new = SubtitleLine::default();
            if let Some(fields) = fields {
                line::apply(&mut new, &fields).map_err(mlua::Error::runtime)?;
            }
            subs.insert(at, new);
            Ok(())
        });
        methods.add_method_mut("remove", |_, this, (at, n): (i64, Option<usize>)| {
            let subs = &mut this.document()?.subs;
            let start = Self::index(at, subs.count())?;
            let last = (start + n.unwrap_or(1).max(1) - 1).min(subs.count() - 1);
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
        methods.add_method_mut(
            "run",
            |_, this, (name, words): (String, Variadic<String>)| {
                let words: Vec<&str> = words.iter().map(String::as_str).collect();
                this.cx
                    .run(&name, None, Argv::Strs(&words))
                    .map_err(|e| mlua::Error::external(Fail(e.to_string())))
            },
        );
        methods.add_method_mut("flash", |_, this, message: String| {
            this.cx.editor_mut().flash(message);
            Ok(())
        });
    }
}
