//! `cycle_actor` and `cycle_style`: step a field through the values the
//! nearby lines use, most recent first, like alt-tab.
//!
//! Differences from Python: `cycle_style` offers the document's own
//! styles, not its includes' (the include cache is not reachable from a
//! command yet).

use std::collections::HashMap;

use crate::cmd::ArgError;
use crate::cmd::grid::args::words;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Spec};
use crate::document::{SubsNamespace, SubtitleLine};
use crate::editor::CycleMemo;

/// How far `cycle_actor` looks for the scene's recent actors, in lines
/// each way.
const NEARBY_LINES: usize = 10;

pub(super) fn commands() -> [(Spec, Handler); 2] {
    [
        (
            Spec::new("cycle_actor").describe(
                "cycle the actor field through the actors of the nearby lines, most \
                 recently used (above this line) first, then the document's others, \
                 most used first",
            ),
            Handler::edit(Cycle::Actor),
        ),
        (
            Spec::new("cycle_style").describe(
                "cycle the style field through the styles in use and defined, most \
                 recently used (above this line) first",
            ),
            Handler::edit(Cycle::Style),
        ),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cycle {
    Actor,
    Style,
}

impl Cycle {
    const fn what(self) -> &'static str {
        match self {
            Self::Actor => "actor",
            Self::Style => "style",
        }
    }

    fn value_of(self, line: &SubtitleLine) -> &str {
        match self {
            Self::Actor => &line.actor,
            Self::Style => &line.style,
        }
    }

    fn set(self, line: &mut SubtitleLine, value: &str) {
        match self {
            Self::Actor => value.clone_into(&mut line.actor),
            Self::Style => line.style = value.into(),
        }
    }

    /// The values to cycle through, most recently used first: as found
    /// going up from `targets`, then down from them, then (for actors)
    /// the document's others, most used first, then `defined` ones not
    /// used. The lines being changed don't count, so repeated presses
    /// walk one stable list.
    fn recent<'a>(
        self,
        subs: &'a SubsNamespace,
        targets: &[usize],
        defined: impl Iterator<Item = &'a str>,
    ) -> Vec<String> {
        let (first, last) = (targets[0], targets[targets.len() - 1]);
        let (up, down_end) = match self {
            Self::Actor => (
                first.saturating_sub(NEARBY_LINES),
                subs.count().min(last + 1 + NEARBY_LINES),
            ),
            Self::Style => (0, subs.count()),
        };
        let nearby = (up..first).rev().chain(first + 1..down_end);
        let mut found: Vec<&str> = Vec::new();
        let mut add = |value: &'a str| {
            if !value.is_empty() && !found.contains(&value) {
                found.push(value);
            }
        };
        for index in nearby.filter(|index| targets.binary_search(index).is_err()) {
            add(self.value_of(subs.line(index)));
        }
        if self == Self::Actor {
            let mut counts: HashMap<&str, usize> = HashMap::new();
            for line in subs.iter() {
                *counts.entry(self.value_of(line)).or_default() += 1;
            }
            let mut by_use: Vec<(&str, usize)> = counts.into_iter().collect();
            by_use.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            for (value, _) in by_use {
                add(value);
            }
        }
        defined.for_each(&mut add);
        found.into_iter().map(str::to_owned).collect()
    }
}

impl ParseArgs for Cycle {
    type Args<'a> = bool;

    /// Whether to go backwards.
    fn parse(&self, argv: Argv<'_>) -> Result<bool, ArgError> {
        Ok(words(argv, ["--reverse"], 0)?.has(0))
    }
}

