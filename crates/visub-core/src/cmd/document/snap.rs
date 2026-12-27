//! `:snap`, the port of `SnapCommand` of
//! `bubblesub2/commands/include_commands.py`.
//!
//! Differences from Python: the video's scene cuts come from the editor's
//! [`CutSource`](crate::include_snap::CutSource), which a frontend with a
//! media backend sets (`Editor::cuts`); without one the command says so.

use std::fmt::Write;

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry, no_args};
use crate::include_snap::snap;
use crate::includes::{IncludeCache, format_snap, format_time};

#[derive(Default)]
struct Snap;

command!(
    Snap,
    AsEdit,
    "snap",
    "line the current line's included lines up with this video's scene cuts, where \
     they're a frame or two off the included file's"
);

impl ParseArgs for Snap {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl Edit for Snap {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let not_one = || CommandError::Failed("Not a line that includes another file".to_owned());
        let index = document
            .subs
            .current_sub()
            .filter(|&index| {
                document
                    .subs
                    .get(index)
                    .is_some_and(|line| !line.extras().include.is_empty())
            })
            .ok_or_else(not_one)?;
        let cannot = |why: &str| CommandError::Failed(format!("Cannot snap: {why}"));
        let cuts = editor
            .services
            .cuts
            .as_deref_mut()
            .ok_or_else(|| cannot("no video backend"))?;
        let snapped = snap(
            cuts,
            &mut IncludeCache::new(),
            document,
            document.subs.line(index),
        );
        let snapped = snapped.map_err(|error| cannot(&error.to_string()))?;
        let text = format_snap(&snapped.snaps);
        if text != document.subs.line(index).extras().snap {
            document.subs.line_mut(index).extras_mut().snap = text;
        }
        let mut message = format!(
            "{} edges on cuts, {} moved",
            snapped.on_cuts,
            snapped.snaps.len()
        );
        if !snapped.unmatched.is_empty() {
            let missed: Vec<String> = snapped.unmatched.iter().map(|&t| format_time(t)).collect();
            write!(
                message,
                "; no cut here for {} (another edit?)",
                missed.join(", ")
            )
            .expect("a String takes writes");
        }
        editor.flash(message);
        Ok(())
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Snap>().map(drop)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;
    use std::path::Path;

    use crate::cmd::testing::{ex, setup};
    use crate::include_snap::CutSource;
    use crate::includes::IncludeError;
    use crate::subtitle_files::load_subtitles;
    use crate::test_support::TempDir;

    // test_include_snap.py through the command: cuts a fake supplies, by
    // the video's file name.
    #[derive(Debug)]
    struct Canned(HashMap<&'static str, Vec<i64>>);

    impl CutSource for Canned {
        fn cuts(
            &mut self,
            video: &Path,
            _: i64,
            _: i64,
            out: &mut Vec<i64>,
        ) -> Result<f64, IncludeError> {
            let name = video.file_name().unwrap().to_string_lossy().into_owned();
            let Some(found) = self.0.get(name.as_str()) else {
                return Err(IncludeError(name));
            };
            out.clone_from(found);
            Ok(1000.0 / 24.0)
        }
    }

    #[test]
    fn snap_stores_the_moves_in_the_line_and_says_what_it_did() {
        let dir = TempDir::new();
        fs::write(
            dir.path().join("op.bsub"),
            "[Script Info]\nVideo File: theirs.mkv\nLanguages: en\n\n[Events]\n\n\
             0:00:00.500 0:00:01.500 Default\n  en: before\n\n\
             0:00:01.500 0:00:02.500 Default\n  en: after\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("ep.bsub"),
            "[Script Info]\nVideo File: ours.mkv\nLanguages: en\n\n[Events]\n\n\
             0:00:00.000 0:00:03.000 Default | [op]\n  include: op.bsub\n",
        )
        .unwrap();
        let (mut core, registry) = setup(1);
        core.documents.active_mut().unwrap().document =
            load_subtitles(&dir.path().join("ep.bsub")).unwrap();
        ex(&mut core, &registry, "snap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Cannot snap: no video backend")
        );
        core.editor.services.cuts = Some(Box::new(Canned(HashMap::from([
            ("theirs.mkv", vec![1500]),
            ("ours.mkv", vec![1542]),
        ]))));
        ex(&mut core, &registry, "snap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("1 edges on cuts, 1 moved")
        );
        let open = core.documents.active().unwrap();
        assert_eq!(open.document.subs.line(0).extras().snap, "0:00:01.500 +42");
        assert_eq!(open.history.undo_len(), 1);
    }

    #[test]
    fn a_line_that_includes_nothing_is_refused() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "snap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Not a line that includes another file")
        );
    }
}
