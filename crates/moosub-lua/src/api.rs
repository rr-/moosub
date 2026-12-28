//! The Lua API's single source of truth: every function, field, class
//! and alias scripts and plugins see is declared once, with its docs
//! and its Lua types, next to the code that implements it.
//!
//! `lua_api!` declares functions and `lua_fields!` fields; each
//! module gathers its declarations into a [`Group`], and [`GROUPS`]
//! lists the groups in the order the docs show them. From the registry:
//!
//! - both sandboxes build their `moosub` table (`moosub_table`): a
//!   function missing here is missing from Lua too;
//! - [`markdown`] writes `docs/lua-api.md`, for people writing scripts;
//! - [`luacats`] writes `docs/lua/{script,plugin}/moosub.lua`, LuaCATS stubs
//!   (`---@meta moosub`) for lua-language-server;
//! - [`script_surface`] is what Lua sees, types and names without the docs: its
//!   digest pins [`SCRIPT_API_VERSION`].
//!
//! Classes' methods (`cx:edit`) and fields (`line.text`) are
//! implemented by userdata and tables; tests check they match what is
//! declared here.

use std::fmt::Write as _;

use mlua::{Lua, Table, Value};
use moosub_core::scripting::SCRIPT_API_VERSION;

use crate::engine::{self, BASE, GUARDED, LIBRARIES, MEMORY_LIMIT, OS, TIME_LIMIT};

/// Who sees an item: document scripts, plugins, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Script,
    Plugin,
    Both,
}

impl Scope {
    /// Whether an item of this scope belongs in `wanted`'s docs or Lua
    /// (`Both` wants everything).
    pub fn covers(self, wanted: Scope) -> bool {
        self == Scope::Both || wanted == Scope::Both || self == wanted
    }

    fn label(self) -> &'static str {
        match self {
            Scope::Script => "document scripts",
            Scope::Plugin => "plugins",
            Scope::Both => "document scripts and plugins",
        }
    }
}

/// Makes the value a `moosub.<name>` entry holds, from what the sandbox
/// being built hands its entries.
pub type Install = fn(&Lua, &InstallCx<'_>) -> mlua::Result<Value>;

/// What a sandbox hands the entries of its `moosub` table while building
/// it: the values that differ between sandboxes, so an install borrows
/// what it uses instead of reading it back from the Lua state.
#[derive(Debug, Clone, Copy)]
pub struct InstallCx<'a> {
    /// Which sandbox is built.
    pub scope: Scope,
    /// The editor's configuration directory; plugins only.
    pub config_dir: Option<&'a str>,
}

impl InstallCx<'_> {
    /// A document script's sandbox.
    pub const SCRIPT: InstallCx<'static> = InstallCx {
        scope: Scope::Script,
        config_dir: None,
    };
}

/// A parameter or a return value. A type ending in `?` is optional; a
/// parameter named [`VARARG`] is Lua's `...`, any number of them.
#[derive(Debug)]
pub struct Param {
    pub name: &'static str,
    pub ty: &'static str,
    pub doc: &'static str,
}

/// The name `lua_api!` takes for Lua's `...`.
pub const VARARG: &str = "vararg";

impl Param {
    /// The name as Lua writes it.
    pub fn lua_name(&self) -> &'static str {
        if self.name == VARARG {
            "..."
        } else {
            self.name
        }
    }
}

/// A function in `moosub` (`path` is `moosub.<name>`) or a class's method
/// (`path` is the bare method name).
#[derive(Debug)]
pub struct Function {
    pub path: &'static str,
    pub scope: Scope,
    /// The [`SCRIPT_API_VERSION`] it appeared in.
    pub since: u32,
    /// Markdown; the first paragraph is the summary.
    pub doc: &'static str,
    pub params: &'static [Param],
    pub returns: &'static [Param],
    /// When it raises an error, in markdown; "" when it doesn't.
    pub errors: &'static str,
    /// Lua showing it in use; "" for none.
    pub example: &'static str,
    /// `None` for methods, which their userdata implement.
    pub install: Option<Install>,
}

/// A field of `moosub` or of a class.
#[derive(Debug)]
pub struct Field {
    pub name: &'static str,
    pub ty: &'static str,
    pub doc: &'static str,
    pub scope: Scope,
    pub since: u32,
    /// For a `moosub` field: its value. `None` for classes' fields.
    pub install: Option<Install>,
}

impl Field {
    /// A class's index: what any key of type `key` holds, as LuaCATS's
    /// `---@field [key] ty`.
    pub const fn index(
        key: &'static str,
        ty: &'static str,
        doc: &'static str,
        scope: Scope,
    ) -> Self {
        Self {
            name: key,
            ty,
            doc,
            scope,
            since: 1,
            install: None,
        }
    }
}

/// A table or userdata type scripts are handed, as a LuaCATS class.
#[derive(Debug)]
pub struct Class {
    /// `moosub.Cx`.
    pub name: &'static str,
    pub scope: Scope,
    pub since: u32,
    pub doc: &'static str,
    pub fields: &'static [Field],
    pub methods: &'static [Function],
}

/// A named type: a function a script defines, or a table shape.
#[derive(Debug)]
pub struct Alias {
    pub name: &'static str,
    pub scope: Scope,
    pub since: u32,
    pub doc: &'static str,
    /// A LuaCATS type: `fun(line: moosub.ScriptLine): moosub.Event[]`.
    pub ty: &'static str,
}

