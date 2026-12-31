//! Tabs, `open_include`, and `:tutor`, which opens the bundled tutorial
//! in a tab of its own.
//!
//! Differences from Python: a refusal (the last tab, unsaved changes, a
//! file that cannot be read, a line that includes nothing) is an error
//! for the caller to flash. (`:snap` is in its own module.)

use std::fs;
use std::path::Path;

use crate::cmd::ArgError;
use crate::cmd::util::expand_home;
use crate::cmd::{Argv, CommandError, CommandResult, ParseArgs, Registry, Top, TopLevel, no_args};
use crate::document::Document;
use crate::includes;
use crate::session::Core;
use crate::subtitle_files::{load_subtitles, parse_subtitles};
use crate::view_memory;

/// Reads the subtitle file at `path`, as it was last shown.
fn read_document(core: &Core, path: &Path) -> Result<Document, CommandError> {
    let mut document = load_subtitles(path).map_err(|error| {
        CommandError::Failed(format!("Cannot open {}: {error}", path.display()))
    })?;
    if let Some(paths) = &core.paths {
        view_memory::restore(&mut document, paths);
    }
    Ok(document)
}

/// Opens `document` in a new tab and switches to it.
fn open_tab(core: &mut Core, document: Document) {
    let index = core.open(document);
    core.documents
        .set_active(Some(index))
        .expect("the tab just opened is there");
}

/// `:tabnew [path]`.
#[derive(Default)]
pub(super) struct NewTab;

command!(
    NewTab,
    AsTopLevel,
    "new_tab",
    "open a subtitle file, or a new empty document, in a new tab",
    aliases(&["tabnew"]),
    completes(crate::cmd::ArgCompletion::FromCwd)
);

impl ParseArgs for NewTab {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, ArgError> {
        Ok(argv)
    }
}

