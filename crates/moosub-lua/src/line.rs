//! Lines as Lua sees them: read lazily, field by field, and never copied
//! whole into a table.
//!
//! A line has the names Aegisub's Lua gives it: `text`, `start_time`,
//! `end_time` (ms), `style`, `actor`, `layer`, `margin_l`, `margin_r`,
//! `margin_v`, `effect`, plus `comment`, `note` and `postprocess`. A
//! script's line also has `language`, `info` (the Script Info),
//! `style_info` (its style, or nil), `play_res` (`{x =, y =}`), `video`
//! and `video_crop`, and `line:with{...}` copies it with fields replaced
//! (Python's `dataclasses.replace`).

use std::rc::Rc;
use std::sync::Arc;

use mlua::{IntoLua as _, Lua, MetaMethod, Result, Table, UserData, UserDataMethods, Value};
use moosub_core::document::languages::{self, NEUTRAL, NOTE};
use moosub_core::document::subtitle::{LineKind, SubtitleLine};
use moosub_core::document::{AssStyle, OrderedMap};
use moosub_core::media::video_crop::Crop;

use crate::api::{Class, Group, Scope, lua_api, lua_fields};

/// Lines, events and styles as scripts and plugins see them.
pub(crate) const LINES: Group = Group {
    title: "Lines and styles",
    module: "moosub",
    doc: "Lines have the field names Aegisub's Lua gives them. Times are \
          integers in milliseconds from the start of the video, and a \
          table that sets a time or another integer field must hold a Lua \
          integer: `x / 2` is a float, refused even when whole, so write \
          `x // 2` or `math.floor(x / 2)`. Text is \
          UTF-8, with ASS override tags and `\\N` line breaks as written in \
          the file. A line is read field by field as a script asks, never \
          copied whole into a table.",
    aliases: &[],
    functions: &[],
    fields: &[],
    classes: &[
        Class {
            name: "moosub.ScriptLine",
            scope: Scope::Script,
            since: 1,
            doc: "The line a postprocess function is called with, read-only. \
                  `text` is the line's text in the language being exported. \
                  It is valid only during the call: copy the values a \
                  script wants to keep.",
            fields: lua_fields![scope Script since 1;
                /// The text in the language being exported.
                text: "string",
                /// When it starts, in ms.
                start_time: "integer",
                /// When it ends, in ms.
                end_time: "integer",
                /// Its style's name.
                style: "string",
                /// Its actor (speaker) name; `""` when none.
                actor: "string",
                /// Its layer: higher layers draw on top.
                layer: "integer",
                /// Its left margin in pixels; 0 means the style's.
                margin_l: "integer",
                /// Its right margin in pixels; 0 means the style's.
                margin_r: "integer",
                /// Its vertical margin in pixels; 0 means the style's.
                margin_v: "integer",
                /// Its ASS `Effect` field; `""` when none.
                effect: "string",
                /// The language being exported, as the document's `Languages`
                /// name it: `"en"`, `"pl"`.
                language: "string",
                /// The document's `[Script Info]`, key to value, as written.
                info: "table<string, string>",
                /// The line's style; nil when the document has no style of
                /// that name.
                style_info: "moosub.Style?",
                /// The script's resolution, `PlayResX` and `PlayResY`
                /// (384 by 288 when the document doesn't say).
                play_res: "moosub.PlayRes";
                scope Script since 2;
                /// The document's video file, as its `Video File` header
                /// names it and resolved against the document's folder; nil
                /// when it names none.
                video: "string?",
                /// The picture in the video, from the `Video Crop` header
                /// (its includes' counted); nil when there's none or it isn't
                /// `W:H:X:Y`.
                video_crop: "moosub.Crop?",
            ],
            methods: lua_api! {
                /// A copy of the line with the fields `fields` names replaced,
                /// as Python's `dataclasses.replace(line, ...)`: for handing
                /// another function the line with, say, another text.
                ///
                /// Only the fields an event has can be replaced; the copy
                /// keeps the line's `language`, `info`, `style_info`,
                /// `play_res`, `video` and `video_crop`, and stays valid
                /// after the call. `style_info` stays the original line's
                /// even when `style` is replaced, as in Python.
                fn "with"(
                    /// The fields to replace, by name.
                    fields: "moosub.LineEdit",
                ) -> (
                    /// The copy.
                    line: "moosub.ScriptLine",
                )
                errors "When `fields` names a field events don't have, or \
                       gives one a value of the wrong type (a float in an \
                       integer field, `1000.0` included)."
                example "local _, rest = moosub.split_tags(line.text)
            local bare = line:with{text = rest}"
                scope Script since 2;
            },
        },
        Class {
            name: "moosub.Event",
            scope: Scope::Script,
            since: 1,
            doc: "One line a postprocess function returns, as a table. Only \
                  `text` is needed: a field left out takes the value of \
                  the line the function was called with, so `{text = \
                  \"x\"}` is the line with another text. A field events \
                  don't have (such as `note`) is an error, and so is a \
                  float in an integer field (`1000.0` included).",
            fields: lua_fields![scope Script since 1;
                /// The event's text, with any override tags.
                text: "string",
                /// When it starts, in ms.
                start_time: "integer?",
                /// When it ends, in ms.
                end_time: "integer?",
                /// Its style's name.
                style: "string?",
                /// Its actor name.
                actor: "string?",
                /// Its layer.
                layer: "integer?",
                /// Its left margin in pixels.
                margin_l: "integer?",
                /// Its right margin in pixels.
                margin_r: "integer?",
                /// Its vertical margin in pixels.
                margin_v: "integer?",
                /// Its ASS `Effect` field.
                effect: "string?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Line",
            scope: Scope::Both,
            since: 1,
            doc: "A line of the document, read-only: what `cx:line(i)` and \
                  `context.lines[i]` give. It keeps the line as it was when \
                  read; editing the document afterwards doesn't change it. \
                  Unlike `moosub.ScriptLine`, `text` is the line's text in \
                  the language being edited.",
            fields: lua_fields![scope Both since 1;
                /// Its text.
                text: "string",
                /// When it starts, in ms.
                start_time: "integer",
                /// When it ends, in ms.
                end_time: "integer",
                /// Its style's name.
                style: "string",
                /// Its actor name; `""` when none.
                actor: "string",
                /// Its layer.
                layer: "integer",
                /// Its left margin in pixels; 0 means the style's.
                margin_l: "integer",
                /// Its right margin in pixels; 0 means the style's.
                margin_r: "integer",
                /// Its vertical margin in pixels; 0 means the style's.
                margin_v: "integer",
                /// Its ASS `Effect` field.
                effect: "string",
                /// The postprocess call it names, as written: `"f(dy=7)"`;
                /// `""` when none.
                postprocess: "string",
                /// Its translator's note; `""` when none.
                note: "string",
                /// Whether it's a comment rather than dialogue.
                comment: "boolean";
                scope Both since 2;
                /// Its event type, as the file writes it: `"Dialogue"`,
                /// `"Comment"`, or another type kept as it was.
                kind: "string";
                scope Plugin since 1;
                /// Its text in each language of a multilingual document,
                /// by language, without the empty ones: the language
                /// edited and the others alike (`text` is the one edited).
                /// Empty in a single-language document.
                texts: "table<string, string>",
                /// Its text for every language without its own; `""` when
                /// none.
                neutral: "string";
                scope Plugin since 2;
                /// Its translator's note itself. `note` is what the side
                /// column shows, which is the note only while it shows
                /// the notes (always in a single-language document);
                /// this is the note whatever it shows. `""` when none.
                own_note: "string",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.LineFields",
            scope: Scope::Plugin,
            since: 1,
            doc: "The fields `cx:edit` and `cx:insert` set, as a table: any \
                  of `moosub.Line`'s. A name lines don't have, or a value of \
                  the wrong type, is an error; a float in an integer field \
                  (`1000.0` included) is the wrong type.",
            fields: lua_fields![scope Plugin since 1;
                /// Its text.
                text: "string?",
                /// When it starts, in ms.
                start_time: "integer?",
                /// When it ends, in ms.
                end_time: "integer?",
                /// Its style's name.
                style: "string?",
                /// Its actor name.
                actor: "string?",
                /// Its layer.
                layer: "integer?",
                /// Its left margin in pixels.
                margin_l: "integer?",
                /// Its right margin in pixels.
                margin_r: "integer?",
                /// Its vertical margin in pixels.
                margin_v: "integer?",
                /// Its ASS `Effect` field.
                effect: "string?",
                /// The postprocess call it names.
                postprocess: "string?",
                /// Its translator's note.
                note: "string?",
                /// Whether it's a comment rather than dialogue.
                comment: "boolean?";
                scope Plugin since 2;
                /// Its event type: `"Dialogue"`, `"Comment"`, or another.
                kind: "string?";
                scope Plugin since 1;
                /// Languages' texts to set, by language: a language not
                /// named keeps its text and `""` removes one. An error in
                /// a single-language document, and with `text` or `note`.
                texts: "table<string, string>?",
                /// Its text for every language without its own.
                neutral: "string?";
                scope Plugin since 2;
                /// Its translator's note itself; see `moosub.Line`. An
                /// error with `note`.
                own_note: "string?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Style",
            scope: Scope::Both,
            since: 1,
            doc: "A style of the document's `[V4+ Styles]`, as a table of \
                  its fields. Colours are ASS colour strings as written \
                  (`\"&H00FFFFFF\"`, alpha then blue, green, red).",
            fields: lua_fields![scope Both since 1;
                /// Its name.
                name: "string",
                /// Its font family.
                font_name: "string",
                /// Its font size.
                font_size: "number",
                /// The fill colour (`\1c`).
                primary_colour: "string",
                /// The karaoke colour (`\2c`).
                secondary_colour: "string",
                /// The border colour (`\3c`).
                outline_colour: "string",
                /// The shadow colour (`\4c`).
                back_colour: "string",
                /// Bold.
                bold: "boolean",
                /// Italic.
                italic: "boolean",
                /// Underlined.
                underline: "boolean",
                /// Struck out.
                strike_out: "boolean",
                /// Horizontal scale, in percent.
                scale_x: "number",
                /// Vertical scale, in percent.
                scale_y: "number",
                /// Extra space between letters, in pixels.
                spacing: "number",
                /// Rotation about the z axis, in degrees.
                angle: "number",
                /// Border width, in pixels.
                outline: "number",
                /// Shadow distance, in pixels.
                shadow: "number",
                /// 1 for a border and shadow, 3 for an opaque box.
                border_style: "integer",
                /// Numpad alignment, 1 to 9 (`\an`).
                alignment: "integer",
                /// Left margin, in pixels.
                margin_l: "integer",
                /// Right margin, in pixels.
                margin_r: "integer",
                /// Vertical margin, in pixels.
                margin_v: "integer",
                /// The font's character set, as ASS numbers it.
                encoding: "integer",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.PlayRes",
            scope: Scope::Script,
            since: 1,
            doc: "The script's resolution: the coordinates `\\pos` and the \
                  margins are in.",
            fields: lua_fields![scope Script since 1;
                /// `PlayResX`.
                x: "integer",
                /// `PlayResY`.
                y: "integer",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Crop",
            scope: Scope::Script,
            since: 2,
            doc: "A rectangle of the video file, in its pixels: the part \
                  `Video Crop: W:H:X:Y` says is the picture.",
            fields: lua_fields![scope Script since 2;
                /// Its left edge.
                x: "integer",
                /// Its top edge.
                y: "integer",
                /// Its width.
                width: "integer",
                /// Its height.
                height: "integer",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.LineEdit",
            scope: Scope::Script,
            since: 2,
            doc: "The fields `line:with` replaces, as a table: any of an \
                  event's.",
            fields: lua_fields![scope Script since 2;
                /// The text.
                text: "string?",
                /// When it starts, in ms.
                start_time: "integer?",
                /// When it ends, in ms.
                end_time: "integer?",
                /// Its style's name.
                style: "string?",
                /// Its actor name.
                actor: "string?",
                /// Its layer.
                layer: "integer?",
                /// Its left margin in pixels.
                margin_l: "integer?",
                /// Its right margin in pixels.
                margin_r: "integer?",
                /// Its vertical margin in pixels.
                margin_v: "integer?",
                /// Its ASS `Effect` field.
                effect: "string?",
            ],
            methods: &[],
        },
    ],
};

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
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScriptLine<'a> {
    pub line: &'a SubtitleLine,
    /// The owner's `[Script Info]`.
    pub info: &'a OrderedMap<String>,
    pub language: &'a str,
    pub style: Option<&'a AssStyle>,
    /// The owner's video file, resolved.
    pub video: Option<&'a str>,
    pub video_crop: Option<Crop>,
}

impl ScriptLine<'_> {
    fn index(self, lua: &Lua, key: &str) -> Result<Value> {
        match key {
            "language" => self.language.into_lua(lua),
            "info" => lua
                .create_table_from(self.info.iter().map(|(k, v)| (k, v.as_str())))
                .map(Value::Table),
            "style_info" => self.style.map_or(Ok(Value::Nil), |s| style_table(lua, s)),
            "play_res" => {
                let info = self.info;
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
            "video" => self.video.into_lua(lua),
            "video_crop" => self.video_crop.map_or(Ok(Value::Nil), |crop| {
                let table = lua.create_table()?;
                table.set("x", crop.x)?;
                table.set("y", crop.y)?;
                table.set("width", crop.width)?;
                table.set("height", crop.height)?;
                Ok(Value::Table(table))
            }),
            // scripts see a line's breaks as `\N`, as Python's scripting does
            "text" => self.line.text.replace('\n', "\\N").into_lua(lua),
            key if EVENT_FIELDS.contains(&key) => field(lua, self.line, key),
            _ => Ok(Value::Nil),
        }
    }

    /// `line:with{...}`: an owned copy with `fields` set, sharing `rest`
    /// when the line is a copy already.
    fn with(self, rest: Option<&Rc<Rest>>, fields: &Table) -> Result<CopiedLine> {
        let mut line = self.line.clone();
        set_event_fields(&mut line, fields)
            .map_err(|error| mlua::Error::runtime(format!("with: {error}")))?;
        let rest = rest.map_or_else(
            || {
                Rc::new(Rest {
                    info: self.info.clone(),
                    language: self.language.to_owned(),
                    style: self.style.cloned(),
                    video: self.video.map(str::to_owned),
                    video_crop: self.video_crop,
                })
            },
            Rc::clone,
        );
        Ok(CopiedLine { line, rest })
    }
}

impl UserData for ScriptLine<'_> {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("with", |_, this, fields: Table| this.with(None, &fields));
        methods.add_meta_method(MetaMethod::Index, |lua, this, key: mlua::String| {
            this.index(lua, &key.to_str()?)
        });
    }
}

/// What a [`CopiedLine`] keeps of the line it copies besides its fields,
/// shared by the copies of copies.
#[derive(Debug)]
pub(crate) struct Rest {
    info: OrderedMap<String>,
    language: String,
    style: Option<AssStyle>,
    video: Option<String>,
    video_crop: Option<Crop>,
}

/// A script line `line:with{...}` made: owned, so it outlives the call.
#[derive(Debug)]
pub(crate) struct CopiedLine {
    line: SubtitleLine,
    rest: Rc<Rest>,
}

impl CopiedLine {
    fn view(&self) -> ScriptLine<'_> {
        ScriptLine {
            line: &self.line,
            info: &self.rest.info,
            language: &self.rest.language,
            style: self.rest.style.as_ref(),
            video: self.rest.video.as_deref(),
            video_crop: self.rest.video_crop,
        }
    }
}

impl UserData for CopiedLine {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("with", |_, this, fields: Table| {
            this.view().with(Some(&this.rest), &fields)
        });
        methods.add_meta_method(MetaMethod::Index, |lua, this, key: mlua::String| {
            this.view().index(lua, &key.to_str()?)
        });
    }
}

/// Every field a line answers to, the list [`field`] and [`set`] are
/// written against: a name outside it reads as nil and can't be set,
/// whatever their matches say.
pub(crate) const LINE_FIELDS: &[&str] = &[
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
    "postprocess",
    "note",
    "comment",
    "kind",
    "texts",
    "neutral",
    "own_note",
];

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
    if !LINE_FIELDS.contains(&key) {
        return Ok(Value::Nil);
    }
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
        "kind" => line.kind.as_str().into_lua(lua),
        "texts" => {
            let texts = lua.create_table()?;
            if line.view.is_some() {
                for (language, text) in line.entries() {
                    if language != NOTE && language != NEUTRAL {
                        texts.set(language, text)?;
                    }
                }
            }
            texts.into_lua(lua)
        }
        "neutral" => line.text_in(NEUTRAL).into_lua(lua),
        "own_note" => line.text_in(NOTE).into_lua(lua),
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

/// The `(name, value)` pairs of `fields`, checked as [`apply`] checks
/// them, for [`matches`].
pub(crate) fn wanted(fields: &Table) -> std::result::Result<Vec<(String, Value)>, String> {
    let mut wanted = Vec::new();
    for pair in fields.pairs::<String, Value>() {
        let (key, value) = pair.map_err(|e| e.to_string())?;
        // checked against a default line, so the error is `apply`'s
        let mut probe = SubtitleLine {
            view: Some(Arc::new((String::from("x"), NOTE.to_owned()))),
            ..SubtitleLine::default()
        };
        set(&mut probe, &key, &value).map_err(|wanted| format!("{key} wants {wanted}"))?;
        wanted.push((key, value));
    }
    Ok(wanted)
}

/// Whether `line` has every value of `wanted`, compared without copying
/// its fields into Lua.
pub(crate) fn matches(line: &SubtitleLine, wanted: &[(String, Value)]) -> bool {
    wanted.iter().all(|(key, value)| {
        let text = |field: &str| {
            value
                .as_string()
                .is_some_and(|s| *s.as_bytes() == *field.as_bytes())
        };
        let int = |field: i64| value.as_i64() == Some(field);
        match key.as_str() {
            "text" => text(&line.text),
            "start_time" => int(line.start_time_ms),
            "end_time" => int(line.end_time_ms),
            "style" => text(&line.style),
            "actor" => text(&line.actor),
            "layer" => int(line.layer.into()),
            "margin_l" => int(line.margin_l.into()),
            "margin_r" => int(line.margin_r.into()),
            "margin_v" => int(line.margin_v.into()),
            "effect" => text(&line.extras().effect),
            "postprocess" => text(&line.extras().postprocess),
            "note" => text(&line.note),
            "comment" => value.as_boolean() == Some(line.kind == LineKind::Comment),
            "kind" => text(line.kind.as_str()),
            "neutral" => text(line.text_in(NEUTRAL)),
            "own_note" => text(line.text_in(NOTE)),
            "texts" => value.as_table().is_some_and(|wanted| {
                wanted
                    .pairs::<String, String>()
                    .all(|pair| pair.is_ok_and(|(language, text)| line.text_in(&language) == text))
            }),
            _ => false,
        }
    })
}

/// Sets the fields `fields` names on `line`; an error names a field lines
/// don't have or a value of the wrong type.
pub(crate) fn apply(line: &mut SubtitleLine, fields: &Table) -> std::result::Result<(), String> {
    // which of the two would win depends on the table's order
    if fields.contains_key("comment").unwrap_or(false)
        && fields.contains_key("kind").unwrap_or(false)
    {
        return Err("set comment or kind, not both".to_owned());
    }
    let has = |key: &str| fields.contains_key(key).unwrap_or(false);
    if (has("texts") || has("neutral")) && (has("text") || has("note")) {
        return Err("set texts or neutral, not text or note".to_owned());
    }
    if has("own_note") && has("note") {
        return Err("set own_note or note, not both".to_owned());
    }
    for pair in fields.pairs::<String, Value>() {
        let (key, value) = pair.map_err(|e| e.to_string())?;
        set(line, &key, &value).map_err(|wanted| format!("{key} wants {wanted}"))?;
    }
    Ok(())
}

/// Sets `language`'s text (`""` removes it) on a multilingual `line`.
fn set_language_text(
    line: &mut SubtitleLine,
    changes: Vec<(String, String)>,
) -> std::result::Result<(), &'static str> {
    let view = line
        .view
        .clone()
        .ok_or("nothing: the document has a single language")?;
    let mut contents = line.contents();
    for (language, text) in changes {
        if language == NOTE || language.is_empty() {
            return Err("languages as keys, not \"note\" or \"\"");
        }
        contents.insert(language, text);
    }
    contents.retain(|_, text| !text.is_empty());
    languages::arrange(line, &view, contents);
    Ok(())
}

