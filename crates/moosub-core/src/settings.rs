//! Port of bubblesub2/settings.py: the editor's settings, their on-disk
//! file and the `:set <name> <value>` lookup by name.
//!
//! [`Settings`] is plain data: every setting is a `pub` field of its own
//! type, read and assigned directly (`settings.scrolloff = 2`), and every
//! colour a widget paints is its own [`Color`] field of
//! [`UiPaletteSettings`] (or an xterm index of [`TerminalPaletteSettings`]).
//! The palettes are `Copy`, so a theme switch moves them as a whole.
//!
//! The names exist for the ex-commands, which resolve a setting from what
//! the user typed, and for the file (`palette.ui.window_bg = #1e1e1e`).
//! Each field is declared once, in `settings_group!`, which writes the
//! struct, its defaults and a registry [`Entry`] with typed accessors;
//! [`get_by_name`](Settings::get_by_name) and friends look an entry up and
//! never hold a value as text.
//!
//! Notifying: a struct with `pub` fields can't see assignments, so the
//! owner of the editor's settings is a [`SettingsStore`]. It derefs to
//! `&Settings` for reading, and changes go through
//! [`edit`](SettingsStore::edit) (a closure that assigns fields; what
//! changed, compared afterwards, is clamped to each field's `min` and
//! queued as [`SettingChanged`] events in an [`Outbox`] that the owner
//! dispatches on its `EventBus`) or [`set_by_name`](SettingsStore::set_by_name).
//!
//! Differences from Python:
//! - Colours are parsed to [`Color`] and written lower case
//!   (`#ABCDEF` is read as `#abcdef`); terminal colours are `u8`
//!   (0-255), so `palette.term.bg = 300` is refused rather than kept.
//! - Python's assignment of the current theme name to `theme` still emits;
//!   through `edit` it does not (nothing changed that a diff could see), but
//!   [`set_by_name`](SettingsStore::set_by_name) of `theme` always does,
//!   which is the path `:set theme` and `:theme` take.
//! - Palette fields changed through `edit` emit one event each (Python's
//!   nested assignment emits none); applying a theme file emits one
//!   `theme` event, as Python does.
//! - Loading a file returns its warnings (`path:line: message, skipping`)
//!   instead of logging them; the file is written atomically.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::ops::Deref;
use std::path::Path;
use std::sync::LazyLock;

use crate::config::write_atomic;
use crate::event_hook::Outbox;
use crate::pytext::{PyFloat, splitlines};

/// Settings that no longer exist: a saved config that still has them
/// loads without a warning, and loses them on its next save.
const RETIRED: [&str; 2] = ["mcp_server", "mcp_port"];

// ---- colours and values ---------------------------------------------------

/// `#rrggbb` or `#rrggbbaa`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// None for the six-digit form, which is opaque.
    pub a: Option<u8>,
}

const fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

impl Color {
    pub const fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if !(bytes.len() == 7 || bytes.len() == 9) || bytes[0] != b'#' {
            return None;
        }
        let mut channels = [0u8; 4];
        let mut at = 0;
        while at * 2 + 1 < bytes.len() - 1 {
            let (Some(high), Some(low)) =
                (hex_digit(bytes[1 + at * 2]), hex_digit(bytes[2 + at * 2]))
            else {
                return None;
            };
            channels[at] = high << 4 | low;
            at += 1;
        }
        Some(Self {
            r: channels[0],
            g: channels[1],
            b: channels[2],
            a: if bytes.len() == 9 {
                Some(channels[3])
            } else {
                None
            },
        })
    }

    /// For defaults: a bad literal stops the build.
    const fn literal(text: &str) -> Self {
        match Self::parse(text) {
            Some(color) => color,
            None => panic!("not a #rrggbb[aa] colour"),
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)?;
        match self.a {
            Some(a) => write!(out, "{a:02x}"),
            None => Ok(()),
        }
    }
}

/// Whether `value` is `#rrggbb` or `#rrggbbaa`.
pub fn is_valid_color(value: &str) -> bool {
    Color::parse(value).is_some()
}

macro_rules! color {
    ($text:literal) => {{
        const COLOR: Color = Color::literal($text);
        COLOR
    }};
}

/// What a setting's value is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int,
    Float,
    Text,
    Color,
    /// An xterm-256 colour index.
    Xterm,
}

/// A setting's value, for the ex-commands, events and the file.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Color(Color),
    Xterm(u8),
}

/// As Python prints it: `True`, `15.0`, `#1e1e1e`.
impl fmt::Display for Value {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(true) => out.write_str("True"),
            Self::Bool(false) => out.write_str("False"),
            Self::Int(value) => write!(out, "{value}"),
            Self::Float(value) => write!(out, "{}", PyFloat(*value)),
            Self::Text(value) => out.write_str(value),
            Self::Color(value) => write!(out, "{value}"),
            Self::Xterm(value) => write!(out, "{value}"),
        }
    }
}

/// A field type a setting can have.
trait SettingType: Clone + PartialEq {
    const KIND: Kind;
    fn to_value(&self) -> Value;
    /// [`SettingType::to_value`] that moves the value instead of copying it.
    fn into_value(self) -> Value;
    fn from_value(value: Value) -> Option<Self>;
    fn parse(raw: &str) -> Option<Self>;
    fn at_least(self, _min: f64) -> Self {
        self
    }
}

impl SettingType for bool {
    const KIND: Kind = Kind::Bool;
    fn to_value(&self) -> Value {
        Value::Bool(*self)
    }
    fn into_value(self) -> Value {
        Value::Bool(self)
    }
    fn from_value(value: Value) -> Option<Self> {
        match value {
            Value::Bool(value) => Some(value),
            _ => None,
        }
    }
    fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let is = |words: [&str; 4]| words.iter().any(|word| raw.eq_ignore_ascii_case(word));
        if is(["1", "true", "yes", "on"]) {
            Some(true)
        } else if is(["0", "false", "no", "off"]) {
            Some(false)
        } else {
            None
        }
    }
}