impl Edit for Cycle {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, reverse: bool) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let subs = &mut document.subs;
        let Some(cursor) = subs.current_sub().filter(|_| !subs.is_empty()) else {
            return Ok(());
        };
        let what = self.what();
        let targets: Vec<usize> = match &subs.selection {
            Some(selection) if selection.len() > 1 => selection.ordered_indices().to_vec(),
            _ => vec![cursor],
        };
        let current = self.value_of(subs.line(cursor));
        let memo = editor.cycle_memo.take().filter(|memo| {
            memo.what == what && memo.targets == targets && memo.values[memo.index] == current
        });
        // pressed again: carry on along the same list; else the line's own
        // value is where the cycle starts, so the first press goes to the
        // most recent other one
        let (values, start) = if let Some(memo) = memo {
            (memo.values, Some(memo.index))
        } else {
            let defined = document.styles.iter().map(|style| style.name.as_str());
            let defined = defined.filter(|_| *self == Self::Style);
            let mut values = self.recent(subs, &targets, defined);
            if current.is_empty() {
                (values, None)
            } else {
                values.retain(|value| value != current);
                values.insert(0, current.to_owned());
                (values, Some(0))
            }
        };
        if values.is_empty() || (values.len() == 1 && start.is_some()) {
            editor.flash(format!("No other {what}s"));
            return Ok(());
        }
        let len = i64::try_from(values.len()).unwrap_or(i64::MAX);
        let step = i64::from(count.unwrap_or(1));
        let base = match start {
            Some(index) => i64::try_from(index).unwrap_or(0),
            // before the first value going on, at it going back
            None if reverse => 0,
            None => -1,
        };
        let delta = if reverse { -step } else { step };
        // in 0..len, so it fits a usize
        let index = usize::try_from((base + delta).rem_euclid(len)).unwrap_or(0);
        for &target in &targets {
            self.set(subs.line_mut(target), &values[index]);
        }
        editor.flash(format!("{what}: {}", values[index]));
        editor.cycle_memo = Some(CycleMemo {
            what,
            targets,
            values,
            index,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::grid::testing::ex;
    use crate::cmd::testing::setup;
    use crate::document::{AssStyle, SubsNamespace, SubtitleLine};
    use crate::session::Core;

    fn subs(core: &mut Core) -> &mut SubsNamespace {
        &mut core.documents.active_mut().unwrap().document.subs
    }

    fn with_actors(core: &mut Core, actors: &[&str]) {
        subs(core).set_lines(actors.iter().map(|actor| SubtitleLine {
            actor: (*actor).to_owned(),
            ..SubtitleLine::default()
        }));
        subs(core).set_current(Some(0));
    }

    fn styled(core: &mut Core, defined: &[&str], used: &[&str]) {
        core.documents.active_mut().unwrap().document.styles = defined
            .iter()
            .map(|name| AssStyle {
                name: (*name).to_owned(),
                ..AssStyle::default()
            })
            .collect();
        subs(core).set_lines(used.iter().map(|style| SubtitleLine {
            style: (*style).into(),
            ..SubtitleLine::default()
        }));
        subs(core).set_current(Some(0));
    }

    // test_grid_commands.py

    #[test]
    fn cycle_actor_wraps_through_the_actors_used() {
        let (mut core, registry) = setup(0);
        with_actors(&mut core, &["Alice", "Bob", ""]);
        subs(&mut core).set_current(Some(2));
        let mut seen = Vec::new();
        for command in [
            "cycle_actor",
            "cycle_actor",
            "cycle_actor",
            "cycle_actor --reverse",
        ] {
            ex(&mut core, &registry, command);
            seen.push(subs(&mut core).line(2).actor.clone());
        }
        assert_eq!(seen, ["Bob", "Alice", "Bob", "Alice"]);
        assert_eq!(core.editor.flash.as_deref(), Some("actor: Alice"));
    }

    #[test]
    fn cycle_style_wraps_through_the_defined_styles() {
        let (mut core, registry) = setup(0);
        styled(&mut core, &["Default", "Alt"], &["Default"]);
        let mut seen = Vec::new();
        for command in ["cycle_style", "cycle_style", "cycle_style --reverse"] {
            ex(&mut core, &registry, command);
            seen.push(subs(&mut core).line(0).style.to_string());
        }
        assert_eq!(seen, ["Alt", "Default", "Alt"]);
    }

    #[test]
    fn cycle_actor_sets_the_whole_selection() {
        let (mut core, registry) = setup(0);
        with_actors(&mut core, &["Alice", "Bob", ""]);
        subs(&mut core).set_current(Some(1));
        ex(&mut core, &registry, "select_subtitle_number 1 --toggle");
        ex(&mut core, &registry, "select_subtitle_number 3 --toggle");
        ex(&mut core, &registry, "cycle_actor");
        assert_eq!(subs(&mut core).line(0).actor, "Bob");
        assert_eq!(subs(&mut core).line(2).actor, "Bob");
    }

    #[test]
    fn cycle_actor_steps_by_the_count_either_way() {
        for command in ["2cycle_actor", "2cycle_actor --reverse"] {
            let (mut core, registry) = setup(0);
            with_actors(&mut core, &["Alice", "Bob", "Carol", "Dave"]);
            subs(&mut core).set_current(Some(0));
            ex(&mut core, &registry, command);
            assert_eq!(subs(&mut core).line(0).actor, "Carol", "{command}");
        }
    }

    #[test]
    fn cycle_style_offers_the_most_recent_style_first() {
        let (mut core, registry) = setup(0);
        let used = ["Sign", "Default", "Alternative", "Default", "Default"];
        styled(&mut core, &["Default", "Sign"], &used);
        subs(&mut core).set_current(Some(4));
        let mut seen = Vec::new();
        for command in ["cycle_style", "cycle_style", "cycle_style --reverse"] {
            ex(&mut core, &registry, command);
            seen.push(subs(&mut core).line(4).style.to_string());
        }
        // Alternative is not even defined
        assert_eq!(seen, ["Alternative", "Sign", "Alternative"]);
    }

    #[test]
    fn cycle_actor_starts_from_the_last_actor_above() {
        let (mut core, registry) = setup(0);
        with_actors(&mut core, &["Alice", "Bob", "Carol", ""]);
        subs(&mut core).set_current(Some(3));
        ex(&mut core, &registry, "cycle_actor");
        assert_eq!(subs(&mut core).line(3).actor, "Carol");
    }

    #[test]
    fn cycle_style_goes_round_to_the_lines_own_style() {
        let (mut core, registry) = setup(0);
        styled(
            &mut core,
            &["Default"],
            &["Sign", "Default", "Alternative", "Default"],
        );
        subs(&mut core).set_current(Some(3));
        let mut seen = Vec::new();
        for _ in 0..3 {
            ex(&mut core, &registry, "cycle_style");
            seen.push(subs(&mut core).line(3).style.to_string());
        }
        assert_eq!(seen, ["Alternative", "Sign", "Default"]);
    }

    #[test]
    fn cycle_actor_offers_far_actors_by_use_after_the_nearby_ones() {
        let (mut core, registry) = setup(0);
        let mut actors = vec!["Carol", "Bob", "Carol"];
        actors.extend([""; 12]);
        actors.extend(["Alice", ""]);
        with_actors(&mut core, &actors);
        let last = actors.len() - 1;
        subs(&mut core).set_current(Some(last));
        let mut seen = Vec::new();
        for _ in 0..3 {
            ex(&mut core, &registry, "cycle_actor");
            seen.push(subs(&mut core).line(last).actor.clone());
        }
        assert_eq!(seen, ["Alice", "Carol", "Bob"]);
    }

    #[test]
    fn with_nothing_else_to_offer_it_says_so() {
        let (mut core, registry) = setup(0);
        with_actors(&mut core, &["Alice", "Alice"]);
        ex(&mut core, &registry, "cycle_actor");
        assert_eq!(core.editor.flash.as_deref(), Some("No other actors"));
    }
}
