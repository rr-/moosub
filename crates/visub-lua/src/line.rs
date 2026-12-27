//! Lines as Lua sees them: read lazily, field by field, and never copied
//! whole into a table.
//!
//! A line has the names Aegisub's Lua gives it: `text`, `start_time`,
//! `end_time` (ms), `style`, `actor`, `layer`, `margin_l`, `margin_r`,
//! `margin_v`, `effect`, plus `comment`, `note` and `postprocess`. A
//! script's line also has `language`, `info` (the Script Info),
//! `style_info` (its style, or nil) and `play_res` (`{x =, y =}`).

use std::sync::Arc;

use mlua::{IntoLua as _, Lua, MetaMethod, Result, Table, UserData, UserDataMethods, Value};
use visub_core::document::subtitle::{LineKind, SubtitleLine};
use visub_core::document::{AssStyle, OrderedMap};

/// `PlayResX` and `PlayResY` when the Script Info doesn't say.
const DEFAULT_PLAY_RES: (i64, i64) = (384, 288);

/// A line of a document, shared with it: holding one costs a count, and
/// editing the document afterwards leaves it as it was read.
#[derive(Debug, Clone)]
pub(crate) struct LineView(pub Arc<SubtitleLine>);

impl UserData for LineView {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::Index, |lua, this, key: mlua::String| {
            field(lua, &this.0, &key.to_str()?)
        });
    }
}

/// The line a document script is given, borrowed for the call.
pub(crate) struct ScriptLine<'a> {
    pub line: &'a SubtitleLine,
    /// The owner's `[Script Info]`.
    pub info: &'a OrderedMap<String>,
    pub language: &'a str,
    pub style: Option<&'a AssStyle>,
}

impl UserData for ScriptLine<'_> {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::Index, |lua, this, key: mlua::String| {
            let key = key.to_str()?;
            match &*key {
                "language" => this.language.into_lua(lua),
                "info" => lua
                    .create_table_from(this.info.iter().map(|(k, v)| (k, v.as_str())))
                    .map(Value::Table),
                "style_info" => this.style.map_or(Ok(Value::Nil), |s| style_table(lua, s)),
                "play_res" => {
                    let info = this.info;
                    let read = |name: &str, default: i64| {
                        info.get(name)
                            .and_then(|v| v.trim().parse().ok())
                            .unwrap_or(default)
                    };
                    let table = lua.create_table()?;
                    table.set("x", read("PlayResX", DEFAULT_PLAY_RES.0))?;
                    table.set("y", read("PlayResY", DEFAULT_PLAY_RES.1))?;
                    Ok(Value::Table(table))
                }
                key if EVENT_FIELDS.contains(&key) => field(lua, this.line, key),
                _ => Ok(Value::Nil),
            }
        });
    }
}

/// The fields a script reads and an event sets, Python's `Event`: what
/// the cache keys and keeps, so a fresh result and a stored one agree.
const EVENT_FIELDS: &[&str] = &[
    "text",
    "start_time",
    "end_time",
    "style",
    "actor",
    "layer",
    "margin_l",
    "margin_r",
    "margin_v",
    "effect",
];

/// A field of `line` by its Lua name; nil for a name lines don't have.
/// Plugins read all of them; scripts only [`EVENT_FIELDS`].
pub(crate) fn field(lua: &Lua, line: &SubtitleLine, key: &str) -> Result<Value> {
    match key {
        "text" => line.text.as_str().into_lua(lua),
        "start_time" => line.start_time_ms.into_lua(lua),
        "end_time" => line.end_time_ms.into_lua(lua),
        "style" => (*line.style).into_lua(lua),
        "actor" => line.actor.as_str().into_lua(lua),
        "layer" => line.layer.into_lua(lua),
        "margin_l" => line.margin_l.into_lua(lua),
        "margin_r" => line.margin_r.into_lua(lua),
        "margin_v" => line.margin_v.into_lua(lua),
        "effect" => line.extras().effect.as_str().into_lua(lua),
        "postprocess" => line.extras().postprocess.as_str().into_lua(lua),
        "note" => line.note.as_str().into_lua(lua),
        "comment" => (line.kind == LineKind::Comment).into_lua(lua),
        _ => Ok(Value::Nil),
    }
}

pub(crate) fn style_table(lua: &Lua, style: &AssStyle) -> Result<Value> {
    let table = lua.create_table()?;
    table.set("name", style.name.as_str())?;
    table.set("font_name", style.font_name.as_str())?;
    table.set("font_size", style.font_size)?;
    for (name, colour) in [
        ("primary_colour", &style.primary_colour),
        ("secondary_colour", &style.secondary_colour),
        ("outline_colour", &style.outline_colour),
        ("back_colour", &style.back_colour),
    ] {
        table.set(name, colour.as_str())?;
    }
    for (name, flag) in [
        ("bold", style.bold),
        ("italic", style.italic),
        ("underline", style.underline),
        ("strike_out", style.strike_out),
    ] {
        table.set(name, flag != 0)?;
    }
    for (name, number) in [
        ("scale_x", style.scale_x),
        ("scale_y", style.scale_y),
        ("spacing", style.spacing),
        ("angle", style.angle),
        ("outline", style.outline),
        ("shadow", style.shadow),
    ] {
        table.set(name, number)?;
    }
    for (name, number) in [
        ("border_style", style.border_style),
        ("alignment", style.alignment),
        ("margin_l", style.margin_l),
        ("margin_r", style.margin_r),
        ("margin_v", style.margin_v),
        ("encoding", style.encoding),
    ] {
        table.set(name, number)?;
    }
    Ok(Value::Table(table))
}

