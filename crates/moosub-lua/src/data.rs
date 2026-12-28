//! `moosub.json` and `moosub.ini`: the two file formats plugins read
//! and write besides the subtitles, for their settings and for the
//! programs they talk to.

use std::fs;

use mlua::{Lua, Table, Value};
use serde_json::{Map, Number, Value as Json};

use crate::api::{Group, lua_api, lua_fields};

/// How deep a table may nest before `encode` gives up (a table that
/// holds itself would never end).
const MAX_DEPTH: usize = 128;

/// The `moosub.json` module.
pub(crate) const JSON: Group = Group {
    title: "JSON",
    module: "moosub.json",
    doc: "JSON to and from Lua values, for the programs plugins talk to. \
          `null` has no Lua value, so it reads as `moosub.json.null`, and \
          that writes as `null`. A table is an array when its keys are \
          `1` to `n` (an empty table too: it writes as `[]`), else an \
          object, whose keys must all be strings.",
    aliases: &[],
    classes: &[],
    fields: lua_fields![scope Plugin since 1;
        /// What JSON's `null` reads as, and writes as.
        null: "lightuserdata" = |_, _| Ok(Value::NULL),
    ],
    functions: lua_api! {
        /// The JSON text of a Lua value.
        ///
        /// Strings must be UTF-8 and stay as they are (no `\u` escapes
        /// for non-ASCII). Whole numbers stay integers; a float that is
        /// not finite cannot be written.
        fn "moosub.json.encode"(
            /// A nil, boolean, number, string, the module's `null` or a
            /// table of them.
            value: "any?",
        ) -> (
            /// One line of JSON.
            json: "string",
        )
        errors "When `value` holds a function, a userdata, a non-finite number, a string that isn't UTF-8, a table with mixed keys or one nested deeper than 128 levels."
        example r#"local payload = moosub.json.encode({id = 1, text = "こんにちは", tags = {"a", "b"}})
    -- {"id":1,"tags":["a","b"],"text":"こんにちは"}"#
        scope Plugin since 1
        = |lua, _| {
            let encode = lua.create_function(|_, value: Value| {
                let json = to_json(&value, 0)?;
                serde_json::to_string(&json).map_err(mlua::Error::external)
            })?;
            Ok(Value::Function(encode))
        };

        /// The Lua value of JSON text.
        ///
        /// Numbers without a fraction or exponent that fit an integer read
        /// as integers, the others as floats.
        fn "moosub.json.decode"(
            /// The JSON text.
            json: "string",
        ) -> (
            /// The value; the module's `null` for `null`.
            value: "any",
        )
        errors "When `json` isn't valid JSON, with where."
        example r#"local answer = moosub.json.decode(output)
    local ok, value = pcall(moosub.json.decode, "{")"#
        scope Plugin since 1
        = |lua, _| {
            let decode = lua.create_function(|lua, text: mlua::String| {
                let json: Json = serde_json::from_slice(&text.as_bytes())
                    .map_err(|e| mlua::Error::runtime(format!("json: {e}")))?;
                from_json(lua, &json)
            })?;
            Ok(Value::Function(decode))
        };
    },
};

fn to_json(value: &Value, depth: usize) -> mlua::Result<Json> {
    Ok(match value {
        Value::Nil => Json::Null,
        Value::LightUserData(null) if null.0.is_null() => Json::Null,
        Value::Boolean(b) => Json::Bool(*b),
        Value::Integer(i) => Json::from(*i),
        Value::Number(n) => Number::from_f64(*n)
            .map(Json::Number)
            .ok_or_else(|| mlua::Error::runtime(format!("json: cannot write {n}")))?,
        Value::String(s) => Json::String(s.to_str()?.to_owned()),
        Value::Table(table) => table_to_json(table, depth)?,
        other => {
            let message = format!("json: cannot write a {}", other.type_name());
            return Err(mlua::Error::runtime(message));
        }
    })
}

fn table_to_json(table: &Table, depth: usize) -> mlua::Result<Json> {
    if depth >= MAX_DEPTH {
        return Err(mlua::Error::runtime("json: nested too deep"));
    }
    let len = table.raw_len();
    let mut pairs = table.pairs::<Value, Value>();
    let mut entries = Vec::new();
    for pair in &mut pairs {
        entries.push(pair?);
    }
    if entries.len() == len {
        let items: mlua::Result<Vec<Json>> = (1..=len)
            .map(|i| to_json(&table.raw_get(i)?, depth + 1))
            .collect();
        return items.map(Json::Array);
    }
    let mut object = Map::new();
    for (key, value) in &entries {
        let Value::String(key) = key else {
            return Err(mlua::Error::runtime(
                "json: a table with other keys than 1 to n needs string keys",
            ));
        };
        object.insert(key.to_str()?.to_owned(), to_json(value, depth + 1)?);
    }
    Ok(Json::Object(object))
}