impl TopLevel for NewTab {
    fn run(&self, top: Top<'_>, _: Option<u32>, words: Argv<'_>) -> CommandResult {
        let document = if words.is_empty() {
            Document::new()
        } else {
            let path = expand_home(&words.iter().collect::<Vec<_>>().join(" "));
            read_document(top.core, &path)?
        };
        open_tab(top.core, document);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct CloseTab;

command!(
    CloseTab,
    AsTopLevel,
    "close_tab",
    "close the current tab, refusing on the last tab or unsaved changes",
    aliases(&["tabclose"])
);

no_args!(CloseTab);

impl TopLevel for CloseTab {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let documents = &mut top.core.documents;
        if documents.len() <= 1 {
            return Err(CommandError::Failed("Cannot close the last tab".to_owned()));
        }
        let Some(index) = documents.active_index() else {
            return Ok(());
        };
        if documents
            .active()
            .is_some_and(|open| open.history.is_modified())
        {
            return Err(CommandError::Failed(
                "Unsaved changes (use :q! to override)".to_owned(),
            ));
        }
        documents.close(index).expect("the active tab is there");
        Ok(())
    }
}

/// `gt` and `gT`: the next or previous tab, cycling. A count on `gt`
/// names the tab (from 1), as vim's `{n}gt`; on `gT` it is the steps back.
#[derive(Default)]
pub(super) struct SwitchTab<const BACK: bool>;

command!(
    SwitchTab<false>,
    AsTopLevel,
    "next_tab",
    "switch to the next tab, or to tab count (from 1)"
);
command!(
    SwitchTab<true>,
    AsTopLevel,
    "prev_tab",
    "switch to the previous tab (count tabs back)"
);

impl<const BACK: bool> ParseArgs for SwitchTab<BACK> {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl<const BACK: bool> TopLevel for SwitchTab<BACK> {
    fn run(&self, top: Top<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let documents = &mut top.core.documents;
        let len = documents.len();
        if len == 0 {
            return Ok(());
        }
        let active = documents.active_index().unwrap_or(0);
        let count = count.map(|count| usize::try_from(count).unwrap_or(usize::MAX));
        let index = match (BACK, count) {
            (false, Some(count)) if (1..=len).contains(&count) => count - 1,
            (false, Some(_)) => return Ok(()),
            (false, None) => (active + 1) % len,
            (true, steps) => {
                let back = steps.unwrap_or(1).max(1) % len;
                (active + len - back) % len
            }
        };
        documents
            .set_active(Some(index))
            .expect("the index is in range");
        Ok(())
    }
}

/// Opens the file the current line includes, or switches to its tab.
#[derive(Default)]
pub(super) struct OpenInclude;

command!(
    OpenInclude,
    AsTopLevel,
    "open_include",
    "open the file the current line includes, in a tab"
);

no_args!(OpenInclude);

impl TopLevel for OpenInclude {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let not_one = || CommandError::Failed("Not a line that includes another file".to_owned());
        let open = top.core.documents.active().ok_or_else(not_one)?;
        let document = &open.document;
        let line = document
            .subs
            .current_sub()
            .and_then(|index| document.subs.get(index))
            .filter(|line| !line.extras().include.is_empty())
            .ok_or_else(not_one)?;
        let path = includes::resolve(document, &line.extras().include);
        let same_file = |source: &Path| fs::canonicalize(source).is_ok_and(|own| own == path);
        let already = top
            .core
            .documents
            .iter()
            .position(|other| other.document.source_path.as_deref().is_some_and(same_file));
        if let Some(index) = already {
            top.core
                .documents
                .set_active(Some(index))
                .expect("the index is in range");
            return Ok(());
        }
        let document = read_document(top.core, &path)?;
        open_tab(top.core, document);
        Ok(())
    }
}

/// Adds this module's commands to `registry`.
/// The tutorial `:tutor` opens: a line per step, its text what to try and
/// its note why.
const TUTOR: &str = include_str!("../../tutor.moo");

/// `:tutor`: the tutorial in a new tab, as a document with no file, so
/// trying things in it never touches the bundled copy and `:w` asks
/// where to save.
#[derive(Default)]
struct Tutor;

command!(
    Tutor,
    AsTopLevel,
    "tutor",
    "open a short hands-on tutorial in a new tab",
    aliases(&["tutorial"])
);

no_args!(Tutor);

impl TopLevel for Tutor {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let mut document = parse_subtitles(TUTOR.as_bytes(), Path::new("tutor.moo"))
            .map_err(|error| CommandError::Failed(format!("tutor: {error}")))?;
        document.source_path = None;
        open_tab(top.core, document);
        Ok(())
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Tutor>()?;
    registry.add::<NewTab>()?;
    registry.add::<CloseTab>()?;
    registry.add::<SwitchTab<false>>()?;
    registry.add::<SwitchTab<true>>()?;
    registry.add::<OpenInclude>()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::cmd::Registry;
    use crate::cmd::testing::{ex, setup, texts};
    use crate::input::dispatch_key;
    use crate::keymap::{BUNDLED_BINDINGS, Keymap, parse_binding_fields};
    use crate::session::Core;
    use crate::test_support::TempDir;

    // test_document_commands.py, test_include_commands.py

    const ASS: &str = "[Script Info]\nScriptType: v4.00+\n\n[Events]\n\
        Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
        Dialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,line 0\n\
        Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,line 1\n";

    fn active(core: &Core) -> Option<usize> {
        core.documents.active_index()
    }