impl SettingType for i64 {
    const KIND: Kind = Kind::Int;
    fn to_value(&self) -> Value {
        Value::Int(*self)
    }
    fn into_value(self) -> Value {
        Value::Int(self)
    }
    fn from_value(value: Value) -> Option<Self> {
        match value {
            Value::Int(value) => Some(value),
            _ => None,
        }
    }
    fn parse(raw: &str) -> Option<Self> {
        raw.trim().parse().ok()
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "minimums are small whole numbers"
    )]
    fn at_least(self, min: f64) -> Self {
        self.max(min as Self)
    }
}

impl SettingType for f64 {
    const KIND: Kind = Kind::Float;
    fn to_value(&self) -> Value {
        Value::Float(*self)
    }
    fn into_value(self) -> Value {
        Value::Float(self)
    }
    fn from_value(value: Value) -> Option<Self> {
        match value {
            Value::Float(value) => Some(value),
            _ => None,
        }
    }
    fn parse(raw: &str) -> Option<Self> {
        raw.trim().parse().ok()
    }
    fn at_least(self, min: f64) -> Self {
        self.max(min)
    }
}

impl SettingType for String {
    const KIND: Kind = Kind::Text;
    fn to_value(&self) -> Value {
        Value::Text(self.clone())
    }
    fn into_value(self) -> Value {
        Value::Text(self)
    }
    fn from_value(value: Value) -> Option<Self> {
        match value {
            Value::Text(value) => Some(value),
            _ => None,
        }
    }
    fn parse(raw: &str) -> Option<Self> {
        Some(raw.to_owned())
    }
}

impl SettingType for Color {
    const KIND: Kind = Kind::Color;
    fn to_value(&self) -> Value {
        Value::Color(*self)
    }
    fn into_value(self) -> Value {
        Value::Color(self)
    }
    fn from_value(value: Value) -> Option<Self> {
        match value {
            Value::Color(value) => Some(value),
            _ => None,
        }
    }
    fn parse(raw: &str) -> Option<Self> {
        Self::parse(raw)
    }
}

impl SettingType for u8 {
    const KIND: Kind = Kind::Xterm;
    fn to_value(&self) -> Value {
        Value::Xterm(*self)
    }
    fn into_value(self) -> Value {
        Value::Xterm(self)
    }
    fn from_value(value: Value) -> Option<Self> {
        match value {
            Value::Xterm(value) => Some(value),
            _ => None,
        }
    }
    fn parse(raw: &str) -> Option<Self> {
        raw.trim().parse().ok()
    }
}

// ---- errors ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsError {
    Unknown(String),
    InvalidValue {
        name: String,
        value: String,
    },
    InvalidColor {
        name: String,
        value: String,
    },
    /// A `Value` of another kind than the setting's.
    WrongKind {
        name: &'static str,
        expected: Kind,
    },
}

impl fmt::Display for SettingsError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(name) => write!(out, "Unknown setting: {name}"),
            Self::InvalidValue { name, value } => write!(out, "Invalid value for {name}: {value}"),
            Self::InvalidColor { name, value } => write!(out, "Invalid color for {name}: {value}"),
            Self::WrongKind { name, expected } => {
                write!(out, "{name} takes a {expected:?} value")
            }
        }
    }
}

impl std::error::Error for SettingsError {}

// ---- the registry ---------------------------------------------------------

/// What a field declares besides its type and default.
#[derive(Debug, Clone, Copy)]
pub struct Meta {
    /// Assignments are clamped up to this.
    pub min: Option<f64>,
    /// Only read at startup.
    pub restart: bool,
}

impl Meta {
    const NONE: Self = Self {
        min: None,
        restart: false,
    };

    const fn min(min: f64) -> Self {
        Self {
            min: Some(min),
            restart: false,
        }
    }

    const fn restart(self) -> Self {
        Self {
            restart: true,
            ..self
        }
    }
}

/// One named setting: its metadata and typed accessors into [`Settings`].
#[derive(Debug)]
pub struct Entry {
    pub name: &'static str,
    pub kind: Kind,
    pub meta: Meta,
    get: fn(&Settings) -> Value,
    /// False when the value is of another kind.
    set: fn(&mut Settings, Value) -> bool,
    same: fn(&Settings, &Settings) -> bool,
    parse: fn(&str) -> Option<Value>,
}

impl Entry {
    pub fn get(&self, settings: &Settings) -> Value {
        (self.get)(settings)
    }

    /// `raw` as this setting's value, clamped to its `min`, without
    /// applying it.
    pub fn parse(&self, raw: &str) -> Result<Value, SettingsError> {
        let parsed = (self.parse)(raw).ok_or_else(|| {
            let (name, value) = (self.name.to_owned(), raw.to_owned());
            match self.kind {
                Kind::Color => SettingsError::InvalidColor { name, value },
                _ => SettingsError::InvalidValue { name, value },
            }
        })?;
        Ok(self.clamped(parsed))
    }

    fn clamped(&self, value: Value) -> Value {
        match (self.meta.min, value) {
            (Some(min), Value::Int(value)) => Value::Int(value.at_least(min)),
            (Some(min), Value::Float(value)) => Value::Float(value.at_least(min)),
            (_, value) => value,
        }
    }

    pub fn apply(&self, settings: &mut Settings, value: Value) -> Result<(), SettingsError> {
        let value = self.clamped(value);
        if (self.set)(settings, value) {
            Ok(())
        } else {
            Err(SettingsError::WrongKind {
                name: self.name,
                expected: self.kind,
            })
        }
    }
}