/// A part of the docs: what one module declares.
#[derive(Debug)]
pub struct Group {
    pub title: &'static str,
    /// The table its functions and fields live in: `moosub`, or a module
    /// of it such as `moosub.color`, whose LuaCATS class takes the
    /// group's doc. Its functions' paths start with it; its fields'
    /// names are relative to it.
    pub module: &'static str,
    pub doc: &'static str,
    pub aliases: &'static [Alias],
    pub functions: &'static [Function],
    pub fields: &'static [Field],
    pub classes: &'static [Class],
}

/// Declares functions: doc comments, the signature with its types as
/// string literals, then `errors`, `example`, `scope`, `since` and, for
/// a `moosub` function, `= install`.
///
/// ```ignore
/// lua_api! {
///     /// Splits a text ...
///     fn "moosub.split_tags"(
///         /// The text.
///         text: "string",
///     ) -> (
///         /// The block's contents.
///         tags: "string",
///     )
///     errors "When `text` isn't a string."
///     example "local tags = moosub.split_tags(line.text)"
///     scope Both since 1
///     = |lua, _cx| ...;
/// }
/// ```
macro_rules! lua_api {
    (@text) => { "" };
    (@text $text:literal) => { $text };
    (@install) => { None };
    (@install $install:expr) => {{
        const INSTALL: $crate::api::Install = $install;
        Some(INSTALL)
    }};
    ($(
        $(#[doc = $doc:literal])*
        fn $path:literal ( $( $(#[doc = $pdoc:literal])* $pname:ident : $pty:literal ),* $(,)? )
        $( -> ( $( $(#[doc = $rdoc:literal])* $rname:ident : $rty:literal ),* $(,)? ) )?
        $( errors $errors:literal )?
        $( example $example:literal )?
        scope $scope:ident since $since:literal
        $( = $install:expr )?
    );* $(;)?) => {
        &[$(
            $crate::api::Function {
                path: $path,
                scope: $crate::api::Scope::$scope,
                since: $since,
                doc: concat!($($doc, "\n"),*),
                params: &[$(
                    $crate::api::Param {
                        name: stringify!($pname),
                        ty: $pty,
                        doc: concat!($($pdoc, "\n"),*),
                    }
                ),*],
                returns: &[$($(
                    $crate::api::Param {
                        name: stringify!($rname),
                        ty: $rty,
                        doc: concat!($($rdoc, "\n"),*),
                    }
                ),*)?],
                errors: $crate::api::lua_api!(@text $($errors)?),
                example: $crate::api::lua_api!(@text $($example)?),
                install: $crate::api::lua_api!(@install $($install)?),
            }
        ),*]
    };
}

/// Declares fields, each with its doc comment and type, in runs of one
/// scope and version: `lua_fields![scope Both since 1; /// The text.
/// text: "string"; scope Both since 2; /// Its kind. kind: "string"]`.
/// A `moosub` field adds `= install`.
macro_rules! lua_fields {
    ($(scope $scope:ident since $since:literal;
     $( $(#[doc = $doc:literal])* $name:ident : $ty:literal $( = $install:expr )? ),* $(,)?);+) => {
        &[$($(
            $crate::api::Field {
                name: stringify!($name),
                ty: $ty,
                doc: concat!($($doc, "\n"),*),
                scope: $crate::api::Scope::$scope,
                since: $since,
                install: $crate::api::lua_api!(@install $($install)?),
            },
        )*)+]
    };
}

pub(crate) use {lua_api, lua_fields};

/// The groups, in the docs' order.
pub const GROUPS: &[&Group] = &[
    &crate::runner::HOOKS,
    &crate::line::LINES,
    &engine::TAG_HELPERS,
    &crate::color::COLOR,
    &crate::furigana::FURIGANA,
    &crate::outline::OUTLINES,
    &crate::frames::FRAMES,
    &crate::data::JSON,
    &crate::data::INI,
    &crate::regex::REGEX,
    &crate::plugins::REGISTRATION,
    &crate::plugins::COMMAND_CONTEXT,
    &crate::jobs::JOBS,
];

/// The hand-written introduction the Markdown starts with.
const INTRO: &str = include_str!("api/intro.md");

/// The worked examples, run by the tests as they're shown.
pub mod examples {
    /// A document's `[scripts]` with a postprocess function.
    pub const POSTPROCESS: &str = include_str!("api/postprocess.lua");
    /// The event line that calls [`POSTPROCESS`].
    pub const POSTPROCESS_EVENT: &str = include_str!("api/postprocess.bsub");
    /// A document's `[scripts]` with a `lint`.
    pub const LINT: &str = include_str!("api/lint.lua");
    /// A plugin adding a command.
    pub const PLUGIN: &str = include_str!("api/plugin.lua");
}

/// The `moosub` table of the sandbox `cx` builds.
pub(crate) fn moosub_table(lua: &Lua, cx: &InstallCx<'_>) -> mlua::Result<Table> {
    build_moosub(lua, cx, GROUPS)
}

/// The `moosub` table `groups` declare, modules included.
fn build_moosub(lua: &Lua, cx: &InstallCx<'_>, groups: &[&Group]) -> mlua::Result<Table> {
    let scope = cx.scope;
    let table = lua.create_table()?;
    for group in groups {
        for function in group.functions {
            if let (true, Some(install)) = (function.scope.covers(scope), function.install) {
                set_path(lua, &table, key(function.path), install(lua, cx)?)?;
            }
        }
        for field in group.fields {
            if let (true, Some(install)) = (field.scope.covers(scope), field.install) {
                set_path(lua, &table, &field_key(group, field), install(lua, cx)?)?;
            }
        }
    }
    Ok(table)
}

/// Sets `table`'s entry at the dotted `path` (`color.rgb`), making the
/// modules on the way.
fn set_path(lua: &Lua, table: &Table, path: &str, value: Value) -> mlua::Result<()> {
    match path.split_once('.') {
        None => table.set(path, value),
        Some((module, rest)) => {
            let inner = if let Some(inner) = table.get::<Option<Table>>(module)? {
                inner
            } else {
                let inner = lua.create_table()?;
                table.set(module, &inner)?;
                inner
            };
            set_path(lua, &inner, rest, value)
        }
    }
}

/// A field's path: `moosub.config_dir`, `moosub.color.black`.
pub fn field_path(group: &Group, field: &Field) -> String {
    format!("{}.{}", group.module, field.name)
}

/// A field's dotted key under `moosub`: `config_dir`, `color.black`.
fn field_key(group: &Group, field: &Field) -> String {
    key(&field_path(group, field)).to_owned()
}

/// `moosub.split_tags`'s key in `moosub`: `split_tags`.
pub fn key(path: &str) -> &str {
    path.strip_prefix("moosub.").unwrap_or(path)
}

/// The globals of a document script's sandbox besides `moosub`.
pub fn sandbox_globals() -> impl Iterator<Item = &'static str> {
    BASE.iter()
        .chain(GUARDED)
        .chain(LIBRARIES)
        .copied()
        .chain(["os", "unpack"])
}

/// What a document script's Lua sees: every name with its type, one
/// per line, and none of the docs. Its digest pins
/// [`SCRIPT_API_VERSION`]; plugins' side isn't versioned.
pub fn script_surface() -> String {
    let scope = Scope::Script;
    let mut out = String::new();
    for name in sandbox_globals() {
        let _ = writeln!(out, "global {name}");
    }
    for name in OS {
        let _ = writeln!(out, "global os.{name}");
    }
    for group in GROUPS {
        for alias in group.aliases.iter().filter(|a| a.scope.covers(scope)) {
            let _ = writeln!(out, "alias {} = {}", alias.name, alias.ty);
        }
        for function in group.functions.iter().filter(|f| f.scope.covers(scope)) {
            let _ = writeln!(out, "function {}", signature(function.path, function));
        }
        for field in group.fields.iter().filter(|f| f.scope.covers(scope)) {
            let _ = writeln!(out, "field {}: {}", field_path(group, field), field.ty);
        }
        for class in group.classes.iter().filter(|c| c.scope.covers(scope)) {
            let _ = writeln!(out, "class {}", class.name);
            for field in class.fields.iter().filter(|f| f.scope.covers(scope)) {
                let _ = writeln!(out, "field {}.{}: {}", class.name, field.name, field.ty);
            }
            for method in class.methods.iter().filter(|m| m.scope.covers(scope)) {
                let path = format!("{}:{}", class.name, method.path);
                let _ = writeln!(out, "method {}", signature(&path, method));
            }
        }
    }
    out
}

/// `moosub.tag_args(tags: string, name: string): string[]?`.
fn signature(path: &str, function: &Function) -> String {
    let params: Vec<String> = function
        .params
        .iter()
        .map(|p| format!("{}: {}", p.lua_name(), p.ty))
        .collect();
    let returns: Vec<String> = function.returns.iter().map(|r| grouped(r.ty)).collect();
    let mut out = format!("{path}({})", params.join(", "));
    if !returns.is_empty() {
        let _ = write!(out, ": {}", returns.join(", "));
    }
    out
}

/// `ty` as one item of a list of returns: a `fun(...)` that has returns
/// of its own goes in parentheses, or its returns would run into the
/// list's.
fn grouped(ty: &str) -> String {
    let mut depth = 0;
    for (at, c) in ty.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    let has_returns = ty[at + 1..].starts_with(':');
                    return if ty.starts_with("fun(") && has_returns {
                        format!("({ty})")
                    } else {
                        ty.to_owned()
                    };
                }
            }
            _ => {}
        }
    }
    ty.to_owned()
}

/// A doc comment's text: one leading space off each line, trimmed.
fn text(doc: &str) -> String {
    let lines: Vec<&str> = doc
        .lines()
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect();
    lines.join("\n").trim().to_owned()
}

/// An example as written: its first line starts right after the quote,
/// so the lines after it lose the indentation they share (rustfmt
/// indents them with the code around the literal).
fn example(code: &str) -> String {
    let mut lines = code.trim().lines();
    let first = lines.next().unwrap_or_default();
    let rest: Vec<&str> = lines.collect();
    let indent = rest
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    let rest = rest
        .iter()
        .map(|line| line.get(indent..).unwrap_or_default());
    std::iter::once(first)
        .chain(rest)
        .collect::<Vec<_>>()
        .join("\n")
}

/// A doc as one line, for a LuaCATS `@param` or a list item.
fn one_line(doc: &str) -> String {
    text(doc).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A heading's GitHub anchor.
fn anchor(heading: &str) -> String {
    heading
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c.to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

/// `docs/lua-api.md`: the introduction, then each group of `scope`'s
/// items with its signature, docs, parameters, returns, errors and
/// example.
pub fn markdown(scope: Scope) -> String {
    let mut out = String::new();
    out.push_str("# moosub Lua API\n\n");
    out.push_str(
        "<!-- Generated from crates/moosub-lua/src (see api.rs); don't edit. After\n\
         changing a doc there, run `MOOSUB_BLESS=1 cargo test -p moosub-lua --test\n\
         api_docs` to rewrite this file and the stubs in docs/lua/. -->\n\n",
    );
    let _ = writeln!(
        out,
        "This is version {SCRIPT_API_VERSION} of the API, for {}. The version \
         counts changes to what document scripts see; plugins' side isn't \
         versioned.\n",
        scope.label()
    );
    let intro = intro();
    out.push_str("## Contents\n\n- [Introduction](#introduction)\n");
    for heading in intro.lines().filter_map(|line| line.strip_prefix("### ")) {
        let _ = writeln!(out, "  - [{heading}](#{})", anchor(heading));
    }
    out.push_str("- [Standard library](#standard-library)\n");
    for group in GROUPS.iter().filter(|g| shows(g, scope)) {
        let _ = writeln!(out, "- [{}](#{})", group.title, anchor(group.title));
    }
    out.push_str("\n## Introduction\n\n");
    out.push_str(&intro);
    out.push('\n');
    stdlib_markdown(&mut out);
    for group in GROUPS.iter().filter(|g| shows(g, scope)) {
        group_markdown(&mut out, group, scope);
    }
    out
}

/// The introduction, with its worked examples in place.
fn intro() -> String {
    let mut intro = INTRO.trim().to_owned();
    for (mark, code) in [
        ("{{postprocess.lua}}", examples::POSTPROCESS),
        ("{{postprocess.bsub}}", examples::POSTPROCESS_EVENT),
        ("{{lint.lua}}", examples::LINT),
        ("{{plugin.lua}}", examples::PLUGIN),
    ] {
        intro = intro.replace(mark, code.trim_end());
    }
    intro.push('\n');
    intro
}

fn shows(group: &Group, scope: Scope) -> bool {
    group.aliases.iter().any(|a| a.scope.covers(scope))
        || group.functions.iter().any(|f| f.scope.covers(scope))
        || group.fields.iter().any(|f| f.scope.covers(scope))
        || group.classes.iter().any(|c| c.scope.covers(scope))
}

fn stdlib_markdown(out: &mut String) {
    let list = |names: &[&str]| -> String {
        names
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = write!(
        out,
        "## Standard library\n\n\
         Plugins are the user's own code and get Lua 5.4's standard \
         library except `debug`; their `require` loads Lua modules only, \
         not C ones. Document scripts come from someone else's file, so they \
         run in a sandbox with no `io`, no `require`, no `load` and no \
         `os.execute`. A script's globals are:\n\n\
         - the base functions {base};\n\
         - {guarded}, which behave as usual except that a script can't \
         catch the time limit's error, `getmetatable` returns nil for \
         strings and userdata, and `setmetatable` refuses a metatable with \
         a `__gc`;\n\
         - the libraries {libraries}, each the script's own copy (with \
         `coroutine.resume` and `coroutine.close` guarded like `pcall`);\n\
         - `unpack`, the same as `table.unpack`;\n\
         - `os`, with only {os};\n\
         - `moosub`, described below.\n\n\
         A call into a script stops with the error \"still running after \
         {seconds} s\" once it runs past {seconds} seconds, and all scripts \
         together may allocate {mib} MiB. The clock is read between Lua \
         instructions, so one long call into C (a `string.find` that \
         backtracks for minutes) isn't stopped until it returns.\n\n",
        base = list(BASE),
        guarded = list(GUARDED),
        libraries = list(LIBRARIES),
        os = list(OS),
        seconds = TIME_LIMIT.as_secs(),
        mib = MEMORY_LIMIT / (1024 * 1024),
    );
}

fn group_markdown(out: &mut String, group: &Group, scope: Scope) {
    let _ = write!(out, "## {}\n\n{}\n\n", group.title, text(group.doc));
    for alias in group.aliases.iter().filter(|a| a.scope.covers(scope)) {
        let _ = write!(
            out,
            "### `{}`\n\n{}\n\n```lua\n---@alias {} {}\n```\n\n{}\n\n",
            alias.name,
            badge(alias.scope, alias.since),
            alias.name,
            alias.ty,
            text(alias.doc),
        );
    }
    for function in group.functions.iter().filter(|f| f.scope.covers(scope)) {
        function_markdown(out, "###", function.path, function);
    }
    let fields: Vec<&Field> = group
        .fields
        .iter()
        .filter(|f| f.scope.covers(scope))
        .collect();
    for field in fields {
        let path = field_path(group, field);
        let _ = write!(
            out,
            "### `{path}`\n\n{}\n\n```lua\n{path}: {}\n```\n\n{}\n\n",
            badge(field.scope, field.since),
            field.ty,
            text(field.doc),
        );
    }
    for class in group.classes.iter().filter(|c| c.scope.covers(scope)) {
        let _ = write!(
            out,
            "### `{}`\n\n{}\n\n{}\n\n",
            class.name,
            badge(class.scope, class.since),
            text(class.doc),
        );
        let fields: Vec<&Field> = class
            .fields
            .iter()
            .filter(|f| f.scope.covers(scope))
            .collect();
        if !fields.is_empty() {
            out.push_str("| field | type | |\n|---|---|---|\n");
            for field in fields {
                let mut doc = one_line(field.doc);
                if field.scope != class.scope {
                    let _ = write!(doc, " ({} only)", field.scope.label());
                }
                let _ = writeln!(
                    out,
                    "| `{}` | `{}` | {} |",
                    field.name,
                    field.ty.replace('|', "\\|"),
                    doc
                );
            }
            out.push('\n');
        }
        for method in class.methods.iter().filter(|m| m.scope.covers(scope)) {
            let path = format!("{}:{}", class.name, method.path);
            function_markdown(out, "####", &path, method);
        }
    }
}

fn function_markdown(out: &mut String, level: &str, path: &str, function: &Function) {
    let _ = write!(
        out,
        "{level} `{path}`\n\n{}\n\n```lua\nfunction {}\n```\n\n{}\n\n",
        badge(function.scope, function.since),
        signature(path, function),
        text(function.doc),
    );
    let list = |out: &mut String, title: &str, params: &[Param]| {
        if params.is_empty() {
            return;
        }
        let _ = write!(out, "**{title}**\n\n");
        for param in params {
            let _ = writeln!(
                out,
                "- `{}` (`{}`): {}",
                param.lua_name(),
                param.ty,
                one_line(param.doc)
            );
        }
        out.push('\n');
    };
    list(out, "Parameters", function.params);
    list(out, "Returns", function.returns);
    if !function.errors.is_empty() {
        let _ = write!(out, "**Errors**: {}\n\n", one_line(function.errors));
    }
    if !function.example.is_empty() {
        let _ = write!(
            out,
            "**Example**\n\n```lua\n{}\n```\n\n",
            example(function.example)
        );
    }
}

/// Whom an item is for and, unless only plugins have it (their API
/// isn't versioned), since which version.
fn badge(scope: Scope, since: u32) -> String {
    match scope {
        Scope::Plugin => "*For plugins.*".to_owned(),
        _ => format!("*For {}, since API {since}.*", scope.label()),
    }
}

/// `moosub`'s class and table, then each module's, with their fields;
/// `moosub`'s class has a field per module.
fn modules_luacats(out: &mut String, groups: &[&Group], scope: Scope) {
    let mut modules: Vec<&str> = vec!["moosub"];
    for group in groups.iter().filter(|g| shows(g, scope)) {
        if !modules.contains(&group.module) {
            modules.push(group.module);
        }
    }
    for &module in &modules {
        let groups: Vec<&Group> = groups
            .iter()
            .copied()
            .filter(|g| g.module == module && shows(g, scope))
            .collect();
        if module == "moosub" {
            out.push_str("---The host's API: helpers, and for plugins the editor.\n");
        } else if let Some(group) = groups.first() {
            comment(out, group.doc, Scope::Both);
        }
        let _ = writeln!(out, "---@class {module}");
        if module == "moosub" {
            for inner in modules.iter().filter(|&&m| m != "moosub") {
                let _ = writeln!(out, "---@field {} {inner}", key(inner));
            }
        }
        for group in &groups {
            for field in group.fields.iter().filter(|f| f.scope.covers(scope)) {
                let _ = writeln!(
                    out,
                    "---@field {} {} {}",
                    field.name,
                    field.ty,
                    one_line(field.doc)
                );
            }
        }
        let _ = writeln!(out, "{module} = {{}}\n");
    }
}

/// `docs/lua/{script,plugin}/moosub.lua`: LuaCATS stubs of `scope`'s
/// items, for lua-language-server's `workspace.library`.
pub fn luacats(scope: Scope) -> String {
    luacats_of(scope, GROUPS)
}

fn luacats_of(scope: Scope, groups: &[&Group]) -> String {
    let mut out = String::new();
    out.push_str("---@meta moosub\n\n");
    out.push_str(
        "-- The moosub Lua API, as lua-language-server reads it. Generated from\n\
         -- crates/moosub-lua/src (see api.rs); don't edit. Point a .luarc.json's\n\
         -- \"workspace.library\" at this file's directory.\n",
    );
    let _ = writeln!(
        out,
        "-- API version {SCRIPT_API_VERSION}, for {}.\n",
        scope.label()
    );
    for group in groups.iter().filter(|g| shows(g, scope)) {
        for alias in group.aliases.iter().filter(|a| a.scope.covers(scope)) {
            comment(&mut out, alias.doc, alias.scope);
            let _ = writeln!(out, "---@alias {} {}\n", alias.name, alias.ty);
        }
    }
    modules_luacats(&mut out, groups, scope);
    for group in groups {
        for function in group.functions.iter().filter(|f| f.scope.covers(scope)) {
            function_luacats(&mut out, function.path, function);
        }
    }
    for group in groups {
        for class in group.classes.iter().filter(|c| c.scope.covers(scope)) {
            comment(&mut out, class.doc, class.scope);
            let _ = writeln!(out, "---@class {}", class.name);
            for field in class.fields.iter().filter(|f| f.scope.covers(scope)) {
                let (name, ty) = optional(field.name, field.ty);
                let _ = writeln!(out, "---@field {name} {ty} {}", one_line(field.doc));
            }
            let methods: Vec<&Function> = class
                .methods
                .iter()
                .filter(|m| m.scope.covers(scope))
                .collect();
            let local = class.name.rsplit('.').next().unwrap_or(class.name);
            if methods.is_empty() {
                out.push('\n');
                continue;
            }
            let _ = writeln!(out, "local {local} = {{}}\n");
            for method in methods {
                let path = format!("{local}:{}", method.path);
                function_luacats(&mut out, &path, method);
            }
        }
    }
    out
}

/// A doc as `---` lines, with whom it's for.
fn comment(out: &mut String, doc: &str, scope: Scope) {
    for line in text(doc).lines() {
        let _ = writeln!(out, "---{line}");
    }
    if scope != Scope::Both {
        let _ = writeln!(out, "---\n---*For {} only.*", scope.label());
    }
}

/// `name?` and the type without its `?`, as `@param` and `@field` write
/// an optional one.
fn optional<'a>(name: &str, ty: &'a str) -> (String, &'a str) {
    match ty.strip_suffix('?') {
        Some(ty) if name != "..." && name != VARARG => (format!("{name}?"), ty),
        _ => (name.to_owned(), ty),
    }
}

fn function_luacats(out: &mut String, path: &str, function: &Function) {
    comment(out, function.doc, function.scope);
    if !function.errors.is_empty() {
        let _ = writeln!(out, "---\n---Errors: {}", one_line(function.errors));
    }
    if !function.example.is_empty() {
        out.push_str("---\n---Example:\n---```lua\n");
        for line in example(function.example).lines() {
            let _ = writeln!(out, "---{line}");
        }
        out.push_str("---```\n");
    }
    for param in function.params {
        let (name, ty) = optional(param.lua_name(), param.ty);
        let _ = writeln!(out, "---@param {name} {ty} {}", one_line(param.doc));
    }
    for ret in function.returns {
        let _ = writeln!(
            out,
            "---@return {} {} {}",
            grouped(ret.ty),
            ret.name,
            one_line(ret.doc)
        );
    }
    let names: Vec<&str> = function.params.iter().map(Param::lua_name).collect();
    let _ = writeln!(out, "function {path}({}) end\n", names.join(", "));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use mlua::ObjectLike as _;

    use moosub_core::cmd::{Registry, builtin, ex};
    use moosub_core::document::subtitle::SubtitleLine;
    use moosub_core::document::{AssStyle, Document, OrderedMap, SubsNamespace};
    use moosub_core::media::video_crop::Crop;
    use moosub_core::session::Core;

    use super::*;
    use crate::engine::Engine;
    use crate::line::{LINE_FIELDS, LineView, ScriptLine};
    use crate::plugins::Plugins;
    use crate::runner::{LintContext, LintInput, SoftBroken};

    fn keys(table: &Table) -> BTreeSet<String> {
        table
            .pairs::<String, Value>()
            .map(|pair| pair.unwrap().0)
            .collect()
    }

    /// `moosub`'s keys, a module's as dotted paths (`color.rgb`).
    fn moosub_keys(moosub: &Table) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        for pair in moosub.pairs::<String, Value>() {
            let (key, value) = pair.unwrap();
            if let Value::Table(module) = value {
                found.extend(keys(&module).iter().map(|inner| format!("{key}.{inner}")));
            } else {
                found.insert(key);
            }
        }
        found
    }

    /// The names `moosub` holds for `scope`, as the registry declares them.
    fn declared(scope: Scope) -> BTreeSet<String> {
        GROUPS
            .iter()
            .flat_map(|group| {
                let functions = group
                    .functions
                    .iter()
                    .filter(move |f| f.scope.covers(scope))
                    .map(|f| key(f.path).to_owned());
                let fields = group
                    .fields
                    .iter()
                    .filter(move |f| f.scope.covers(scope))
                    .map(move |f| field_key(group, f));
                functions.chain(fields)
            })
            .collect()
    }

    fn class(name: &str) -> &'static Class {
        GROUPS
            .iter()
            .flat_map(|group| group.classes)
            .find(|class| class.name == name)
            .unwrap()
    }

    fn field_names(class: &Class) -> BTreeSet<String> {
        class.fields.iter().map(|f| f.name.to_owned()).collect()
    }

    fn names(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|&name| name.to_owned()).collect()
    }

    #[test]
    fn every_moosub_entry_has_an_install_and_methods_have_none() {
        for group in GROUPS {
            for function in group.functions {
                assert!(function.install.is_some(), "{}", function.path);
                assert!(function.path.starts_with("moosub."), "{}", function.path);
            }
            for field in group.fields {
                assert!(field.install.is_some(), "{}", field.name);
            }
            for class in group.classes {
                for method in class.methods {
                    assert!(method.install.is_none(), "{}", method.path);
                }
                for field in class.fields {
                    assert!(field.install.is_none(), "{}", field.name);
                }
            }
        }
    }

    #[test]
    fn a_scripts_globals_are_the_documented_ones() {
        let engine = Engine::new();
        let env = engine.sandbox().unwrap();
        let mut expected: BTreeSet<String> = sandbox_globals().map(str::to_owned).collect();
        expected.insert("moosub".to_owned());
        assert_eq!(keys(&env), expected);
        assert_eq!(keys(&env.get::<Table>("os").unwrap()), names(OS));
        assert_eq!(
            moosub_keys(&env.get::<Table>("moosub").unwrap()),
            declared(Scope::Script)
        );
    }

    #[test]
    fn a_plugins_moosub_is_the_documented_one() {
        let dir = tempfile::tempdir().unwrap();
        let plugins = Plugins::load(
            Some(&dir.path().join("plugins")),
            Some(dir.path()),
            &mut Registry::new(),
        );
        assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
        let moosub: Table = plugins.lua().globals().get("moosub").unwrap();
        assert_eq!(moosub_keys(&moosub), declared(Scope::Plugin));
        assert_eq!(
            moosub.get::<String>("config_dir").unwrap(),
            dir.path().to_string_lossy()
        );
    }

    /// A Lua expression of type `ty`, for calling a function with it.
    fn sample(ty: &str) -> &'static str {
        let ty = ty.split('|').next().unwrap().trim_end_matches('?');
        let alias = GROUPS
            .iter()
            .flat_map(|group| group.aliases)
            .find(|alias| alias.name == ty);
        if let Some(alias) = alias {
            return sample(alias.ty);
        }
        match ty {
            "string" => "'x'",
            "integer" => "1",
            "number" => "1.5",
            "boolean" => "true",
            ty if ty == "function" || ty.starts_with("fun(") => "function() end",
            _ => "{}",
        }
    }

    /// The error calling `path` with `args` raises, if any.
    fn call_error(lua: &Lua, path: &str, args: &[&str]) -> Option<String> {
        let call = format!("return {path}({})", args.join(", "));
        lua.load(call).exec().err().map(|error| error.to_string())
    }

    /// Each function takes the parameters it declares: called with
    /// them, it raises no "bad argument", and called with one required
    /// argument fewer, it rejects the missing one.
    #[test]
    fn every_function_takes_its_declared_parameters() {
        let dir = tempfile::tempdir().unwrap();
        let plugins = Plugins::load(
            Some(&dir.path().join("plugins")),
            Some(dir.path()),
            &mut Registry::new(),
        );
        let lua = plugins.lua();
        for group in GROUPS {
            // a plugin's Lua has no scripts-only function to call
            let callable = |f: &&Function| f.install.is_some() && f.scope != Scope::Script;
            for function in group.functions.iter().filter(callable) {
                let required: Vec<&str> = function
                    .params
                    .iter()
                    .filter(|p| p.name != VARARG && !p.ty.ends_with('?'))
                    .map(|p| sample(p.ty))
                    .collect();
                if let Some(error) = call_error(lua, function.path, &required) {
                    assert!(
                        !error.contains("bad argument"),
                        "{}: {error}",
                        function.path
                    );
                }
                if let Some((_, fewer)) = required.split_last() {
                    let error = call_error(lua, function.path, fewer).unwrap_or_default();
                    let wanted = format!("bad argument #{}", required.len());
                    assert!(error.contains(&wanted), "{}: {error}", function.path);
                }
            }
        }
    }

    /// A module, as a later round's `moosub.color` would declare it.
    const MODULE: Group = Group {
        title: "Test module",
        module: "moosub.test",
        doc: "A module for the tests.",
        aliases: &[],
        functions: lua_api! {
            /// Twice `n`.
            fn "moosub.test.twice"(
                /// A number.
                n: "integer",
            ) -> (
                /// `n` times 2.
                twice: "integer",
            )
            scope Both since 1
            = |lua, _| Ok(Value::Function(lua.create_function(|_, n: i64| Ok(n * 2))?));
        },
        fields: lua_fields![scope Both since 1;
            /// A name.
            name: "string" = |lua, _| Ok(Value::String(lua.create_string("test")?)),
        ],
        classes: &[],
    };

    #[test]
    fn a_module_is_a_table_of_moosub() {
        let lua = Lua::new();
        let groups = [&engine::TAG_HELPERS, &MODULE];
        let moosub = build_moosub(&lua, &InstallCx::SCRIPT, &groups).unwrap();
        lua.globals().set("moosub", moosub).unwrap();
        let (twice, name): (i64, String) = lua
            .load("return moosub.test.twice(4), moosub.test.name")
            .eval()
            .unwrap();
        assert_eq!((twice, name.as_str()), (8, "test"));
        let stubs = luacats_of(Scope::Script, &groups);
        for line in [
            "---@field test moosub.test\n",
            "---A module for the tests.\n---@class moosub.test\n---@field name string A name.\nmoosub.test = {}\n",
            "function moosub.test.twice(n) end\n",
        ] {
            assert!(stubs.contains(line), "{line} isn't in:\n{stubs}");
        }
        lua.load(&stubs).exec().expect("the stubs run");
    }

    #[test]
    fn every_item_lives_in_its_groups_module() {
        for group in GROUPS {
            let name = group.module.strip_prefix("moosub.");
            assert!(
                group.module == "moosub" || name.is_some_and(|n| !n.contains('.')),
                "{}: modules are one level deep",
                group.module
            );
            for function in group.functions.iter().filter(|f| f.install.is_some()) {
                let rest = function.path.strip_prefix(group.module);
                assert!(
                    rest.is_some_and(|r| r.starts_with('.') && !r[1..].contains('.')),
                    "{} isn't in {}",
                    function.path,
                    group.module
                );
            }
        }
    }

    #[test]
    fn cx_has_the_documented_methods() {
        let dir = tempfile::tempdir().unwrap();
        let plugins_dir = dir.path().join("plugins");
        std::fs::create_dir(&plugins_dir).unwrap();
        std::fs::write(
            plugins_dir.join("methods.lua"),
            "moosub.command{name = 'methods', run = function(cx) _G.seen = methods_of(cx) end}",
        )
        .unwrap();
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        let plugins = Plugins::load(Some(&plugins_dir), Some(dir.path()), &mut registry);
        assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
        let lua = plugins.lua();
        let methods_of = lua
            .create_function(|_, cx: mlua::AnyUserData| {
                let index: Table = cx.metatable()?.get("__index")?;
                Ok(keys(&index).into_iter().collect::<Vec<_>>())
            })
            .unwrap();
        lua.globals().set("methods_of", methods_of).unwrap();
        let mut core = Core::default();
        core.open(Document::new());
        ex::execute(&mut core, &registry, "methods").unwrap();
        let seen: Vec<String> = plugins.lua().globals().get("seen").unwrap();
        let methods: BTreeSet<String> = class("moosub.Cx")
            .methods
            .iter()
            .map(|m| m.path.to_owned())
            .collect();
        assert_eq!(seen.into_iter().collect::<BTreeSet<_>>(), methods);
    }

    fn full_line() -> SubtitleLine {
        let mut line = SubtitleLine::with_text("{\\an8}Hi");
        line.actor = "Mako".to_owned();
        line.note = "a note".to_owned();
        line.extras_mut().effect = "Banner".to_owned();
        line.extras_mut().postprocess = "f(1)".to_owned();
        line
    }

    /// The names of `fields` `userdata` gives nil for.
    fn nil_fields(userdata: &mlua::AnyUserData, fields: &[&str]) -> Vec<String> {
        fields
            .iter()
            .filter(|&&name| userdata.get::<Value>(name).unwrap().is_nil())
            .map(|&name| name.to_owned())
            .collect()
    }

    #[test]
    fn a_line_view_has_the_documented_fields() {
        let line = class("moosub.Line");
        assert_eq!(field_names(line), names(LINE_FIELDS));
        let lua = Lua::new();
        let view = lua
            .create_userdata(LineView(Arc::new(full_line())))
            .unwrap();
        assert!(nil_fields(&view, LINE_FIELDS).is_empty());
        assert_eq!(nil_fields(&view, &["video", "start_time_ms"]).len(), 2);
        let settable = class("moosub.LineFields");
        assert_eq!(field_names(settable), names(LINE_FIELDS));
    }

    #[test]
    fn a_script_line_has_the_documented_fields() {
        let declared = field_names(class("moosub.ScriptLine"));
        let lua = Lua::new();
        let line = full_line();
        let info = OrderedMap::default();
        let style = AssStyle::default();
        lua.scope(|scope| {
            let view = scope.create_userdata(ScriptLine {
                line: &line,
                info: &info,
                language: "en",
                style: Some(&style),
                video: Some("ep.mkv"),
                video_crop: Some(Crop {
                    x: 0,
                    y: 0,
                    width: 640,
                    height: 480,
                }),
            })?;
            let declared: Vec<&str> = declared.iter().map(String::as_str).collect();
            assert!(nil_fields(&view, &declared).is_empty());
            let hidden: Vec<&str> = LINE_FIELDS
                .iter()
                .copied()
                .filter(|name| !declared.contains(name))
                .collect();
            assert_eq!(nil_fields(&view, &hidden), hidden);
            Ok(())
        })
        .unwrap();
        let mut events: BTreeSet<String> = field_names(class("moosub.Event"));
        events.extend(
            [
                "language",
                "info",
                "style_info",
                "play_res",
                "video",
                "video_crop",
            ]
            .map(str::to_owned),
        );
        assert_eq!(declared, events);
        assert_eq!(
            field_names(class("moosub.LineEdit")),
            field_names(class("moosub.Event"))
        );
    }

    #[test]
    fn a_style_table_has_the_documented_fields() {
        let lua = Lua::new();
        let Value::Table(style) = crate::line::style_table(&lua, &AssStyle::default()).unwrap()
        else {
            panic!("a style is a table");
        };
        assert_eq!(keys(&style), field_names(class("moosub.Style")));
    }

    #[test]
    fn a_lint_context_has_the_documented_fields() {
        let mut document = Document::new();
        document.subs = SubsNamespace::new(vec![SubtitleLine::with_text("Hi")]);
        let lua = Lua::new();
        let input = LintInput {
            index: 0,
            language: "en",
            scene_changes_ms: &[],
            frame_times_ms: &[],
            soft_broken: Some(SoftBroken(&|| None)),
        };
        let found = lua
            .scope(|scope| {
                let context = LintContext::new(&lua, scope, &document, &document.styles)?;
                Ok(keys(context.at(scope, &document, input)?))
            })
            .unwrap();
        assert_eq!(found, field_names(class("moosub.LintContext")));
    }

    #[test]
    fn every_example_compiles() {
        let lua = Lua::new();
        let methods = GROUPS
            .iter()
            .flat_map(|group| group.classes)
            .flat_map(|class| class.methods);
        let functions = GROUPS.iter().flat_map(|group| group.functions);
        for function in functions.chain(methods) {
            if function.example.is_empty() {
                continue;
            }
            if let Err(error) = lua.load(function.example).into_function() {
                panic!("{}'s example: {error}", function.path);
            }
        }
    }
}
