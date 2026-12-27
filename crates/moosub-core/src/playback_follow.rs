//! Seeks playback to the current line when it changes: port of
//! `bubblesub2/events/playback_follow.py`.
//!
//! The session's subscribers call [`apply`] when the active document or
//! its current line changes. Python's `suspended()` context manager (a
//! line change that must not seek, such as autochain) is
//! [`suspend`] / [`resume`] here, since the events are delivered later,
//! at the next pump, not inside the caller's scope.

use crate::document::Document;
use crate::editor::Editor;
use crate::media::backend::WARM_TIMES;

/// Resets the waveform's scroll, and if `playback_follow` is on, seeks to
/// the current line's start, keeping the paused state.
pub fn apply(editor: &mut Editor, document: &Document) {
    warm_around_current(editor, document);
    if editor.services.media.take_follow_skip() || editor.services.media.follow_suspended() {
        return;
    }
    if editor.settings.waveform_scroll_offset_ms != 0 {
        editor
            .settings
            .edit(|settings| settings.waveform_scroll_offset_ms = 0);
    }
    if !editor.settings.playback_follow {
        return;
    }
    let subs = &document.subs;
    let Some(index) = subs.current_sub().filter(|&index| index < subs.count()) else {
        return;
    };
    let pause = !editor.services.media.playback.paused();
    editor
        .services
        .media
        .seek(subs.line(index).start_time_ms, pause);
}

/// Tells the player where seeks are likely next: the current line's
/// start and end, then its neighbours'.
fn warm_around_current(editor: &mut Editor, document: &Document) {
    let subs = &document.subs;
    let Some(index) = subs.current_sub().filter(|&index| index < subs.count()) else {
        return;
    };
    let mut times = [None; WARM_TIMES];
    let near = [Some(index), index.checked_sub(1), index.checked_add(1)];
    let lines = near.into_iter().flatten().filter(|&i| i < subs.count());
    for (slots, line) in times.as_chunks_mut::<2>().0.iter_mut().zip(lines) {
        let line = subs.line(line);
        slots[0] = Some(line.start_time_ms);
        slots[1] = Some(line.end_time_ms);
    }
    editor.services.media.warm(times);
}

/// Line changes stop seeking until the matching [`resume`].
pub fn suspend(editor: &mut Editor) {
    editor.services.media.suspend_follow();
}

/// Ends one [`suspend`].
pub fn resume(editor: &mut Editor) {
    editor.services.media.resume_follow();
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::rc::Rc;

    use super::*;
    use crate::cmd::testing::ex;
    use crate::cmd::{Registry, builtin};
    use crate::document::{SubsNamespace, SubtitleLine};
    use crate::media::host::fakes::{Log, hub};
    use crate::session::{Core, Session};
    use crate::test_support::TempDir;

    struct Rig {
        session: Session,
        log: Rc<RefCell<Log>>,
        _dir: TempDir,
    }

    /// Three lines starting at 0, 1000 and 2000 ms over a fake video.
    fn rig() -> Rig {
        let dir = TempDir::new();
        fs::write(dir.path().join("clip.mkv"), b"").unwrap();
        let mut document = Document::new();
        document.subs = SubsNamespace::new(
            (0..3)
                .map(|i| {
                    let mut line = SubtitleLine::with_text("x");
                    line.start_time_ms = i * 1000;
                    line.end_time_ms = i * 1000 + 900;
                    line
                })
                .collect(),
        );
        document.source_path = Some(dir.path().join("episode.bsub"));
        document
            .script_info
            .insert("Video File", "clip.mkv".to_owned());
        document.refresh_video_entries();
        let mut core = Core::default();
        let log = Rc::default();
        core.editor.services.media.install(Box::new(hub(&log)));
        core.open(document);
        let mut session = Session::new(core);
        session.pump().unwrap();
        log.borrow_mut().commands.clear();
        Rig {
            session,
            log,
            _dir: dir,
        }
    }

    fn go(rig: &mut Rig, to: usize) {
        let documents = &mut rig.session.core.documents;
        documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .set_current(Some(to));
        rig.session.pump().unwrap();
    }

    #[test]
    fn a_new_current_line_seeks_to_its_start() {
        let mut rig = rig();
        go(&mut rig, 2);
        assert_eq!(rig.log.borrow().seeks(), [2000]);
    }

    #[test]
    fn it_does_nothing_with_the_setting_off_or_while_suspended() {
        let mut rig = rig();
        rig.session
            .core
            .editor
            .settings
            .edit(|settings| settings.playback_follow = false);
        go(&mut rig, 1);
        rig.session
            .core
            .editor
            .settings
            .edit(|settings| settings.playback_follow = true);
        suspend(&mut rig.session.core.editor);
        go(&mut rig, 2);
        assert!(rig.log.borrow().seeks().is_empty());
        resume(&mut rig.session.core.editor);
        go(&mut rig, 0);
        assert_eq!(rig.log.borrow().seeks(), [0]);
    }

    #[test]
    fn a_skipped_line_change_does_not_seek_and_the_next_one_does() {
        let mut rig = rig();
        rig.session.core.editor.services.media.skip_next_follow();
        go(&mut rig, 2);
        assert!(rig.log.borrow().seeks().is_empty());
        go(&mut rig, 1);
        assert_eq!(rig.log.borrow().seeks(), [1000]);
    }

    #[test]
    fn seek_and_a_chained_end_keep_the_playhead_where_they_put_it() {
        let mut rig = rig();
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        let core = &mut rig.session.core;
        core.editor
            .settings
            .edit(|settings| settings.timing_autochain = true);
        ex(core, &registry, "seek 0:01.5");
        rig.session.pump().unwrap();
        let core = &mut rig.session.core;
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(1));
        assert_eq!(core.editor.services.media.position_ms(), Some(1500));
        ex(core, &registry, "toggle_pause");
        ex(core, &registry, "sub_set_time --end --chain");
        rig.session.pump().unwrap();
        let core = &rig.session.core;
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.current_sub(), Some(2));
        assert_eq!(subs.line(1).end_time_ms, 1500);
        assert_eq!(core.editor.services.media.position_ms(), Some(1500));
        assert_eq!(rig.log.borrow().seeks(), [1500]);
    }

    #[test]
    fn the_waveform_scroll_resets_even_with_the_setting_off() {
        let mut rig = rig();
        rig.session.core.editor.settings.edit(|settings| {
            settings.playback_follow = false;
            settings.waveform_scroll_offset_ms = 500;
        });
        go(&mut rig, 1);
        assert_eq!(
            rig.session.core.editor.settings.waveform_scroll_offset_ms,
            0
        );
    }

    #[test]
    fn with_no_video_it_only_resets_the_scroll() {
        let mut core = Core::default();
        core.open(Document::new());
        let mut session = Session::new(core);
        session.core.editor.settings.edit(|settings| {
            settings.waveform_scroll_offset_ms = 500;
        });
        session.pump().unwrap();
        let Some(open) = session.core.documents.active() else {
            panic!("a document is open");
        };
        let document = &open.document;
        apply(&mut session.core.editor, document);
        assert_eq!(session.core.editor.settings.waveform_scroll_offset_ms, 0);
    }
}