/// Sets the note itself, wherever the side column shows something else.
fn set_own_note(line: &mut SubtitleLine, note: String) {
    let Some(view) = line.view.clone() else {
        line.note = note;
        return;
    };
    let mut contents = line.contents();
    contents.insert(NOTE.to_owned(), note);
    contents.retain(|_, text| !text.is_empty());
    languages::arrange(line, &view, contents);
}

fn set(line: &mut SubtitleLine, key: &str, value: &Value) -> std::result::Result<(), &'static str> {
    const UNKNOWN: &str = "nothing: lines have no such field";
    if !LINE_FIELDS.contains(&key) {
        return Err(UNKNOWN);
    }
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
        "neutral" => set_language_text(line, vec![(NEUTRAL.to_owned(), text(value)?)])?,
        "own_note" => set_own_note(line, text(value)?),
        "texts" => {
            let table = value.as_table().ok_or("a table of strings by language")?;
            let changes = table
                .pairs::<String, String>()
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|_| "a table of strings by language")?;
            set_language_text(line, changes)?;
        }
        "kind" => {
            // written back as the event line's first word
            let kind = text(value)?;
            if kind.is_empty() || !kind.chars().all(char::is_alphanumeric) {
                return Err("a single word");
            }
            line.kind = LineKind::from(&*kind);
        }
        _ => return Err(UNKNOWN),
    }
    Ok(())
}