macro_rules! settings_group {
    (
        $(#[$meta:meta])*
        $name:ident, accessors ($get:expr, $get_mut:expr), prefix $prefix:literal;
        $(@ $nested:ident: $nested_type:ty;)*
        $(
            $(#[$field_meta:meta])*
            $field:ident: $type:ty = $default:expr $(, $field_attrs:expr)?;
        )*
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            $(pub $nested: $nested_type,)*
            $(
                $(#[$field_meta])*
                pub $field: $type,
            )*
        }

        impl Default for $name {
            fn default() -> Self {
                Self {
                    $($nested: Default::default(),)*
                    $($field: $default,)*
                }
            }
        }

        impl $name {
            #[allow(
                unused_variables,
                dead_code,
                clippy::ptr_arg,
                clippy::float_cmp,
                reason = "each group uses a different part of the generated body; \
                          `same` compares values exactly on purpose"
            )]
            fn register(out: &mut Vec<Entry>) {
                $(<$nested_type>::register(out);)*
                $(
                    out.push(Entry {
                        name: concat!($prefix, stringify!($field)),
                        kind: <$type as SettingType>::KIND,
                        meta: {
                            let meta = Meta::NONE;
                            $(let meta = $field_attrs;)?
                            meta
                        },
                        get: |settings| <$type as SettingType>::to_value(&($get)(settings).$field),
                        set: |settings, value| {
                            <$type as SettingType>::from_value(value).is_some_and(|value| {
                                ($get_mut)(settings).$field = value;
                                true
                            })
                        },
                        same: |a, b| ($get)(a).$field == ($get)(b).$field,
                        parse: |raw| <$type as SettingType>::parse(raw).map(<$type as SettingType>::into_value),
                    });
                )*
            }
        }
    };
}

fn term(s: &Settings) -> &TerminalPaletteSettings {
    &s.palette.term
}

fn term_mut(s: &mut Settings) -> &mut TerminalPaletteSettings {
    &mut s.palette.term
}

fn palette_ui(s: &Settings) -> &UiPaletteSettings {
    &s.palette.ui
}

fn palette_ui_mut(s: &mut Settings) -> &mut UiPaletteSettings {
    &mut s.palette.ui
}

fn ui(s: &Settings) -> &UiSettings {
    &s.ui
}

fn ui_mut(s: &mut Settings) -> &mut UiSettings {
    &mut s.ui
}

fn root(s: &Settings) -> &Settings {
    s
}

fn root_mut(s: &mut Settings) -> &mut Settings {
    s
}

settings_group! {
    /// Terminal colors, as xterm-256 color indices (0-255).
    #[derive(Copy)]
    TerminalPaletteSettings, accessors (term, term_mut),
    prefix "palette.term.";
    bg: u8 = 232;
    fg: u8 = 15;
    current_line_bg: u8 = 23;
    current_line_fg: u8 = 15;
    selected_fg: u8 = 213;
    footer_bg: u8 = 234;
    footer_fg: u8 = 255;
    mode_normal_bg: u8 = 234;
    mode_timing_bg: u8 = 24;
    mode_visual_bg: u8 = 90;
    mode_op_pending_bg: u8 = 130;
    mode_command_line_bg: u8 = 22;
    mode_text_normal_bg: u8 = 160;
    mode_text_insert_bg: u8 = 28;
    mode_text_visual_bg: u8 = 90;
    mode_overlay_bg: u8 = 54;
    text_normal_cursor_bg: u8 = 160;
    text_normal_cursor_fg: u8 = 15;
    field_edit_selection_bg: u8 = 60;
    field_edit_selection_fg: u8 = 15;
    search_bg: u8 = 220;
    search_fg: u8 = 16;
    cps_ok_fg: u8 = 245;
    cps_medium_fg: u8 = 208;
    cps_hot_fg: u8 = 196;
}