fn from_json(lua: &Lua, json: &Json) -> mlua::Result<Value> {
    Ok(match json {
        Json::Null => Value::NULL,
        Json::Bool(b) => Value::Boolean(*b),
        Json::Number(n) => n
            .as_i64()
            .map(Value::Integer)
            .or_else(|| n.as_f64().map(Value::Number))
            .unwrap_or(Value::Nil),
        Json::String(s) => Value::String(lua.create_string(s)?),
        Json::Array(items) => {
            let table = lua.create_table_with_capacity(items.len(), 0)?;
            for item in items {
                table.push(from_json(lua, item)?)?;
            }
            Value::Table(table)
        }
        Json::Object(map) => {
            let table = lua.create_table_with_capacity(0, map.len())?;
            for (key, item) in map {
                table.set(key.as_str(), from_json(lua, item)?)?;
            }
            Value::Table(table)
        }
    })
}

/// The `moosub.ini` module.
pub(crate) const INI: Group = Group {
    title: "INI files",
    module: "moosub.ini",
    doc: "Settings files such as a plugin's `remote.ini`: `[section]` \
          headers and `key = value` (or `key: value`) lines. Keys read \
          lower-cased, values trimmed. A line starting with `#` or `;` is a \
          comment, and so is the rest of a line after whitespace and one \
          of them; an indented line goes on with the value before it, \
          after a newline.",
    aliases: &[],
    classes: &[],
    fields: &[],
    functions: lua_api! {
        /// The sections of INI text.
        fn "moosub.ini.parse"(
            /// The text.
            text: "string",
        ) -> (
            /// Each section's name to its keys and values, all strings.
            sections: "table<string, table<string, string>>",
        )
        errors "When a line is neither a header, a pair, a comment nor a continuation, or a pair comes before the first header, naming the line."
        example r#"local ini = moosub.ini.parse("[remote]\nhost = gpubox # my box\n")
    -- ini.remote.host == "gpubox""#
        scope Plugin since 1
        = |lua, _| {
            let parse = lua.create_function(|lua, text: String| {
                sections(lua, &text).map_err(mlua::Error::runtime)
            })?;
            Ok(Value::Function(parse))
        };

        /// The sections of an INI file; none when it doesn't exist.
        fn "moosub.ini.read"(
            /// The file's path.
            path: "string",
        ) -> (
            /// As `moosub.ini.parse` gives them; empty for a missing file.
            sections: "table<string, table<string, string>>",
        )
        errors "When the file exists and can't be read as UTF-8, or as `moosub.ini.parse` refuses it."
        example r#"local remote = moosub.ini.read(moosub.config_dir .. "/remote.ini").remote"#
        scope Plugin since 1
        = |lua, _| {
            let read = lua.create_function(|lua, path: String| {
                match fs::read_to_string(&path) {
                    Ok(text) => sections(lua, &text)
                        .map_err(|e| mlua::Error::runtime(format!("{path}: {e}"))),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => lua.create_table(),
                    Err(e) => Err(mlua::Error::runtime(format!("{path}: {e}"))),
                }
            })?;
            Ok(Value::Function(read))
        };
    },
};

/// `text`'s sections as a Lua table; the error names the line.
fn sections(lua: &Lua, text: &str) -> Result<Table, String> {
    let wrap = |e: mlua::Error| e.to_string();
    let result = lua.create_table().map_err(wrap)?;
    let mut current: Option<(Table, String)> = None;
    let mut last_key: Option<String> = None;
    for (n, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let at = n + 1;
        let content = strip_comment(raw);
        if content.trim().is_empty() {
            continue;
        }
        let Some((section, _)) = current.as_ref().filter(|_| raw.starts_with([' ', '\t'])) else {
            last_key = None;
            let line = content.trim();
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                let section =
                    if let Some(existing) = result.get::<Option<Table>>(name).map_err(wrap)? {
                        existing
                    } else {
                        let fresh = lua.create_table().map_err(wrap)?;
                        result.set(name, &fresh).map_err(wrap)?;
                        fresh
                    };
                current = Some((section, name.to_owned()));
                continue;
            }
            let Some((section, _)) = &current else {
                return Err(format!("line {at}: {line:?} is before any [section]"));
            };
            let Some((key, value)) = line.split_once(['=', ':']) else {
                return Err(format!("line {at}: {line:?} is not key = value"));
            };
            let key = key.trim().to_lowercase();
            section.set(key.as_str(), value.trim()).map_err(wrap)?;
            last_key = Some(key);
            continue;
        };
        let Some(key) = &last_key else {
            return Err(format!("line {at}: {:?} continues nothing", content.trim()));
        };
        let before: String = section.get(key.as_str()).map_err(wrap)?;
        let joined = format!("{before}\n{}", content.trim());
        section.set(key.as_str(), joined).map_err(wrap)?;
    }
    Ok(result)
}

