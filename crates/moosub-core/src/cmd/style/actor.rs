//! Port of `actor_commands.py`: `:actors`; `actor_rename` is Lua, the
//! repo's `commands/actor_rename.lua`.
//!
//! Differences from Python: `:actors` shows its rows as plain text (see
//! [the parent module](super)), so renaming happens through
//! `actor_rename` only, not on the popup's row.

use std::collections::HashMap;

use crate::cmd::style::show_list;
use crate::cmd::{CommandError, CommandResult, Cx, Edit, Registry};
use crate::document::SubsNamespace;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Actors>()?;
    Ok(())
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

#[derive(Default)]
struct Actors;

command!(
    Actors,
    AsEdit,
    "actors",
    "list the actors with their line counts"
);

no_args!(Actors);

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

    #[test]
    fn actors_are_listed_in_speaking_order_with_counts() {
        let (mut core, registry) = cast(&["Mako", "Guy", "Mako", "", "Mako's Dad"]);
        ex(&mut core, &registry, "actors");
        assert_eq!(core.editor.modal.mode, VimMode::Overlay);
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Actors");
        assert_eq!(overlay.rows, ["Mako (2)", "Guy (1)", "Mako's Dad (1)"]);
    }
}
