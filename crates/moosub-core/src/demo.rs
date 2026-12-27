//! Port of bubblesub2/demo.py: the placeholder document a frontend opens
//! when launched with no file. One definition of "no document", so the
//! frontends cannot drift apart.

use crate::document::{Document, SubsNamespace, SubtitleLine};
use crate::session::Core;
use crate::settings::SettingsStore;

/// Three timed lines, the first one current.
pub fn demo_document() -> Document {
    let line = |text: &str, start_time_ms, end_time_ms| SubtitleLine {
        start_time_ms,
        end_time_ms,
        ..SubtitleLine::with_text(text)
    };
    let mut document = Document::new();
    document.subs = SubsNamespace::new(vec![
        line("First subtitle", 0, 1500),
        line("Second subtitle", 2000, 3500),
        line("Third subtitle", 4000, 5600),
    ]);
    document
}

/// A core with the demo document open and active.
pub fn demo_core(settings: SettingsStore) -> Core {
    let mut core = Core::new(settings);
    core.open(demo_document());
    core
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_has_three_timed_lines_the_first_current() {
        let core = demo_core(SettingsStore::default());
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(0));
        let lines: Vec<_> = subs
            .lines()
            .iter()
            .map(|line| (line.text.as_str(), line.start_time_ms, line.end_time_ms))
            .collect();
        assert_eq!(
            lines,
            [
                ("First subtitle", 0, 1500),
                ("Second subtitle", 2000, 3500),
                ("Third subtitle", 4000, 5600),
            ]
        );
    }
}