/// `raw` without its comment: all of a line starting with `#` or `;`, or
/// what follows whitespace and one of them.
fn strip_comment(raw: &str) -> &str {
    let trimmed = raw.trim_start();
    if trimmed.starts_with(['#', ';']) {
        return "";
    }
    let bytes = raw.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if (b == b'#' || b == b';') && i > 0 && bytes[i - 1].is_ascii_whitespace() {
            return &raw[..i];
        }
    }
    raw
}

#[cfg(test)]
mod tests {
    use mlua::{Lua, Value};

    use crate::api::{InstallCx, Scope, moosub_table};

    fn lua() -> Lua {
        let lua = Lua::new();
        let cx = InstallCx {
            scope: Scope::Plugin,
            config_dir: None,
        };
        lua.globals()
            .set("moosub", moosub_table(&lua, &cx).expect("table"))
            .expect("global");
        lua
    }

    fn eval<T: mlua::FromLua>(source: &str) -> T {
        lua().load(source).eval().expect("evaluates")
    }

    #[test]
    fn json_round_trips_values() {
        let text: String = eval(
            r#"return moosub.json.encode({id = 1, list = {1, 2.5, "x"}, empty = {}, no = moosub.json.null})"#,
        );
        assert_eq!(text, r#"{"empty":[],"id":1,"list":[1,2.5,"x"],"no":null}"#);
        let same: bool = eval(
            r#"local v = moosub.json.decode('{"a":[1,{"b":null}],"c":"é","d":2.0}')
            return v.a[1] == 1 and math.type(v.a[1]) == "integer"
              and v.a[2].b == moosub.json.null and v.c == "é" and math.type(v.d) == "float""#,
        );
        assert!(same);
    }

    #[test]
    fn json_refuses_what_it_cannot_write() {
        for source in [
            "moosub.json.encode(print)",
            "moosub.json.encode(0/0)",
            "moosub.json.encode({1, a = 2})",
            "local t = {} t[1] = t moosub.json.encode(t)",
        ] {
            let result = lua().load(source).exec();
            assert!(result.is_err(), "{source}");
        }
        let error = lua()
            .load("moosub.json.decode('{')")
            .exec()
            .expect_err("invalid");
        assert!(error.to_string().contains("json:"), "{error}");
    }

    #[test]
    fn json_null_is_a_field_of_the_module() {
        let null: Value = eval("return moosub.json.null");
        assert!(matches!(null, Value::LightUserData(p) if p.0.is_null()));
    }

    #[test]
    fn ini_reads_sections_comments_and_continuations() {
        let text = "# top\n[Remote]\nHost = gpubox  # my box\nuv: ~/bin/uv ; here\n\
                    list = a\n  b\n[other]\nx=1\n[Remote]\nsystem = posix\n";
        let ok: bool = eval(&format!(
            r#"local i = moosub.ini.parse({text:?})
            return i.Remote.host == "gpubox" and i.Remote.uv == "~/bin/uv"
              and i.Remote.list == "a\nb" and i.other.x == "1" and i.Remote.system == "posix""#
        ));
        assert!(ok);
    }

    #[test]
    fn ini_names_the_bad_line_and_ignores_a_missing_file() {
        let error = lua()
            .load("moosub.ini.parse('[a]\\nnonsense')")
            .exec()
            .expect_err("bad line");
        assert!(error.to_string().contains("line 2"), "{error}");
        let error = lua().load("moosub.ini.parse('k = 1')").exec();
        assert!(error.is_err());
        let empty: bool = eval(r#"return next(moosub.ini.read("/nonexistent/x.ini")) == nil"#);
        assert!(empty);
    }
}