    #[test]
    fn tutor_opens_the_tutorial_in_a_new_tab_with_no_file() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "tutor");
        assert_eq!((core.documents.len(), active(&core)), (2, Some(1)));
        let open = core.documents.active().unwrap();
        assert!(open.document.source_path.is_none());
        assert!(!open.history.is_modified());
        let subs = &open.document.subs;
        assert!(subs.count() > 10);
        let first = subs.get(0).unwrap();
        assert!(
            first.text.starts_with("Welcome to moosub"),
            "{}",
            first.text
        );
        assert!(!first.note.is_empty());
    }

    #[test]
    fn tabnew_opens_an_empty_tab_and_tabclose_closes_it() {
        let (mut core, registry) = setup(2);
        ex(&mut core, &registry, "tabnew");
        assert_eq!((core.documents.len(), active(&core)), (2, Some(1)));
        assert_eq!(texts(&core), Vec::<String>::new());
        ex(&mut core, &registry, "tabclose");
        assert_eq!((core.documents.len(), active(&core)), (1, Some(0)));
    }

    #[test]
    fn tabnew_with_a_path_opens_the_file() {
        let dir = TempDir::new();
        let path = dir.path().join("other.ass");
        std::fs::write(&path, ASS).unwrap();
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, &format!("tabnew {}", path.display()));
        assert_eq!((core.documents.len(), active(&core)), (2, Some(1)));
        assert_eq!(texts(&core), ["line 0", "line 1"]);
        let opened = &core.documents.active().unwrap().document;
        assert_eq!(opened.source_path.as_deref(), Some(path.as_path()));
    }

    #[test]
    fn refusals_open_and_close_nothing() {
        let dir = TempDir::new();
        let path = dir.path().join("other.ass");
        std::fs::write(&path, ASS).unwrap();
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "tabclose");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Cannot close the last tab")
        );
        let missing = dir.path().join("nope.ass");
        ex(
            &mut core,
            &registry,
            &format!("tabnew {}", missing.display()),
        );
        assert!(
            core.editor
                .flash
                .as_deref()
                .unwrap()
                .starts_with("Cannot open")
        );
        assert_eq!(core.documents.len(), 1);
        ex(&mut core, &registry, &format!("tabnew {}", path.display()));
        ex(&mut core, &registry, "s/line/LINE/");
        ex(&mut core, &registry, "tabclose");
        assert_eq!(core.documents.len(), 2);
        let flash = core.editor.flash.as_deref().unwrap();
        assert!(flash.to_lowercase().contains("unsaved"), "{flash}");
    }

    fn bundled_keymap(registry: &Registry) -> Keymap {
        let mut keymap = Keymap::new();
        for line in BUNDLED_BINDINGS.lines() {
            let words: Vec<&str> = line.split_whitespace().collect();
            if let [mode, keys, rest @ ..] = words.as_slice()
                && !mode.starts_with('#')
                && let Ok(binding) = parse_binding_fields(registry, mode, keys, rest)
            {
                keymap.add(binding);
            }
        }
        keymap
    }

    #[test]
    fn tab_keys_take_a_count() {
        let cases: [(&[&str], usize); 7] = [
            (&["g", "t"], 0),
            (&["2", "g", "t"], 1),
            (&["1", "g", "t"], 0),
            (&["9", "g", "t"], 2),
            (&["g", "T"], 1),
            (&["2", "g", "T"], 0),
            (&["4", "g", "T"], 1),
        ];
        for (keys, expected) in cases {
            let (mut core, registry) = setup(1);
            core.editor.keymap = Arc::new(bundled_keymap(&registry));
            ex(&mut core, &registry, "tabnew");
            ex(&mut core, &registry, "tabnew");
            for key in keys {
                dispatch_key(&mut core, &registry, key).unwrap();
            }
            assert_eq!(active(&core), Some(expected), "{keys:?}");
        }
    }

    #[test]
    fn open_include_opens_the_file_once() {
        let dir = TempDir::new();
        std::fs::write(dir.path().join("other.ass"), ASS).unwrap();
        let (mut core, registry) = setup(2);
        ex(&mut core, &registry, "open_include");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("Not a line that includes another file")
        );
        let document = &mut core.documents.active_mut().unwrap().document;
        document.source_path = Some(dir.path().join("main.ass"));
        document.subs.line_mut(0).extras_mut().include = "other.ass".to_owned();
        ex(&mut core, &registry, "open_include");
        assert_eq!((core.documents.len(), active(&core)), (2, Some(1)));
        assert_eq!(texts(&core), ["line 0", "line 1"]);
        core.documents.set_active(Some(0)).unwrap();
        ex(&mut core, &registry, "open_include");
        assert_eq!((core.documents.len(), active(&core)), (2, Some(1)));
    }
}
