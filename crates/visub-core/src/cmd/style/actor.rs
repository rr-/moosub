//! Port of `actor_commands.py`: `:actors` and `actor_rename`.
//!
//! Differences from Python: `:actors` shows its rows as plain text (see
//! [the parent module](super)), so renaming happens through
//! `actor_rename` only, not on the popup's row.

use std::collections::HashMap;

use crate::cmd::style::show_list;
use crate::cmd::util::failed;
use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec, no_args,
};
use crate::document::SubsNamespace;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([
        (
            Spec::new("actors").describe("list the actors with their line counts"),
            Handler::edit(Actors),
        ),
        (
            Spec::new("actor_rename").describe(
                "rename an actor on every line that uses it (to an existing name, merging the two)",
            ),
            Handler::edit(Rename),
        ),
    ])
}

/// Each actor the lines use, in the order they first speak, with how many
/// lines they have.
pub(super) fn actor_counts(subs: &SubsNamespace) -> Vec<(&str, usize)> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for line in subs.iter() {
        let actor = line.actor.as_str();
        if actor.is_empty() {
            continue;
        }
        let index = *at.entry(actor).or_insert_with(|| {
            counts.push((actor, 0));
            counts.len() - 1
        });
        counts[index].1 += 1;
    }
    counts
}

struct Actors;

impl ParseArgs for Actors {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for Actors {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let rows = actor_counts(&cx.document()?.subs)
            .into_iter()
            .map(|(name, count)| format!("{name} ({count})"))
            .collect();
        show_list(cx.editor_mut(), "Actors", rows);
        Ok(())
    }
}

struct Rename;

impl ParseArgs for Rename {
    type Args<'a> = (&'a str, &'a str);

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<(&'a str, &'a str), String> {
        match (argv.get(0), argv.get(1), argv.get(2)) {
            (Some(old), Some(new), None) => Ok((old, new)),
            (_, _, Some(extra)) => Err(format!("unexpected argument: {extra}")),
            _ => Err("needs the old and the new name".to_owned()),
        }
    }
}

impl Edit for Rename {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (old, new): (&str, &str)) -> CommandResult {
        let subs = &mut cx.document()?.subs;
        let mut renamed = 0;
        for index in 0..subs.count() {
            if subs.line(index).actor == old {
                // renamed to itself: counted, but not copied for nothing
                if old != new {
                    new.clone_into(&mut subs.line_mut(index).actor);
                }
                renamed += 1;
            }
        }
        if renamed == 0 {
            return Err(failed(format!("No lines by \"{old}\"")));
        }
        cx.editor_mut()
            .flash(format!("{old} → {new} ({renamed} lines)"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::testing::{ex, setup};
    use crate::session::Core;
    use crate::state::VimMode;

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut core.documents.active_mut().unwrap().document.subs
    }

    fn cast(actors: &[&str]) -> (Core, Registry) {
        let (mut core, registry) = setup(actors.len());
        for (index, actor) in actors.iter().enumerate() {
            (*actor).clone_into(&mut subs(&mut core).line_mut(index).actor);
        }
        (core, registry)
    }

    fn counts(core: &mut Core) -> Vec<(String, usize)> {
        actor_counts(subs(core))
            .into_iter()
            .map(|(name, count)| (name.to_owned(), count))
            .collect()
    }

    #[test]
    fn actors_are_listed_in_speaking_order_with_counts() {
        let (mut core, registry) = cast(&["Mako", "Guy", "Mako", "", "Mako's Dad"]);
        ex(&mut core, &registry, "actors");
        assert_eq!(core.editor.mode, VimMode::Overlay);
        let overlay = core.editor.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Actors");
        assert_eq!(overlay.rows, ["Mako (2)", "Guy (1)", "Mako's Dad (1)"]);
    }

    #[test]
    fn rename_renames_every_line_and_undoes() {
        let (mut core, registry) = cast(&["Mako", "Guy", "Guy", "Kaoru"]);
        ex(&mut core, &registry, "actor_rename Guy Akira");
        assert_eq!(core.editor.flash.as_deref(), Some("Guy → Akira (2 lines)"));
        let expected = [("Mako", 1), ("Akira", 2), ("Kaoru", 1)];
        assert_eq!(counts(&mut core), expected.map(|(n, c)| (n.to_owned(), c)));
        ex(&mut core, &registry, "undo");
        let expected = [("Mako", 1), ("Guy", 2), ("Kaoru", 1)];
        assert_eq!(counts(&mut core), expected.map(|(n, c)| (n.to_owned(), c)));
    }

    #[test]
    fn rename_merges_into_an_existing_actor() {
        let (mut core, registry) = cast(&["Mako", "Mako-chan", "Mako"]);
        ex(&mut core, &registry, "actor_rename Mako-chan Mako");
        assert_eq!(counts(&mut core), [("Mako".to_owned(), 3)]);
    }

    #[test]
    fn rename_takes_quoted_names() {
        let (mut core, registry) = cast(&["Mako's Dad", "Mako"]);
        ex(
            &mut core,
            &registry,
            "actor_rename \"Mako's Dad\" 'Dragon King'",
        );
        let expected = [("Dragon King", 1), ("Mako", 1)];
        assert_eq!(counts(&mut core), expected.map(|(n, c)| (n.to_owned(), c)));
    }

    #[test]
    fn rename_says_when_nobody_has_the_name() {
        let (mut core, registry) = cast(&["Mako"]);
        ex(&mut core, &registry, "actor_rename Guy Akira");
        assert_eq!(core.editor.flash.as_deref(), Some("No lines by \"Guy\""));
        let open = core.documents.active().unwrap();
        assert_eq!(open.history.undo_len(), 0);
    }
}