/// The one declaration of the UI palette's fields: calls
/// `$callback! { fields }` with them, as `name: Color = default;` lines
/// (doc comments kept). The settings group below and the GUI's
/// `ThemedColors` are both made from it, so neither keeps a name list.
#[macro_export]
macro_rules! ui_palette_fields {
    ($callback:ident) => {
        $callback! {
            window_bg: Color = color!("#1e1e1e");
            window_fg: Color = color!("#dcdcdc");
            video_bg: Color = color!("#1e1e1e");
            footer_bg: Color = color!("#323232");
            footer_fg: Color = color!("#dcdcdc");
            /// A job's progress stripe, before it knows how far along it is.
            footer_progress_dim: Color = color!("#dcdcdc40");
            mode_normal_bg: Color = color!("#323232");
            mode_timing_bg: Color = color!("#1c3a5e");
            mode_visual_bg: Color = color!("#4a1c5e");
            mode_op_pending_bg: Color = color!("#5e4a1c");
            mode_command_line_bg: Color = color!("#1c5e2e");
            mode_text_normal_bg: Color = color!("#7a3350");
            mode_text_insert_bg: Color = color!("#1c5e5e");
            mode_text_visual_bg: Color = color!("#4a1c5e");
            mode_overlay_bg: Color = color!("#2e2e50");
            field_edit_selection_bg: Color = color!("#4a1c5e80");
            alternate_bg: Color = color!("#282828");
            placeholder_fg: Color = color!("#dcdcdc80");
            lane_edge_normal: Color = color!("#8c8c8c");
            lane_edge_current: Color = color!("#ff50a0");
            lane_sep: Color = color!("#505050");
            grid_sep: Color = color!("#3e3e3e");
            sub_ghost_current_fill: Color = color!("#ff50a032");
            ghost_fill_other: Color = color!("#dcdcdc0d");
            grid_current_bg: Color = color!("#7a3350b0");
            grid_selected_bg: Color = color!("#98e0b060");
            grid_hover_bg: Color = color!("#ff8c0028");
            grid_match_fg: Color = color!("#c05000");
            grid_match_bg: Color = color!("#ffff0060");
            grid_cps_fg_ok: Color = color!("#969696");
            grid_cps_fg_medium: Color = color!("#ff8c00");
            grid_cps_fg_hot: Color = color!("#dc0000");
            /// the CPS cell's background just past the ok threshold; it blends
            /// into `grid_cps_bg_hot` up to the hot one, and below ok there is none
            grid_cps_bg_warm: Color = color!("#dc000020");
            /// the CPS cell's background at the hot threshold and past it
            grid_cps_bg_hot: Color = color!("#dc0000a0");
            /// the strip under the video band over the stretches of the video
            /// the player keeps decoded, so that a seek there shows at once
            frame_cache_warm: Color = color!("#4aa0ffc8");
            ruler_bg: Color = color!("#1e1e1e");
            ruler_fg: Color = color!("#dedede");
            video_band_loading_bg: Color = color!("#1e1e1e");
            grid_comment_fg: Color = color!("#a0a0a0");
            /// the text of the \[chapter\] and \[karaoke\] pseudo-actors' lines
            grid_chapter_fg: Color = color!("#ff6eb4");
            grid_karaoke_fg: Color = color!("#5ec8f0");
            /// the karaoke boundaries of the lines next to the current one
            grid_karaoke_fg_neighbour: Color = color!("#5ec8f059");
            grid_chapter_bg: Color = color!("#ff6eb42e");
            grid_karaoke_bg: Color = color!("#5ec8f026");
            playhead: Color = color!("#50dc50c8");
            keyframe: Color = color!("#dc3232");
            scene_change: Color = color!("#a0a0a0b4");
            spectrogram_selection_fill: Color = color!("#4aa0ff38");
            spectrogram_selection_edge: Color = color!("#4aa0ffc8");
            hover: Color = color!("#ff8c00dc");
            field_edit_cursor_block: Color = color!("#ff50a0b4");
            badge_fg_on_accent: Color = color!("#1e1e1e");
            overlay_text_fg_inactive: Color = color!("#dcdcdc80");
            snapshot_current_fill: Color = color!("#ff50a0a0");
            snapshot_other_fill: Color = color!("#dcdcdc28");
            spellcheck_underline: Color = color!("#dc3232");
            problem_underline: Color = color!("#f0a020");
            linebreak_marker_fg: Color = color!("#969696");
            /// the glyph the grid shows for each {...} override block
            grid_tag_fg: Color = color!("#c08cff");
        }
    };
}

macro_rules! ui_palette_settings {
    ($($fields:tt)*) => {
        settings_group! {
            /// Qt UI colors, as hex strings (`#rrggbb` or `#rrggbbaa`).
            ///
            /// Every distinct color a widget paints -- including translucent tints
            /// and badge/text variants -- is its own explicit field here, so
            /// nothing is derived at runtime (no `lighter()` or alpha at paint
            /// time); `:theme` only ever assigns these fields verbatim.
            ///
            /// The defaults are the dark theme (`themes/dark.txt`), so a freshly
            /// constructed `Settings` renders as what its `theme` claims.
            #[derive(Copy)]
            UiPaletteSettings, accessors (palette_ui, palette_ui_mut),
            prefix "palette.ui.";
            $($fields)*
        }
    };
}

ui_palette_fields!(ui_palette_settings);

settings_group! {
    /// Groups the terminal and UI color palettes under `settings.palette`.
    #[derive(Copy)]
    PaletteSettings, accessors (root, root_mut),
    prefix "palette.";
    @ term: TerminalPaletteSettings;
    @ ui: UiPaletteSettings;
}

settings_group! {
    /// Persisted Qt widget layout state, as comma-separated ints.
    ///
    /// Each splitter field mirrors a `QSplitter.sizes()` list; empty
    /// means "no saved position yet, use the widget's built-in default".
    UiSettings, accessors (ui, ui_mut),
    prefix "ui.";
    main_splitter_sizes: String = String::new();
    body_splitter_sizes: String = String::new();
    /// The video beside the spectrogram; empty: fit the video to 16:9.
    media_splitter_sizes: String = String::new();
    /// The window was maximized when it last closed; it opens so again.
    window_maximized: bool = false;
    /// The window's last unmaximized size, `"width,height"` in points;
    /// empty: the built-in default.
    window_size: String = String::new();
    video_border_width: i64 = 1, Meta::min(0.0);
    /// Everything in the window this many times bigger (text, rows,
    /// bands); read at startup (as Qt's `QT_SCALE_FACTOR`, which wins if
    /// it's set).
    scale: f64 = 1.0, Meta::min(0.5).restart();
}

settings_group! {
    /// Editor settings. See the module doc for how they change.
    Settings, accessors (root, root_mut),
    prefix "";
    @ palette: PaletteSettings;
    @ ui: UiSettings;
    cps_ok_threshold: f64 = 15.0, Meta::min(0.0);
    cps_hot_threshold: f64 = 30.0, Meta::min(0.0);
    theme: String = "dark".to_owned();
    scrolloff: i64 = 5, Meta::min(0.0);
    /// Changes each document can undo, as vim's `undolevels`.
    undolevels: i64 = 1000, Meta::min(1.0);
    playback_follow: bool = true;
    /// Play around a timing edit's new edge, then put the playhead back.
    timing_preview: bool = true;
    /// Setting an end during playback (`E`) goes on to the next subtitle.
    timing_autochain: bool = true;
    /// Moving a boundary takes the neighbour's along when they were on the
    /// same frame (glued lines stay glued).
    timing_autoglue: bool = true;
    /// Readings above the kanji of the current line's note, this many
    /// percent of the text's size.
    furigana: bool = false;
    /// Break too-wide lines that have no hand break when writing the file
    /// (and in the video), the way they'd be broken by hand.
    autobreak: bool = true;
    furigana_size: i64 = 60, Meta::min(20.0);
    default_sub_duration_ms: i64 = 3000, Meta::min(0.0);
    waveform_span_ms: i64 = 12000, Meta::min(100.0);
    waveform_scroll_offset_ms: i64 = 0;
    screenshot_dir: String = String::new();
    audio_sample_dir: String = String::new();
    /// Milliseconds; positive means the audio is later than the subtitles
    /// think: played later, and drawn later on the spectrogram.
    audio_delay: i64 = 0;
    /// The most memory, in MiB, the video player spends on decoded frames
    /// kept so that a seek anywhere in them shows at once (the stretches
    /// are drawn on the video band); 0 keeps none.
    frame_cache_mib: i64 = 1024, Meta::min(0.0);
    /// Fonts the subtitles may use besides the system ones (the video,
    /// the style preview and line measuring all look here); empty: none.
    fonts_dir: String = String::new();
    /// Run the documents' `[scripts]` without asking first; off: ask once
    /// for each version of a file's scripts (for opening others' files).
    trust_all_scripts: bool = true;
    spellcheck_enabled: bool = true;
}

