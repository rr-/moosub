//! The check for dialogue that overlaps other dialogue in time.
//!
//! [`Overlap`] is a line checker the app registers (`overlap`): it reports a
//! dialogue line that is on screen at the same time as another dialogue
//! line of the same style and layer, which is what a shift, a duration
//! change or a boundary move leaves behind by accident. Comments, and
//! lines of different styles or layers (signs, songs, a second speaker's
//! row), may overlap freely and are not compared. A line touching the
//! next at exactly its end time does not overlap it.
//!
//! It looks at the lines within three places of the one checked, the
//! window [`Problems`](crate::problems::Problems) caches by, and names
//! the first one it finds.

use crate::document::{LineKind, SubtitleLine};
use crate::problems::{LineChecker, LineContext, Problem};

/// How far from the line checked another line is looked for, as
/// [`Reads::Window`](crate::problems::Reads::Window) covers.
const REACH: usize = 3;

/// The line checker; see the module docs.
#[derive(Debug, Default)]
pub struct Overlap;

fn is_checked(line: &SubtitleLine) -> bool {
    line.kind == LineKind::Dialogue && line.end_time_ms > line.start_time_ms
}

impl LineChecker for Overlap {
    fn check(&self, context: &LineContext<'_>, found: &mut Vec<Problem>) {
        let line = context.line();
        if !is_checked(line) {
            return;
        }
        let first = context.index.saturating_sub(REACH);
        let last = (context.index + REACH).min(context.lines.len() - 1);
        for other_index in first..=last {
            let other = &context.lines[other_index];
            if other_index == context.index
                || !is_checked(other)
                || other.style != line.style
                || other.layer != line.layer
            {
                continue;
            }
            let by = line.end_time_ms.min(other.end_time_ms)
                - line.start_time_ms.max(other.start_time_ms);
            if by > 0 {
                found.push(Problem::new(
                    0,
                    0,
                    format!("overlaps line {} by {by} ms", other_index + 1),
                ));
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::Arc;

    use super::*;
    use crate::document::Document;
    use crate::problems::{Environment, Problems};

    fn line(start: i64, end: i64, style: &str, kind: LineKind) -> Arc<SubtitleLine> {
        Arc::new(SubtitleLine {
            kind,
            style: style.into(),
            start_time_ms: start,
            end_time_ms: end,
            ..SubtitleLine::default()
        })
    }

    fn found(lines: &[Arc<SubtitleLine>]) -> Vec<(usize, String)> {
        let mut problems = Problems::new();
        problems.register_line_checker("overlap", Rc::new(Overlap));
        let document = Document::default();
        let environment = Environment::of(&document, "en");
        problems
            .line_problems(lines, 0..lines.len(), &environment)
            .into_iter()
            .flat_map(|(index, list)| {
                list.iter()
                    .map(|problem| (index, problem.message.to_string()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn names_each_side_of_an_overlap_and_how_much() {
        let lines = [
            line(0, 2000, "Default", LineKind::Dialogue),
            line(1500, 3000, "Default", LineKind::Dialogue),
            line(3000, 4000, "Default", LineKind::Dialogue),
        ];
        assert_eq!(
            found(&lines),
            [
                (0, "overlaps line 2 by 500 ms".to_owned()),
                (1, "overlaps line 1 by 500 ms".to_owned()),
            ]
        );
    }

    #[test]
    fn ignores_comments_other_styles_and_empty_spans() {
        let lines = [
            line(0, 2000, "Default", LineKind::Dialogue),
            line(1000, 3000, "Signs", LineKind::Dialogue),
            line(1000, 3000, "Default", LineKind::Comment),
            line(1000, 1000, "Default", LineKind::Dialogue),
        ];
        assert_eq!(found(&lines), []);
    }
}