/// Sets the [`EVENT_FIELDS`] `fields` names on `line`; an error names a
/// field events don't have or a value of the wrong type.
fn set_event_fields(line: &mut SubtitleLine, fields: &Table) -> std::result::Result<(), String> {
    for pair in fields.pairs::<String, Value>() {
        let (key, value) = pair.map_err(|e| e.to_string())?;
        if !EVENT_FIELDS.contains(&key.as_str()) {
            return Err(format!("events have no field {key}"));
        }
        set(line, &key, &value).map_err(|wanted| format!("{key} wants {wanted}"))?;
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
        set_event_fields(&mut event, &fields)
            .map_err(|error| format!("event {}: {error}", at + 1))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_lua(fields: &str) -> std::result::Result<SubtitleLine, String> {
        let lua = Lua::new();
        let fields: Table = lua.load(format!("return {fields}")).eval().unwrap();
        let mut line = SubtitleLine::with_text("a");
        apply(&mut line, &fields).map(|()| line)
    }

    #[test]
    fn kind_is_one_word_and_not_set_with_comment() {
        let line = apply_lua(r#"{kind = "Comment"}"#).unwrap();
        assert_eq!(line.kind, LineKind::Comment);
        for bad in ["''", "'Two words'", "'Comment,0'", "'a\\nb'"] {
            let error = apply_lua(&format!("{{kind = {bad}}}")).unwrap_err();
            assert_eq!(error, "kind wants a single word", "{bad}");
        }
        let both = apply_lua(r#"{comment = false, kind = "Comment"}"#).unwrap_err();
        assert_eq!(both, "set comment or kind, not both");
    }

    /// A line of a document showing `en` with a `note` beside it.
    fn bilingual() -> SubtitleLine {
        let mut line = SubtitleLine::with_text("hello");
        line.view = Some(Arc::new(("en".to_owned(), NOTE.to_owned())));
        line.texts = vec![("ja".to_owned(), "konnichiwa".to_owned())];
        line.note = "greeting".to_owned();
        line
    }

    fn languages_of(lua: &Lua, line: &SubtitleLine) -> Vec<(String, String)> {
        let Value::Table(texts) = field(lua, line, "texts").unwrap() else {
            panic!("texts isn't a table");
        };
        let mut pairs: Vec<(String, String)> = texts.pairs().map(Result::unwrap).collect();
        pairs.sort();
        pairs
    }

    #[test]
    fn texts_lists_every_language_but_not_the_note_or_neutral() {
        let lua = Lua::new();
        let mut line = bilingual();
        line.texts.push((NEUTRAL.to_owned(), "all".to_owned()));
        line.texts.sort();
        assert_eq!(
            languages_of(&lua, &line),
            [
                ("en".to_owned(), "hello".to_owned()),
                ("ja".to_owned(), "konnichiwa".to_owned())
            ]
        );
        let neutral = field(&lua, &line, "neutral").unwrap();
        assert_eq!(neutral.as_string().unwrap().to_str().unwrap(), "all");
        assert!(languages_of(&lua, &SubtitleLine::with_text("a")).is_empty());
    }

    #[test]
    fn texts_and_neutral_set_languages_in_place() {
        let lua = Lua::new();
        let fields: Table = lua
            .load(r#"return {texts = {ja = "ohayo", fr = "salut", en = ""}, neutral = "~"}"#)
            .eval()
            .unwrap();
        let mut line = bilingual();
        apply(&mut line, &fields).unwrap();
        // `en` was the language shown and is now empty, so the line shows the neutral text
        assert_eq!(line.text_in("ja"), "ohayo");
        assert_eq!(line.text_in("fr"), "salut");
        assert_eq!(line.text_in("en"), "");
        assert_eq!(line.text_in(NEUTRAL), "~");
        assert_eq!(line.note, "greeting");
    }

    #[test]
    fn own_note_is_the_note_whatever_the_side_column_shows() {
        let lua = Lua::new();
        let text = |line: &SubtitleLine, key: &str| {
            field(&lua, line, key)
                .unwrap()
                .as_string()
                .map(|s| s.to_str().unwrap().to_owned())
                .unwrap()
        };
        let mut line = bilingual();
        assert_eq!(text(&line, "own_note"), "greeting");
        // the side column shows Japanese: `note` is that, the note is hidden
        let mut sided = bilingual();
        sided.view = Some(Arc::new(("en".to_owned(), "ja".to_owned())));
        sided.note = "konnichiwa".to_owned();
        sided.texts = vec![(NOTE.to_owned(), "greeting".to_owned())];
        assert_eq!(text(&sided, "note"), "konnichiwa");
        assert_eq!(text(&sided, "own_note"), "greeting");
        let fields: Table = lua
            .load(r#"return {own_note = "heard: hi"}"#)
            .eval()
            .unwrap();
        apply(&mut sided, &fields).unwrap();
        assert_eq!(text(&sided, "own_note"), "heard: hi");
        assert_eq!(text(&sided, "note"), "konnichiwa");
        apply(&mut line, &fields).unwrap();
        assert_eq!(line.note, "heard: hi");
        // a single-language line has the one note
        let mut single = SubtitleLine::with_text("a");
        apply(&mut single, &fields).unwrap();
        assert_eq!(single.note, "heard: hi");
        assert_eq!(
            apply_lua("{own_note = 'a', note = 'b'}").unwrap_err(),
            "set own_note or note, not both"
        );
    }

    #[test]
    fn texts_are_refused_where_they_cannot_apply() {
        let cases = [
            (
                "{texts = {ja = 'x'}}",
                "texts wants nothing: the document has a single language",
            ),
            (
                "{neutral = 'x', text = 'y'}",
                "set texts or neutral, not text or note",
            ),
        ];
        for (fields, wanted) in cases {
            assert_eq!(apply_lua(fields).unwrap_err(), wanted, "{fields}");
        }
        let lua = Lua::new();
        for (fields, wanted) in [
            ("{texts = {note = 'x'}}", "texts wants languages as keys"),
            (
                "{texts = 'x'}",
                "texts wants a table of strings by language",
            ),
        ] {
            let table: Table = lua.load(format!("return {fields}")).eval().unwrap();
            let error = apply(&mut bilingual(), &table).unwrap_err();
            assert!(error.starts_with(wanted), "{error}");
        }
    }
}
