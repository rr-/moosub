//! The lines `cx:yank_lines` and `cx:delete_lines` take: a list of
//! numbers, or the `span` an operator was given, which is cheap for a
//! long one.

use mlua::{FromLua, Lua, UserDataRef, Value};

use super::LuaCx;
use super::kinds::{SpanLines, SpanView};

/// What a script passed as its lines.
pub(super) enum LineSet {
    List(Vec<i64>),
    Span(UserDataRef<SpanView>),
}

/// A [`LineSet`] checked against the document: 0-based lines.
pub(super) enum Picked {
    /// `first..=last`, all of them.
    Range(usize, usize),
    List(Vec<usize>),
}

impl FromLua for LineSet {
    fn from_lua(value: Value, lua: &Lua) -> mlua::Result<Self> {
        match &value {
            Value::UserData(data) => data.borrow::<SpanView>().map(Self::Span),
            _ => Vec::<i64>::from_lua(value, lua).map(Self::List),
        }
    }
}

impl LineSet {
    /// The lines, each checked to be one of `len`.
    pub(super) fn indices(&self, len: usize) -> mlua::Result<Picked> {
        match self {
            Self::List(wanted) => wanted
                .iter()
                .map(|&at| LuaCx::index(at, len))
                .collect::<mlua::Result<Vec<_>>>()
                .map(Picked::List),
            Self::Span(span) => match &span.lines {
                SpanLines::Range { first, last } => {
                    LuaCx::index(i64::try_from(last + 1).unwrap_or(i64::MAX), len)?;
                    Ok(Picked::Range(*first, *last))
                }
                SpanLines::List(lines) => lines
                    .iter()
                    .map(|&at| LuaCx::index(i64::try_from(at + 1).unwrap_or(i64::MAX), len))
                    .collect::<mlua::Result<Vec<_>>>()
                    .map(Picked::List),
            },
        }
    }
}

impl Picked {
    pub(super) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        let (range, list) = match self {
            Self::Range(first, last) => (*first..*last + 1, &[][..]),
            Self::List(list) => (0..0, list.as_slice()),
        };
        range.chain(list.iter().copied())
    }
}