/// The name of the setting `theme` events are about.
pub const THEME: &str = "theme";

/// Every named setting, in file order: palette, `ui.*`, then the rest.
static ENTRIES: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    let mut entries = Vec::new();
    Settings::register(&mut entries);
    entries
});

static BY_NAME: LazyLock<HashMap<&'static str, usize>> = LazyLock::new(|| {
    ENTRIES
        .iter()
        .enumerate()
        .map(|(at, entry)| (entry.name, at))
        .collect()
});

/// The registry entry of setting `name`.
pub fn entry(name: &str) -> Result<&'static Entry, SettingsError> {
    BY_NAME
        .get(name)
        .map(|&at| &ENTRIES[at])
        .ok_or_else(|| SettingsError::Unknown(name.to_owned()))
}

/// Every setting's entry, in file order.
pub fn entries() -> &'static [Entry] {
    &ENTRIES
}

pub fn iter_setting_names() -> impl Iterator<Item = &'static str> {
    ENTRIES.iter().map(|entry| entry.name)
}

/// Whether setting `name` is only read at startup.
pub fn needs_restart(name: &str) -> Result<bool, SettingsError> {
    entry(name).map(|entry| entry.meta.restart)
}

/// Whether setting `name` is on/off.
pub fn is_bool_setting(name: &str) -> Result<bool, SettingsError> {
    entry(name).map(|entry| entry.kind == Kind::Bool)
}

/// Parses and validates `raw` for setting `name`, without applying it.
pub fn parse_setting(name: &str, raw: &str) -> Result<Value, SettingsError> {
    entry(name)?.parse(raw)
}

impl Settings {
    pub fn get_by_name(&self, name: &str) -> Result<Value, SettingsError> {
        entry(name).map(|entry| entry.get(self))
    }

    /// `name=value`, as `:set name` shows it.
    pub fn format(&self, name: &str) -> Result<String, SettingsError> {
        Ok(format!("{name}={}", self.get_by_name(name)?))
    }

    /// Assigns an already parsed `value`, clamped, without any event: for
    /// a [`SettingsStore`]'s own use and for loading.
    pub fn apply_setting(&mut self, name: &str, value: Value) -> Result<(), SettingsError> {
        entry(name)?.apply(self, value)
    }

    /// The `name = value` lines of every setting, in file order.
    pub fn dump(&self) -> String {
        dump_where(self, |_| true)
    }
}

/// The `name = value` lines of the settings `keep` accepts.
pub(crate) fn dump_where(settings: &Settings, keep: impl Fn(&str) -> bool) -> String {
    use fmt::Write;
    let mut out = String::new();
    for entry in ENTRIES.iter().filter(|entry| keep(entry.name)) {
        let _ = writeln!(out, "{} = {}", entry.name, entry.get(settings));
    }
    out
}

// ---- change events and the store -------------------------------------------

/// A setting changed. `name` is the setting's full name (`"scrolloff"`,
/// `"palette.ui.window_bg"`, [`THEME`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SettingChanged {
    pub name: &'static str,
    pub old_value: Value,
    pub new_value: Value,
    /// A theme switch queued this event after applying the palette
    /// itself, so reacting to it must not apply the theme again.
    pub applied: bool,
}

/// The settings something reacts to when they change; the one place
/// their names are spelled for that, with a test that each exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingId {
    Theme,
    Scrolloff,
    AudioDelay,
    FrameCache,
    Autobreak,
    Undolevels,
    /// Any other: nothing reacts to it by name.
    Other,
}

impl SettingId {
    /// The named setting every variant but `Other` stands for.
    const NAMED: [(Self, &'static str); 6] = [
        (Self::Theme, THEME),
        (Self::Scrolloff, "scrolloff"),
        (Self::AudioDelay, "audio_delay"),
        (Self::FrameCache, "frame_cache_mib"),
        (Self::Autobreak, "autobreak"),
        (Self::Undolevels, "undolevels"),
    ];

    /// The id of the setting called `name`.
    pub fn of(name: &str) -> Self {
        Self::NAMED
            .iter()
            .find_map(|&(id, named)| (named == name).then_some(id))
            .unwrap_or(Self::Other)
    }

    /// The setting's name; `None` for `Other`.
    pub fn name(self) -> Option<&'static str> {
        Self::NAMED
            .iter()
            .find_map(|&(id, named)| (id == self).then_some(named))
    }
}

impl SettingChanged {
    /// Which setting changed.
    pub fn id(&self) -> SettingId {
        SettingId::of(self.name)
    }

    pub fn is_theme(&self) -> bool {
        self.id() == SettingId::Theme
    }
}

