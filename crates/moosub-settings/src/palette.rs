//! The palette's definition is the bundled dark theme, `themes/dark.txt`
//! at the top of the repo: each of its `palette.term.*` and `palette.ui.*`
//! lines is a setting, its value the default. No colour is named in Rust,
//! so adding one is a line in each theme file (the GUI generates its
//! `colors.<name>` fields from the same file).
//!
//! A [`Palette`] holds one value per name, in the file's order.

use std::sync::{Arc, LazyLock};

use crate::settings::Color;
use moosub_text::lines::split_lines;

/// The bundled dark theme: the palette's names and defaults.
pub(crate) const DARK: &str = include_str!("../../../themes/dark.txt");
/// The bundled light theme.
pub(crate) const LIGHT: &str = include_str!("../../../themes/light.txt");

pub(crate) const TERM_PREFIX: &str = "palette.term.";
pub(crate) const UI_PREFIX: &str = "palette.ui.";

/// A value a palette holds, parsed from a theme file's text.
pub trait PaletteValue: Copy + PartialEq + std::fmt::Debug + 'static {
    /// The prefix of its settings' names.
    const PREFIX: &'static str;
    fn parse_value(raw: &str) -> Option<Self>;
    /// The names (the full setting names) and defaults, in file order.
    fn schema() -> &'static [(&'static str, Self)];
    /// The defaults, shared by every default palette.
    fn defaults() -> &'static Arc<[Self]>;
}

impl PaletteValue for Color {
    const PREFIX: &'static str = UI_PREFIX;
    fn parse_value(raw: &str) -> Option<Self> {
        Self::parse(raw.trim())
    }
    fn schema() -> &'static [(&'static str, Self)] {
        static SCHEMA: LazyLock<Vec<(&'static str, Color)>> = LazyLock::new(schema::<Color>);
        &SCHEMA
    }
    fn defaults() -> &'static Arc<[Self]> {
        static DEFAULTS: LazyLock<Arc<[Color]>> = LazyLock::new(defaults::<Color>);
        &DEFAULTS
    }
}

impl PaletteValue for u8 {
    const PREFIX: &'static str = TERM_PREFIX;
    fn parse_value(raw: &str) -> Option<Self> {
        raw.trim().parse().ok()
    }
    fn schema() -> &'static [(&'static str, Self)] {
        static SCHEMA: LazyLock<Vec<(&'static str, u8)>> = LazyLock::new(schema::<u8>);
        &SCHEMA
    }
    fn defaults() -> &'static Arc<[Self]> {
        static DEFAULTS: LazyLock<Arc<[u8]>> = LazyLock::new(defaults::<u8>);
        &DEFAULTS
    }
}

/// The `key = value` lines of theme `text` whose key starts with `prefix`,
/// trimmed, in order; comments and blank lines skipped.
pub(crate) fn theme_lines<'a>(
    text: &'a str,
    prefix: &'a str,
) -> impl Iterator<Item = (&'a str, &'a str)> + 'a {
    split_lines(text).filter_map(move |line| {
        let line = line.trim();
        if line.starts_with('#') {
            return None;
        }
        let (key, value) = line.split_once('=')?;
        let key = key.trim();
        key.starts_with(prefix).then_some((key, value.trim()))
    })
}

fn schema<T: PaletteValue>() -> Vec<(&'static str, T)> {
    theme_lines(DARK, T::PREFIX)
        .map(|(key, value)| {
            let value = T::parse_value(value)
                .unwrap_or_else(|| panic!("themes/dark.txt: bad value for {key}: {value}"));
            (key, value)
        })
        .collect()
}

fn defaults<T: PaletteValue>() -> Arc<[T]> {
    T::schema().iter().map(|&(_, value)| value).collect()
}

/// One value per name of `T`'s palette, in `themes/dark.txt`'s order.
///
/// The values are shared until one changes, so cloning [`Settings`]
/// (as every `SettingsStore::edit` does) copies no palette.
///
/// [`Settings`]: crate::settings::Settings
#[derive(Debug, Clone, PartialEq)]
pub struct Palette<T> {
    values: Arc<[T]>,
}

impl<T: PaletteValue> Default for Palette<T> {
    fn default() -> Self {
        Self {
            values: Arc::clone(T::defaults()),
        }
    }
}

impl<T: PaletteValue> Palette<T> {
    /// The short names (`window_bg`), in order.
    pub fn names() -> impl Iterator<Item = &'static str> {
        T::schema().iter().map(|(key, _)| &key[T::PREFIX.len()..])
    }

    /// The values, in the order of [`names`](Self::names).
    pub fn values(&self) -> &[T] {
        &self.values
    }

    fn slot(name: &str) -> Option<usize> {
        Self::names().position(|known| known == name)
    }

    /// The value called `name` (short, as `window_bg`).
    pub fn get(&self, name: &str) -> Option<T> {
        Self::slot(name).map(|slot| self.values[slot])
    }

    /// Sets the value called `name`; false if there is none.
    pub fn set(&mut self, name: &str, value: T) -> bool {
        Self::slot(name).is_some_and(|slot| {
            self.set_at(slot, value);
            true
        })
    }

    pub(crate) fn at(&self, slot: usize) -> T {
        self.values[slot]
    }

    /// Copies the shared values first, unless `value` is already there.
    pub(crate) fn set_at(&mut self, slot: usize, value: T) {
        if self.values[slot] != value {
            Arc::make_mut(&mut self.values)[slot] = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_is_dark_txt() {
        let ui = Palette::<Color>::default();
        assert_eq!(ui.get("window_bg"), Color::parse("#1e1e1e"));
        assert_eq!(Palette::<Color>::names().next(), Some("window_bg"));
        assert_eq!(Palette::<u8>::default().get("bg"), Some(232));
        assert_eq!(ui.get("nope"), None);
    }

    #[test]
    fn light_txt_sets_every_name_in_the_same_order() {
        for prefix in [TERM_PREFIX, UI_PREFIX] {
            let dark: Vec<_> = theme_lines(DARK, prefix).map(|(key, _)| key).collect();
            let light: Vec<_> = theme_lines(LIGHT, prefix).map(|(key, _)| key).collect();
            assert_eq!(dark, light, "{prefix}*");
        }
    }

    #[test]
    fn set_refuses_an_unknown_name() {
        let mut ui = Palette::<Color>::default();
        let white = Color::parse("#ffffff").expect("colour");
        assert!(ui.set("window_bg", white));
        assert_eq!(ui.get("window_bg"), Some(white));
        assert!(!ui.set("nope", white));
    }
}