/// Sets the fields `fields` names on `line`; an error names a field lines
/// don't have or a value of the wrong type.
pub(crate) fn apply(line: &mut SubtitleLine, fields: &Table) -> std::result::Result<(), String> {
    for pair in fields.pairs::<String, Value>() {
        let (key, value) = pair.map_err(|e| e.to_string())?;
        set(line, &key, &value).map_err(|wanted| format!("{key} wants {wanted}"))?;
    }
    Ok(())
}

fn set(line: &mut SubtitleLine, key: &str, value: &Value) -> std::result::Result<(), &'static str> {
    let text = |value: &Value| {
        value
            .as_string()
            .map(mlua::String::to_string_lossy)
            .ok_or("a string")
    };
    let int = |value: &Value| value.as_i64().ok_or("an integer");
    let int32 = |value: &Value| {
        value
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or("an integer")
    };
    match key {
        "text" => line.text = text(value)?,
        "start_time" => line.start_time_ms = int(value)?,
        "end_time" => line.end_time_ms = int(value)?,
        "style" => line.style = Arc::from(text(value)?),
        "actor" => line.actor = text(value)?,
        "layer" => line.layer = int32(value)?,
        "margin_l" => line.margin_l = int32(value)?,
        "margin_r" => line.margin_r = int32(value)?,
        "margin_v" => line.margin_v = int32(value)?,
        "effect" => line.extras_mut().effect = text(value)?,
        "postprocess" => line.extras_mut().postprocess = text(value)?,
        "note" => line.note = text(value)?,
        "comment" => {
            let comment = value.as_boolean().ok_or("a boolean")?;
            line.kind = if comment {
                LineKind::Comment
            } else {
                LineKind::Dialogue
            };
        }
        _ => return Err("nothing: lines have no such field"),
    }
    Ok(())
}

/// A new dialogue line holding only `source`'s [`EVENT_FIELDS`], as
/// Python's `_subtitle_line` builds one.
fn keyed_copy(source: &SubtitleLine) -> SubtitleLine {
    let mut event = SubtitleLine::with_text(&source.text);
    event.start_time_ms = source.start_time_ms;
    event.end_time_ms = source.end_time_ms;
    event.style = Arc::clone(&source.style);
    event.actor.clone_from(&source.actor);
    event.layer = source.layer;
    event.margin_l = source.margin_l;
    event.margin_r = source.margin_r;
    event.margin_v = source.margin_v;
    let effect = &source.extras().effect;
    if !effect.is_empty() {
        event.extras_mut().effect.clone_from(effect);
    }
    event
}

/// What a script returned, as events: a list of tables with a `text`,
/// whose other fields default to `source`'s.
pub(crate) fn events(
    source: &SubtitleLine,
    value: Value,
) -> std::result::Result<Vec<SubtitleLine>, String> {
    let Value::Table(list) = value else {
        return Err(format!("returned {}, not events", value.type_name()));
    };
    // raw reads: the time limit is off by now, and an `__index` could loop
    if has_text(&list) {
        return Err("returned one event, not a list of them".to_owned());
    }
    let mut events = Vec::with_capacity(list.raw_len());
    for (at, item) in list.sequence_values::<Value>().enumerate() {
        let item = item.map_err(|e| e.to_string())?;
        let Value::Table(fields) = item else {
            return Err(format!(
                "event {} is {}, not a table",
                at + 1,
                item.type_name()
            ));
        };
        if !has_text(&fields) {
            return Err(format!("event {} has no text", at + 1));
        }
        let mut event = keyed_copy(source);
        for pair in fields.pairs::<String, Value>() {
            let (key, value) = pair.map_err(|e| e.to_string())?;
            let wanted = if EVENT_FIELDS.contains(&key.as_str()) {
                set(&mut event, &key, &value).err()
            } else {
                Some("nothing: events have no such field")
            };
            if let Some(wanted) = wanted {
                return Err(format!("event {}: {key} wants {wanted}", at + 1));
            }
        }
        events.push(event);
    }
    Ok(events)
}

fn has_text(table: &Table) -> bool {
    !matches!(table.raw_get::<Value>("text"), Ok(Value::Nil) | Err(_))
}

/// A view of a document's lines, `lines[i]` from 1, `#lines`, `ipairs`:
/// each line is shared as it is read, the list itself is never copied.
pub(crate) struct Lines<'a>(pub &'a [Arc<SubtitleLine>]);

impl UserData for Lines<'_> {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::Index, |_, this, at: i64| {
            Ok(usize::try_from(at - 1)
                .ok()
                .and_then(|at| this.0.get(at))
                .map(|line| LineView(Arc::clone(line))))
        });
        methods.add_meta_method(MetaMethod::Len, |_, this, ()| Ok(this.0.len()));
    }
}