/// The editor's [`Settings`] and the events of their changes.
///
/// Reads go through `Deref`; changes through [`edit`](Self::edit) or
/// [`set_by_name`](Self::set_by_name). The owner dispatches
/// [`outbox_mut`](Self::outbox_mut) on its `EventBus`.
#[derive(Debug, Default)]
pub struct SettingsStore {
    settings: Settings,
    outbox: Outbox<SettingChanged>,
}

impl Deref for SettingsStore {
    type Target = Settings;

    fn deref(&self) -> &Settings {
        &self.settings
    }
}

impl SettingsStore {
    pub fn new(settings: Settings) -> Self {
        Self {
            settings,
            outbox: Outbox::new(),
        }
    }

    pub fn outbox_mut(&mut self) -> &mut Outbox<SettingChanged> {
        &mut self.outbox
    }

    /// Runs `change` on the settings (assign fields directly), then clamps
    /// every field with a `min` and queues an event for each field that
    /// ended up different.
    pub fn edit<R>(&mut self, change: impl FnOnce(&mut Settings) -> R) -> R {
        let before = self.settings.clone();
        let result = change(&mut self.settings);
        for entry in ENTRIES.iter() {
            if entry.meta.min.is_some() {
                let value = entry.get(&self.settings);
                let clamped = entry.clamped(value.clone());
                if clamped != value {
                    let _ = (entry.set)(&mut self.settings, clamped);
                }
            }
            if !(entry.same)(&before, &self.settings) {
                self.outbox.push(SettingChanged {
                    name: entry.name,
                    old_value: entry.get(&before),
                    new_value: entry.get(&self.settings),
                    applied: false,
                });
            }
        }
        result
    }

    /// Parses `raw`, applies it and queues the event, as `:set name raw`.
    /// `theme` queues one even when it is set to what it already was, so
    /// that a palette that drifted from its theme file is applied again.
    pub fn set_by_name(&mut self, name: &str, raw: &str) -> Result<Value, SettingsError> {
        let entry = entry(name)?;
        let value = entry.parse(raw)?;
        self.assign(entry, value.clone())?;
        Ok(value)
    }

    /// Back to the default, as `:set name&`.
    pub fn reset_by_name(&mut self, name: &str) -> Result<Value, SettingsError> {
        let entry = entry(name)?;
        let default = entry.get(&Settings::default());
        self.assign(entry, default.clone())?;
        Ok(default)
    }

    fn assign(&mut self, entry: &'static Entry, value: Value) -> Result<(), SettingsError> {
        let old_value = entry.get(&self.settings);
        entry.apply(&mut self.settings, value)?;
        let new_value = entry.get(&self.settings);
        if new_value != old_value || entry.name == THEME {
            self.outbox.push(SettingChanged {
                name: entry.name,
                old_value,
                new_value,
                applied: false,
            });
        }
        Ok(())
    }

    /// Makes `theme` `name` and queues the one event for it, unless it
    /// already was `name`; the palette was set by the caller, silently.
    pub(crate) fn finish_theme_switch(&mut self, name: &str) {
        if self.settings.theme == name {
            return;
        }
        let old_value = Value::Text(std::mem::replace(&mut self.settings.theme, name.to_owned()));
        self.outbox.push(SettingChanged {
            name: THEME,
            old_value,
            new_value: Value::Text(name.to_owned()),
            applied: true,
        });
    }

    /// For the theme code: the settings, changed without events.
    pub(crate) fn settings_mut(&mut self) -> &mut Settings {
        &mut self.settings
    }
}

// ---- the file --------------------------------------------------------------

/// What a file's reading made, and what it complained about.
#[derive(Debug, Default)]
pub struct Loaded<T> {
    pub value: T,
    /// `path:line: message, skipping`, for the log.
    pub warnings: Vec<String>,
}

/// `name = value` lines for every setting, in file order.
pub fn save_settings(settings: &Settings, path: &Path) -> io::Result<()> {
    write_atomic(path, settings.dump().as_bytes())
}

