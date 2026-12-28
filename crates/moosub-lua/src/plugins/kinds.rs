//! Plugins' motions and operators: `moosub.motion` and `moosub.operator`.
//!
//! A motion only reads, so its `cx` is a table of functions that read the
//! document and the editor, valid for the call (a Lua scope). An operator
//! edits: it gets the ordinary `cx`, and the lines it acts on as a
//! [`SpanView`], worked out here as the editor's own operators do.

use std::borrow::Cow;

use mlua::{UserData, UserDataFields, UserDataMethods, Value};
use moosub_core::cmd::{
    ArgError, Argv, CommandError, CommandResult, Cx, Motion, MotionCx, Operator, ParseArgs, Span,
};
use moosub_core::document::Document;
use moosub_core::editor::Editor;

use super::{LuaCommand, Usage, cause, failure, jobs, lend};
use crate::line::LineView;

/// A plugin's motion.
pub(super) struct LuaMotion(pub(super) LuaCommand);

/// A plugin's operator.
pub(super) struct LuaOperator(pub(super) LuaCommand);

impl ParseArgs for LuaMotion {
    type Args<'a> = <LuaCommand as ParseArgs>::Args<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Self::Args<'a>, ArgError> {
        self.0.parse(argv)
    }

    fn arg_candidates(&self, editor: &Editor) -> Vec<Cow<'static, str>> {
        self.0.arg_candidates(editor)
    }
}

impl ParseArgs for LuaOperator {
    type Args<'a> = <LuaCommand as ParseArgs>::Args<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Self::Args<'a>, ArgError> {
        self.0.parse(argv)
    }

    fn arg_candidates(&self, editor: &Editor) -> Vec<Cow<'static, str>> {
        self.0.arg_candidates(editor)
    }
}

impl Motion for LuaMotion {
    fn target(
        &self,
        document: &Document,
        editor: &mut MotionCx<'_>,
        count: Option<u32>,
        (argv, parsed): <Self as ParseArgs>::Args<'_>,
    ) -> Option<usize> {
        let command = &self.0;
        let seen: &Editor = editor;
        let called = command.lua.scope(|scope| {
            let cx = command.lua.create_table()?;
            cx.set(
                "count",
                scope.create_function(|_, _: Value| Ok(document.subs.count()))?,
            )?;
            cx.set(
                "line",
                scope.create_function(|_, (_, at): (Value, i64)| {
                    Ok(usize::try_from(at - 1)
                        .ok()
                        .and_then(|at| document.subs.lines().get(at))
                        .map(|line| LineView(std::sync::Arc::clone(line))))
                })?,
            )?;
            cx.set(
                "current",
                scope.create_function(|_, _: Value| {
                    Ok(document.subs.current_sub().map(|at| at + 1))
                })?,
            )?;
            cx.set(
                "viewport",
                scope.create_function(|_, _: Value| {
                    Ok((seen.viewport.top + 1, seen.viewport.height))
                })?,
            )?;
            let arguments =
                command.arguments(argv, count, parsed.as_ref(), seen.modal.input.register)?;
            command.run.call::<Option<i64>>((cx, arguments))
        });
        match called {
            Ok(line) => line.map(|line| {
                let last = document.subs.count().saturating_sub(1);
                usize::try_from(line.saturating_sub(1)).map_or(0, |at| at.min(last))
            }),
            Err(error) => {
                editor.flash(match cause::<Usage>(&error) {
                    Some(usage) => format!("{}: {usage}", command.name),
                    None => failure(&error),
                });
                None
            }
        }
    }
}

impl Operator for LuaOperator {
    fn run(
        &self,
        cx: &mut Cx<'_>,
        span: Span,
        count: Option<u32>,
        (argv, parsed): <Self as ParseArgs>::Args<'_>,
    ) -> CommandResult {
        let command = &self.0;
        let register = cx.editor().modal.input.register;
        let (document, _, _) = cx.parts();
        let subs = &document.ok_or(CommandError::NoDocument)?.subs;
        let Some(current) = subs.current_sub() else {
            return Ok(());
        };
        let lines = match span {
            Span::Doubled if subs.selection.is_some() => SpanLines::List(subs.target_indices()),
            Span::Doubled => {
                let count = count.unwrap_or(1).max(1) as usize;
                SpanLines::Range {
                    first: current,
                    last: subs.clamp_index(current.saturating_add(count - 1)),
                }
            }
            Span::To(target) => {
                let target = subs.clamp_index(target);
                SpanLines::Range {
                    first: current.min(target),
                    last: current.max(target),
                }
            }
        };
        let lines = SpanView {
            lines,
            doubled: matches!(span, Span::Doubled),
        };
        let lua = &command.lua;
        let host = jobs::host(lua).map_err(|e| CommandError::Failed(e.to_string()))?;
        host.enter(cx.editor_mut().services.jobs.poster(), cx.document_key());
        let ran = (|| {
            let arguments = command.arguments(argv, count, parsed.as_ref(), register)?;
            let span = lua.create_userdata(lines)?;
            lend(lua, cx, |handle| {
                command.run.call::<()>((handle, span, arguments))
            })
        })();
        host.leave();
        ran.map_err(|e| match cause::<Usage>(&e) {
            Some(usage) => CommandError::Args {
                command: command.name.clone(),
                message: usage.0.clone(),
            },
            None => CommandError::Failed(failure(&e)),
        })
    }
}

/// `span` in a plugin's operator: its lines, and whether its key was
/// typed twice.
pub(super) struct SpanView {
    pub(super) lines: SpanLines,
    doubled: bool,
}

/// The 0-based lines of a [`SpanView`], ascending. A range for what a
/// motion or a count covers, so a big one is two numbers; a list only
/// for a selection, which need not be contiguous.
pub(super) enum SpanLines {
    Range { first: usize, last: usize },
    List(Vec<usize>),
}

impl SpanLines {
    fn first(&self) -> Option<usize> {
        match self {
            Self::Range { first, .. } => Some(*first),
            Self::List(lines) => lines.first().copied(),
        }
    }

    fn last(&self) -> Option<usize> {
        match self {
            Self::Range { last, .. } => Some(*last),
            Self::List(lines) => lines.last().copied(),
        }
    }

    /// How many lines it covers.
    pub(super) fn count(&self) -> usize {
        match self {
            Self::Range { first, last } => last - first + 1,
            Self::List(lines) => lines.len(),
        }
    }
}

impl UserData for SpanView {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("first", |_, this| Ok(this.lines.first().map(|at| at + 1)));
        fields.add_field_method_get("last", |_, this| Ok(this.lines.last().map(|at| at + 1)));
        fields.add_field_method_get("count", |_, this| Ok(this.lines.count()));
        fields.add_field_method_get("contiguous", |_, this| {
            Ok(matches!(this.lines, SpanLines::Range { .. }))
        });
        fields.add_field_method_get("doubled", |_, this| Ok(this.doubled));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("lines", |_, this, ()| {
            Ok(match &this.lines {
                SpanLines::Range { first, last } => (first + 1..=last + 1).collect::<Vec<_>>(),
                SpanLines::List(lines) => lines.iter().map(|at| at + 1).collect(),
            })
        });
    }
}
