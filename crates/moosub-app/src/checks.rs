//! The problem listing of `moosub run --problems`: the editor's problems
//! engine on the active document, as Python's headless session lists
//! `editor.line_problems`. The checkers are the plugins' and the
//! document's own scripts' (the `plugins` module loads them); the
//! video's frame times and scene cuts (`Media::scene_cuts`) reach them
//! when a video loaded.

use moosub_core::headless::{Checks, LineProblem};
use moosub_core::problems::{Environment, Problem, checking_language};
use moosub_core::session::Core;

/// [`Checks`] backed by the editor's problems engine.
#[derive(Debug)]
pub(crate) struct EngineChecks;

impl Checks for EngineChecks {
    fn line_problems(&mut self, core: &Core) -> Vec<(usize, Vec<LineProblem>)> {
        let Some(open) = core.documents.active() else {
            return Vec::new();
        };
        let document = &open.document;
        let language = checking_language(document);
        let environment = Environment::for_editor(document, &language, &core.editor);
        let lines = document.subs.lines();
        let found = core.editor.services.problems.borrow_mut().line_problems(
            lines,
            0..lines.len(),
            &environment,
        );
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

    use moosub_core::headless::{Headless, Options};
    use moosub_core::problems::{LineChecker, LineContext, Problem};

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
        let options = Options {
            checks: Some(Box::new(EngineChecks)),
            ..Options::default()
        };
        let mut bsub = Headless::open(&[path], options).unwrap();
        bsub.core_mut().editor.services.media.set_scene_cuts(&[500]);
        let problems = bsub.core_mut().editor.services.problems.get_mut();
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