/// The settings in `path`, defaults where it has none or doesn't exist.
///
/// A user's saved config can go stale across upgrades or be hand-edited
/// into a bad state: a line that fails to resolve or parse is skipped
/// (and reported), never a reason not to start.
pub fn load_settings(path: &Path) -> Loaded<Settings> {
    match fs::read_to_string(path) {
        Ok(text) => parse_settings(&text, &path.display().to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Loaded::default(),
        Err(error) => Loaded {
            value: Settings::default(),
            warnings: vec![format!("{}: {error}, using defaults", path.display())],
        },
    }
}

/// The settings in `text`, a file's contents; `origin` names it in
/// warnings.
pub fn parse_settings(text: &str, origin: &str) -> Loaded<Settings> {
    let mut loaded = Loaded::<Settings>::default();
    for (at, raw_line) in splitlines(text).enumerate() {
        let lineno = at + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            loaded.warnings.push(format!(
                "{origin}:{lineno}: missing '=', skipping: {raw_line:?}"
            ));
            continue;
        };
        let name = name.trim();
        if RETIRED.contains(&name) {
            continue;
        }
        let applied = entry(name)
            .and_then(|entry| entry.parse(value.trim()).map(|value| (entry, value)))
            .and_then(|(entry, value)| entry.apply(&mut loaded.value, value));
        if let Err(error) = applied {
            loaded
                .warnings
                .push(format!("{origin}:{lineno}: {error}, skipping"));
        }
    }
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn color(value: &str) -> Value {
        Value::Color(Color::parse(value).expect("a colour"))
    }

    #[test]
    fn colours_are_six_or_eight_hex_digits() {
        let cases = [
            ("#123456", true),
            ("#12345678", true),
            ("#ABCDEF", true),
            ("123456", false),
            ("#12345", false),
            ("#1234567", false),
            ("#12345g", false),
            ("notacolor", false),
            ("", false),
        ];
        for (value, expected) in cases {
            assert_eq!(is_valid_color(value), expected, "{value:?}");
        }
    }

    #[test]
    fn a_colour_prints_as_it_was_written_in_lower_case() {
        for text in ["#1e1e1e", "#ff50a032"] {
            assert_eq!(Color::parse(text).expect("parses").to_string(), text);
        }
        assert_eq!(
            Color::parse("#ABCDEF").expect("parses").to_string(),
            "#abcdef"
        );
    }

    #[test]
    fn set_by_name_accepts_a_valid_hex_color() {
        let mut store = SettingsStore::default();
        store
            .set_by_name("palette.ui.window_bg", "#123456")
            .expect("sets");
        assert_eq!(
            store.palette.ui.window_bg,
            Color::parse("#123456").expect("colour")
        );
    }

    #[test]
    fn set_by_name_rejects_an_invalid_hex_color() {
        let error = SettingsStore::default()
            .set_by_name("palette.ui.window_bg", "notacolor")
            .expect_err("refused");
        assert!(error.to_string().starts_with("Invalid color"), "{error}");
    }

    #[test]
    fn set_by_name_refuses_what_it_cannot_parse_and_what_it_does_not_know() {
        let mut store = SettingsStore::default();
        for (name, raw, message) in [
            ("scrolloff", "many", "Invalid value for scrolloff: many"),
            (
                "playback_follow",
                "maybe",
                "Invalid value for playback_follow: maybe",
            ),
            (
                "palette.term.bg",
                "300",
                "Invalid value for palette.term.bg: 300",
            ),
            ("nope", "1", "Unknown setting: nope"),
        ] {
            let error = store.set_by_name(name, raw).expect_err("refused");
            assert_eq!(error.to_string(), message);
        }
        assert!(store.outbox_mut().is_empty());
    }

    #[test]
    fn set_by_name_clamps_a_float_threshold_to_its_min() {
        let mut store = SettingsStore::default();
        store.set_by_name("cps_ok_threshold", "-5").expect("sets");
        assert_eq!(store.cps_ok_threshold, 0.0);
    }

    #[test]
    fn set_by_name_parses_a_float_threshold() {
        let mut store = SettingsStore::default();
        store
            .set_by_name("cps_hot_threshold", "42.5")
            .expect("sets");
        assert_eq!(store.cps_hot_threshold, 42.5);
    }

    #[test]
    fn bools_take_what_python_takes() {
        let mut store = SettingsStore::default();
        for (raw, expected) in [
            ("1", true),
            ("True", true),
            (" yes ", true),
            ("ON", true),
            ("0", false),
            ("false", false),
            ("No", false),
            ("off", false),
        ] {
            let value = store.set_by_name("furigana", raw).expect("sets");
            assert_eq!(value, Value::Bool(expected), "{raw}");
        }
    }

    #[test]
    fn direct_assignment_clamps_a_float_threshold() {
        let mut store = SettingsStore::default();
        store.edit(|settings| settings.cps_ok_threshold = -1.0);
        assert_eq!(store.cps_ok_threshold, 0.0);
        store.edit(|settings| {
            settings.undolevels = -3;
            settings.ui.scale = 0.1;
        });
        assert_eq!((store.undolevels, store.ui.scale), (1, 0.5));
    }

    #[test]
    fn every_group_reports_its_changes() {
        let mut store = SettingsStore::default();
        store.edit(|settings| {
            settings.palette.term.bg = 1;
            settings.palette.ui.window_bg = color!("#010203");
            settings.ui.scale = 0.75;
            settings.scrolloff = 9;
        });
        let names: Vec<_> = store
            .outbox_mut()
            .as_slice()
            .iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(
            names,
            [
                "palette.term.bg",
                "palette.ui.window_bg",
                "ui.scale",
                "scrolloff"
            ]
        );
    }

    #[test]
    fn the_names_cover_every_field() {
        let names: Vec<_> = iter_setting_names().collect();
        for name in [
            "palette.ui.window_bg",
            "palette.term.bg",
            "cps_ok_threshold",
            "cps_hot_threshold",
            "theme",
            "ui.scale",
        ] {
            assert!(names.contains(&name), "{name}");
        }
        assert_eq!(names.len(), 25 + 59 + 8 + 21);
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len());
        assert_eq!(&names[..2], ["palette.term.bg", "palette.term.fg"]);
        assert_eq!(names[25 + 59], "ui.main_splitter_sizes");
    }

    #[test]
    fn set_by_name_theme_accepts_a_plain_string() {
        let mut store = SettingsStore::default();
        store.set_by_name("theme", "dark").expect("sets");
        assert_eq!(store.theme, "dark");
    }

    #[test]
    fn restart_and_bool_are_asked_by_name() {
        assert_eq!(needs_restart("ui.scale"), Ok(true));
        assert_eq!(needs_restart("scrolloff"), Ok(false));
        assert_eq!(is_bool_setting("furigana"), Ok(true));
        assert_eq!(is_bool_setting("scrolloff"), Ok(false));
        assert!(needs_restart("nope").is_err());
        assert!(is_bool_setting("nope").is_err());
    }

    #[test]
    fn the_file_holds_python_formatted_values_in_field_order() {
        let text = Settings::default().dump();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "palette.term.bg = 232");
        assert!(lines.contains(&"palette.ui.field_edit_selection_bg = #4a1c5e80"));
        assert!(lines.contains(&"ui.scale = 1.0"));
        assert!(lines.contains(&"ui.main_splitter_sizes = "));
        assert!(lines.contains(&"cps_ok_threshold = 15.0"));
        assert!(lines.contains(&"theme = dark"));
        assert!(lines.contains(&"playback_follow = True"));
        assert!(lines.contains(&"furigana = False"));
        assert_eq!(lines.len(), iter_setting_names().count());
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.txt");
        let mut settings = Settings {
            scrolloff: 9,
            fonts_dir: "~/oc/fonts".to_owned(),
            ..Settings::default()
        };
        settings.ui.scale = 1.25;
        settings.palette.ui.window_bg = Color::parse("#123456").expect("colour");
        settings.palette.term.bg = 42;

        save_settings(&settings, &path).expect("saves");
        let loaded = load_settings(&path);

        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.value, settings);
    }

    #[test]
    fn load_returns_defaults_when_the_file_is_missing() {
        let dir = TempDir::new();
        let loaded = load_settings(&dir.path().join("does-not-exist.txt"));
        assert_eq!(loaded.value, Settings::default());
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn load_skips_malformed_lines_and_says_so() {
        let loaded = parse_settings(
            "scrolloff = 7\n\
             not_a_real_setting = 1\n\
             palette.ui.window_bg = notacolor\n\
             missing_equals_sign\n",
            "settings.txt",
        );
        assert_eq!(loaded.value.scrolloff, 7);
        assert_eq!(
            loaded.value.palette.ui.window_bg,
            Settings::default().palette.ui.window_bg
        );
        assert_eq!(
            loaded.warnings,
            [
                "settings.txt:2: Unknown setting: not_a_real_setting, skipping",
                "settings.txt:3: Invalid color for palette.ui.window_bg: notacolor, skipping",
                "settings.txt:4: missing '=', skipping: \"missing_equals_sign\"",
            ]
        );
    }

    #[test]
    fn load_reads_comments_blanks_and_crlf() {
        let loaded = parse_settings("# a comment\r\n\r\n  scrolloff   =  3 \r\n", "s");
        assert_eq!(loaded.value.scrolloff, 3);
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn save_creates_the_parent_directory() {
        let dir = TempDir::new();
        let path = dir.path().join("nested").join("dir").join("settings.txt");
        save_settings(&Settings::default(), &path).expect("saves");
        assert!(path.exists());
    }

    #[test]
    fn load_skips_retired_settings_quietly() {
        let loaded = parse_settings(
            "mcp_server = False\nmcp_port = 8765\nspellcheck_enabled = False\n",
            "settings.txt",
        );
        assert!(!loaded.value.spellcheck_enabled);
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn edit_queues_one_event_per_changed_field() {
        let mut store = SettingsStore::default();
        store.edit(|settings| {
            settings.scrolloff = 2;
            settings.furigana = false; // as it was
            settings.palette.term.bg = 1;
            settings.undolevels = 0; // clamped to 1
        });
        let events: Vec<_> = store.outbox_mut().as_slice().to_vec();
        let got: Vec<_> = events
            .iter()
            .map(|e| (e.name, e.old_value.clone(), e.new_value.clone()))
            .collect();
        assert_eq!(
            got,
            [
                ("palette.term.bg", Value::Xterm(232), Value::Xterm(1)),
                ("scrolloff", Value::Int(5), Value::Int(2)),
                ("undolevels", Value::Int(1000), Value::Int(1)),
            ]
        );
    }

    #[test]
    fn set_by_name_queues_an_event_only_for_a_change() {
        let mut store = SettingsStore::default();
        store.set_by_name("scrolloff", "5").expect("sets");
        assert!(store.outbox_mut().is_empty());
        store
            .set_by_name("palette.ui.window_bg", "#123456")
            .expect("sets");
        store.set_by_name("scrolloff", "-4").expect("sets");
        let names: Vec<_> = store
            .outbox_mut()
            .as_slice()
            .iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["palette.ui.window_bg", "scrolloff"]);
        assert_eq!(store.outbox_mut().as_slice()[0].old_value, color("#1e1e1e"));
    }

    #[test]
    fn setting_theme_always_queues_an_event() {
        let mut store = SettingsStore::default();
        store.set_by_name("theme", "dark").expect("sets");
        store.set_by_name("theme", "dark").expect("sets");
        assert_eq!(store.outbox_mut().len(), 2);
        assert!(
            store
                .outbox_mut()
                .as_slice()
                .iter()
                .all(SettingChanged::is_theme)
        );
    }

    #[test]
    fn reset_by_name_goes_back_to_the_default() {
        let mut store = SettingsStore::default();
        store.set_by_name("scrolloff", "9").expect("sets");
        store.outbox_mut().clear();
        assert_eq!(store.reset_by_name("scrolloff"), Ok(Value::Int(5)));
        assert_eq!(store.scrolloff, 5);
        assert_eq!(store.outbox_mut().len(), 1);
        assert!(store.reset_by_name("nope").is_err());
    }

    #[test]
    fn get_and_format_by_name() {
        let settings = Settings::default();
        assert_eq!(settings.get_by_name("scrolloff"), Ok(Value::Int(5)));
        assert_eq!(
            settings.format("cps_ok_threshold").as_deref(),
            Ok("cps_ok_threshold=15.0")
        );
        assert_eq!(
            settings.format("playback_follow").as_deref(),
            Ok("playback_follow=True")
        );
        assert!(settings.get_by_name("nope").is_err());
    }

    #[test]
    fn a_value_of_the_wrong_kind_is_refused() {
        let mut settings = Settings::default();
        let error = settings.apply_setting("scrolloff", Value::Bool(true));
        assert!(matches!(error, Err(SettingsError::WrongKind { .. })));
        assert_eq!(settings.scrolloff, 5);
    }

    #[test]
    fn every_named_setting_id_is_a_setting() {
        for (id, name) in SettingId::NAMED {
            assert!(entry(name).is_ok(), "{name}");
            assert_eq!(SettingId::of(name), id);
            assert_eq!(id.name(), Some(name));
        }
        assert_eq!(SettingId::of("fonts_dir"), SettingId::Other);
        assert_eq!(SettingId::Other.name(), None);
    }
}
