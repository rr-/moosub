//! The problem listing of `visub run --problems`: the editor's problems
//! engine on the active document, as Python's headless session lists
//! `editor.line_problems`. The checkers are the plugins' and the
//! document's own scripts' (the `plugins` module loads them); the
//! video's frame times reach them when `--video` loaded one.

use std::cell::RefCell;
use std::rc::Rc;

use visub_core::headless::{Checks, LineProblem};
use visub_core::problems::{Environment, Problem, checking_language};
use visub_core::session::Core;

use crate::plugins::ScriptLinter;

/// The scene cuts of the active video, in ms; filled by the video loader.
pub(crate) type SceneCuts = Rc<RefCell<Vec<i64>>>;

/// [`Checks`] backed by the editor's problems engine.
#[derive(Debug, Default)]
pub(crate) struct EngineChecks {
    pub(crate) scene_cuts: SceneCuts,
    /// The document linter, told the `trust_all_scripts` setting.
    pub(crate) linter: Option<Rc<ScriptLinter>>,
}

impl Checks for EngineChecks {
    fn line_problems(&mut self, core: &Core) -> Vec<(usize, Vec<LineProblem>)> {
        let Some(open) = core.documents.active() else {
            return Vec::new();
        };
        if let Some(linter) = &self.linter {
            linter.trust_all.set(core.editor.settings.trust_all_scripts);
        }
        let document = &open.document;
        let language = checking_language(document);
        let cuts = self.scene_cuts.borrow();
        let environment = Environment {
            scene_changes_ms: &cuts,
            frame_times_ms: core.editor.media.frame_times(),
            ..Environment::of(document, &language).at_version(core.editor.content_version)
        };
        let lines = document.subs.lines();
        let found =
            core.editor
                .problems
                .borrow_mut()
                .line_problems(lines, 0..lines.len(), &environment);
        found
            .into_iter()
            .map(|(index, problems)| (index, problems.iter().map(line_problem).collect()))
            .collect()
    }
}

fn line_problem(problem: &Problem) -> LineProblem {
    LineProblem {
        start: problem.start,
        end: problem.end,
        message: problem.message.to_string(),
        fix: problem.fix.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::rc::Rc;

    use visub_core::headless::{Headless, Options};
    use visub_core::problems::{LineChecker, LineContext, Problem};

    use super::*;

    /// Flags "oops", and says how many scene cuts it saw.
    struct Oops;

    impl LineChecker for Oops {
        fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
            let text = &context.line().text;
            if let Some(start) = text.find("oops") {
                let message = format!("oops ({} cuts)", context.scene_changes_ms.len());
                found.push(Problem::new(start, start + 4, message).with_fix(""));
            }
        }
    }

    #[test]
    fn the_engine_s_problems_are_listed_by_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("subs.ass");
        fs::write(
            &path,
            "[Events]\nFormat: Layer, Start, End, Style, Text\n\
             Dialogue: 0,0:00:00.00,0:00:01.00,Default,line 1\n\
             Dialogue: 0,0:00:01.00,0:00:02.00,Default,line 2 oops\n",
        )
        .unwrap();
        let checks = EngineChecks::default();
        checks.scene_cuts.borrow_mut().push(500);
        let options = Options {
            checks: Some(Box::new(checks)),
            ..Options::default()
        };
        let mut bsub = Headless::open(&[path], options).unwrap();
        let problems = bsub.core_mut().editor.problems.get_mut();
        problems.register_line_checker("oops", Rc::new(Oops));
        let listed = bsub.problems();
        let expected = LineProblem {
            start: 7,
            end: 11,
            message: "oops (1 cuts)".to_owned(),
            fix: Some(String::new()),
        };
        assert_eq!(listed, BTreeMap::from([(2, vec![expected])]));
    }
}
