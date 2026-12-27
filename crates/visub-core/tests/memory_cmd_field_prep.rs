//! Memory budgets for the field edit and the field motions and operators
//! (round "field-prep").
//!
//! Opening a field copies it twice (what was typed, what it was), moving
//! its cursor by a field motion allocates nothing, and an operator on a
//! motion's range in a big document costs about one line, not the
//! document. Each budget sits at or a little above the number measured
//! when it was written (noted beside it).

mod common;

use std::ops::Range;

use visub_core::cmd::{
    self, ArgError, Argv, CommandResult, Cx, FieldMotion, FieldOperator, Handler, ParseArgs,
    Registry, Spec, builtin, no_args,
};
use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::field_edit::{CursorAt, FieldEdit, FieldName};
use visub_core::session::{Core, Session};
use visub_core::state::VimMode;

install!();

const LINES: usize = 10_000;

/// The next character, from the cursor.
struct Right;
impl ParseArgs for Right {
    type Args<'a> = ();
    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}
impl FieldMotion for Right {
    fn range(
        &self,
        edit: &FieldEdit,
        _: Option<&str>,
        _: Option<u32>,
        (): (),
    ) -> Option<Range<usize>> {
        let end = edit.next_boundary(edit.cursor());
        (end > edit.cursor()).then_some(edit.cursor()..end)
    }
    fn navigate(&self, edit: &mut FieldEdit, _: VimMode, _: Option<u32>, (): ()) -> bool {
        let end = edit.next_boundary(edit.cursor());
        edit.set_cursor(end);
        true
    }
}

/// Deletes its range and writes the field back.
struct Delete;
impl ParseArgs for Delete {
    type Args<'a> = ();
    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}
impl FieldOperator for Delete {
    fn run(&self, cx: &mut Cx<'_>, range: Range<usize>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        if let (Some(document), Some(edit)) = (document, editor.modal.field_edit.as_mut()) {
            edit.replace_range(range, "");
            edit.commit(&mut document.subs);
        }
        Ok(())
    }
}

fn big_session() -> (Session, Registry) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    registry
        .register(Spec::new("right").hidden(), Handler::field_motion(Right))
        .unwrap();
    registry
        .register(
            Spec::new("delete").hidden(),
            Handler::field_operator(Delete),
        )
        .unwrap();
    let mut session = Session::new(Core::default());
    let mut document = Document::new();
    document.subs = SubsNamespace::new(
        (0..LINES)
            .map(|i| SubtitleLine::with_text(&format!("{i:05} the quick brown fox")))
            .collect(),
    );
    document.subs.set_current(Some(LINES / 2));
    session.core.open(document);
    session.pump().unwrap();
    (session, registry)
}

fn open_field(session: &mut Session) {
    let subs = &mut session.core.documents.active_mut().unwrap().document.subs;
    let mut edit = FieldEdit::start(subs, FieldName::Text, false, CursorAt::End).unwrap();
    edit.set_cursor(0);
    session.core.editor.modal.field_edit = Some(edit);
}

#[test]
fn opening_a_field_copies_it_twice() {
    let (mut session, _) = big_session();
    let subs = &mut session.core.documents.active_mut().unwrap().document.subs;
    let (edit, usage) =
        common::measure(|| FieldEdit::start(subs, FieldName::Text, false, CursorAt::End));
    assert!(edit.is_some());
    assert!(usage.allocations <= 4, "{usage:?}"); // measured 4
    assert!(usage.retained <= 64, "{usage:?}"); // measured 58, the text twice
}

#[test]
fn moving_by_a_field_motion_allocates_nothing() {
    let (mut session, registry) = big_session();
    open_field(&mut session);
    let right = registry.resolve("right").unwrap();
    cmd::navigate(&mut session.core, &registry, right, None, Argv::NONE).unwrap();
    let (moved, usage) = common::measure(|| {
        cmd::navigate(&mut session.core, &registry, right, None, Argv::NONE).unwrap()
    });
    assert!(moved);
    assert_eq!(usage.allocations, 0, "{usage:?}"); // measured 0
}

#[test]
fn an_operator_on_a_range_costs_a_line_not_the_document() {
    let (mut session, registry) = big_session();
    open_field(&mut session);
    let [right, delete] = ["right", "delete"].map(|name| registry.resolve(name).unwrap());
    let apply = |core: &mut Core| {
        cmd::apply_field_operator(core, &registry, delete, right, None, Argv::NONE).unwrap()
    };
    apply(&mut session.core);
    session.pump().unwrap();
    let (applied, usage) = common::measure(|| apply(&mut session.core));
    assert!(applied);
    assert!(usage.peak <= 512, "{usage:?}"); // measured 400
    assert!(usage.allocations <= 6, "{usage:?}"); // measured 4
}
