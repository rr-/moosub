//! Opening, writing and quitting: the file half of the ex commands (`:e`,
//! `:w`, `:saveas`, `:q`, `:qa`, `:cquit`, `:wq`, `:wall`, `:xit`, `:xall`,
//! `:recover`, `:oldfiles`), plus its `:unselect`, `:nohighlight` and
//! `:conflicts`.
//!
//! Every one is top level: they ask the documents' histories whether
//! anything is unsaved, and replace or close documents.
//!
//! Differences from Python: a refusal (unsaved changes, no file name, a
//! file that exists or changed on disk) is an error for the caller to
//! flash, as in the rest of moosub. Saving gets soft breaks only from
//! the measurer a frontend sets on the editor (see [`dump_options`]).

use std::path::{Path, PathBuf};

use crate::ass::DumpOptions;
use crate::cmd::ArgCompletion;
use crate::cmd::ArgError;
use crate::cmd::util::expand_home;
use crate::cmd::{
    Argv, CommandError, CommandResult, Handler, ParseArgs, Registry, Spec, Top, TopLevel, no_args,
};
use crate::disk_sync::{CHANGED_ON_DISK_MESSAGE, DiskSync};
use crate::document::Document;
use crate::editor::Overlay;
use crate::includes::IncludeCache;
use crate::overlay::conflicts_overlay;
use crate::session::{Core, OpenDocument};
use crate::subtitle_files::{converts, load_subtitles, save_subtitles};
use crate::undo::UndoHistory;
use crate::view_memory;

/// Port of `session.py`'s `UNSAVED_CHANGES_MESSAGE`.
pub const UNSAVED_CHANGES: &str = "Unsaved changes (add ! to override)";

fn failed(message: impl Into<String>) -> CommandError {
    CommandError::Failed(message.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Open { force: bool },
    Quit { force: bool },
    QuitAll { force: bool },
    Write { force: bool },
    SaveAs { force: bool },
    Recover,
    WriteQuit { force: bool },
    WriteAll,
    Exit { force: bool },
    ExitAll,
    Unselect,
    NoHighlight,
    FileInfo,
    Conflicts,
    OldFiles,
    OpenOld,
}

struct File(Action);

impl ParseArgs for File {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, ArgError> {
        match self.0 {
            Action::SaveAs { .. } | Action::OpenOld if argv.is_empty() => Err(ArgError::Invalid(
                "the following arguments are required: path".to_owned(),
            )),
            Action::Open { .. }
            | Action::Write { .. }
            | Action::SaveAs { .. }
            | Action::OpenOld => Ok(argv),
            _ => no_args(argv).map(|()| argv),
        }
    }
}

/// The words, joined back into the path they spell (`:w my file.ass`),
/// `~` expanded.
fn joined(words: Argv<'_>) -> Option<PathBuf> {
    if words.is_empty() {
        return None;
    }
    Some(expand_home(&words.iter().collect::<Vec<_>>().join(" ")))
}

impl TopLevel for File {
    fn run(&self, top: Top<'_>, _: Option<u32>, words: Argv<'_>) -> CommandResult {
        let core = top.core;
        match self.0 {
            Action::Open { force } => open(core, joined(words), force),
            Action::Quit { force } => {
                if !force && active_modified(core) {
                    return Err(failed(UNSAVED_CHANGES));
                }
                quit_active(core);
                Ok(())
            }
            Action::QuitAll { force } => {
                if !force && core.documents.iter().any(|open| open.history.is_modified()) {
                    return Err(failed(UNSAVED_CHANGES));
                }
                core.editor.quit_requested = true;
                Ok(())
            }
            Action::Write { force } => write(core, joined(words), force),
            Action::SaveAs { force } => {
                let path = joined(words).expect("parse wants a path");
                let index = active_index(core)?;
                let own = core
                    .documents
                    .get(index)
                    .and_then(|open| open.document.source_path.as_deref());
                if !force && own != Some(path.as_path()) && path.exists() {
                    return Err(exists(&path));
                }
                write_document(core, index, Some(path), force)
            }
            Action::Recover => recover(core),
            Action::WriteQuit { force } => {
                write(core, None, force)?;
                quit_active(core);
                Ok(())
            }
            Action::WriteAll => write_modified(core, 0..core.documents.len()),
            Action::Exit { force } => exit(core, force),
            Action::ExitAll => {
                write_modified(core, 0..core.documents.len())?;
                core.editor.quit_requested = true;
                Ok(())
            }
            Action::Unselect => {
                if let Some(open) = core.documents.active_mut() {
                    open.document.subs.selection = None;
                }
                Ok(())
            }
            Action::NoHighlight => {
                core.editor.search.hidden = true;
                Ok(())
            }
            Action::FileInfo => {
                let open = core.documents.active().ok_or(CommandError::NoDocument)?;
                let name = open
                    .document
                    .source_path
                    .as_deref()
                    .map_or_else(|| "[No Name]".to_owned(), |path| path.display().to_string());
                let modified = if open.history.is_modified() {
                    " [Modified]"
                } else {
                    ""
                };
                let subs = &open.document.subs;
                let count = subs.count();
                let position = match subs.current_sub() {
                    Some(current) if count > 0 => {
                        format!(
                            "{} of {count} lines --{}%--",
                            current + 1,
                            (current + 1) * 100 / count
                        )
                    }
                    _ => "0 lines".to_owned(),
                };
                core.editor
                    .flash(format!("\"{name}\"{modified} {position}"));
                Ok(())
            }
            Action::Conflicts => {
                let open = core.documents.active().ok_or(CommandError::NoDocument)?;
                let overlay = conflicts_overlay(&open.sync, &open.history);
                core.editor.enter_overlay_mode(overlay);
                Ok(())
            }
            Action::OldFiles => old_files(core),
            Action::OpenOld => {
                core.editor.exit_overlay_mode();
                open(core, joined(words), false)
            }
        }
    }
}

/// `:oldfiles`: the recent files, newest first; `<enter>` opens one as
/// `:e` would.
fn old_files(core: &mut Core) -> CommandResult {
    let editor = &mut core.editor;
    if editor.recent_files.is_empty() {
        return Err(failed("No recent files"));
    }
    let rows = editor
        .recent_files
        .iter()
        .rev()
        .map(|path| format!("  {path}"))
        .collect();
    let overlay = Overlay::new("Recent files".to_owned(), rows).on_enter_row("oldfiles_open");
    editor.enter_overlay_mode(overlay);
    Ok(())
}

/// `:cquit [CODE]`: quits with an error exit code.
#[derive(Default)]
struct Cquit;

command!(
    Cquit,
    AsTopLevel,
    "cquit",
    "quit the app with an error exit code (1 unless given), discarding \
     unsaved changes",
    aliases(&["cq"])
);

impl ParseArgs for Cquit {
    type Args<'a> = i32;

    fn parse(&self, argv: Argv<'_>) -> Result<i32, ArgError> {
        match (argv.get(0), argv.get(1)) {
            (None, _) => Ok(1),
            (Some(code), None) => code.parse().map_err(|_| {
                ArgError::Invalid(format!("argument code: invalid int value: '{code}'"))
            }),
            (Some(_), Some(extra)) => Err(ArgError::Unrecognized(extra.to_owned())),
        }
    }
}

impl TopLevel for Cquit {
    fn run(&self, top: Top<'_>, _: Option<u32>, code: i32) -> CommandResult {
        top.core.editor.exit_code = code;
        top.core.editor.quit_requested = true;
        Ok(())
    }
}

fn active_index(core: &Core) -> Result<usize, CommandError> {
    core.documents
        .active_index()
        .ok_or_else(|| failed("No active document"))
}

fn active_modified(core: &Core) -> bool {
    core.documents
        .active()
        .is_some_and(|open| open.history.is_modified())
}

fn exists(path: &Path) -> CommandError {
    failed(format!(
        "File exists (add ! to override): {}",
        path.display()
    ))
}

/// Closes the active document; quits once none is left.
fn quit_active(core: &mut Core) {
    if let Some(index) = core.documents.active_index() {
        core.documents
            .close(index)
            .expect("the active document is there");
    }
    if core.documents.is_empty() {
        core.editor.quit_requested = true;
    }
}

/// Calls `write` with how documents are written: autobreak, as the
/// `autobreak` setting says, with the editor's measurer when a frontend
/// set one. The scripts' postprocess is not run, as Python's `:w`
/// doesn't.
pub fn dump_options<R>(core: &Core, write: impl FnOnce(DumpOptions<'_>) -> R) -> R {
    let enabled = core.editor.settings.autobreak;
    core.editor
        .services
        .measurer
        .with_breaker(enabled, |autobreak| {
            write(DumpOptions {
                autobreak,
                ..DumpOptions::default()
            })
        })
}

/// Reads the subtitle file at `path`, as it was last shown, with its
/// bytes for the disk sync to remember.
fn read_document(core: &Core, path: &Path) -> Result<(Document, Vec<u8>), CommandError> {
    let cannot =
        |error: &dyn std::fmt::Display| failed(format!("Cannot open {}: {error}", path.display()));
    let data = std::fs::read(path).map_err(|error| cannot(&error))?;
    let mut document = load_subtitles(path).map_err(|error| cannot(&error))?;
    if let Some(paths) = &core.paths {
        view_memory::restore(&mut document, paths);
    }
    Ok((document, data))
}

/// Opens `path` in place of the active document (or as the first one).
fn replace_active(core: &mut Core, path: &Path) -> Result<usize, CommandError> {
    let (document, data) = read_document(core, path)?;
    let levels = core.undolevels();
    let index = core.documents.replace_active(document, levels);
    let open = core.documents.get_mut(index).expect("just replaced");
    open.sync
        .remember(&open.document, &mut open.history, Some(&data));
    Ok(index)
}

fn open(core: &mut Core, path: Option<PathBuf>, force: bool) -> CommandResult {
    if !force && active_modified(core) {
        return Err(failed(UNSAVED_CHANGES));
    }
    if let Some(path) = path {
        replace_active(core, &path)?;
        return Ok(());
    }
    let open = core.documents.active().map(|open| &open.document);
    let Some((path, current)) = open.and_then(|document| {
        let path = document.source_path.clone()?;
        Some((path, document.subs.current_sub()))
    }) else {
        return Err(failed("No file name"));
    };
    let index = replace_active(core, &path)?;
    let open = core.documents.get_mut(index).expect("just replaced");
    open.document.subs.set_current(current);
    core.editor.flash(format!("Reloaded {}", path.display()));
    Ok(())
}

/// `:w [PATH]`: saves the active document; to another file, as in vim,
/// only a copy, which leaves the document's own file be (a document with
/// no file yet takes the name).
fn write(core: &mut Core, path: Option<PathBuf>, force: bool) -> CommandResult {
    let index = active_index(core)?;
    let own = core
        .documents
        .get(index)
        .and_then(|open| open.document.source_path.as_deref());
    let path = match path {
        Some(path) if own.is_some_and(|own| own != path) => path,
        path => return write_document(core, index, path, force),
    };
    if !force && path.exists() {
        return Err(exists(&path));
    }
    save(
        core,
        &core.documents.get(index).expect("active").document,
        &path,
    )?;
    core.editor
        .flash(format!("Wrote a copy to {}", path.display()));
    Ok(())
}

fn path_or_own(core: &Core, index: usize, path: Option<PathBuf>) -> Option<PathBuf> {
    path.or_else(|| core.documents.get(index)?.document.source_path.clone())
}

fn save(core: &Core, document: &Document, path: &Path) -> Result<String, CommandError> {
    dump_options(core, |options| {
        save_subtitles(document, path, &mut IncludeCache::new(), options)
    })
    .map_err(|error| failed(format!("Cannot save {}: {error}", path.display())))
}

/// Saves the document at `index` to `path` (its own file if `None`) and
/// carries on in that file.
fn write_document(
    core: &mut Core,
    index: usize,
    path: Option<PathBuf>,
    force: bool,
) -> CommandResult {
    let path = path_or_own(core, index, path).ok_or_else(|| failed("No file name"))?;
    let open = core.documents.get_mut(index).expect("in range");
    let own_file = open.document.source_path.as_deref() == Some(path.as_path());
    if !force && own_file && open.sync.changed_on_disk(&path) {
        return Err(failed(CHANGED_ON_DISK_MESSAGE));
    }
    let open = core.documents.get(index).expect("in range");
    let converting = converts(&open.document, &path);
    let text = save(core, &open.document, &path)?;
    if converting {
        let current = open.document.subs.current_sub();
        let active = core.documents.active_index();
        core.documents.set_active(Some(index)).expect("in range");
        let replaced = replace_active(core, &path);
        if active != Some(index) {
            core.documents.set_active(active).expect("in range");
        }
        replaced?;
        let open = core.documents.get_mut(index).expect("in range");
        open.document.subs.set_current(current);
        core.editor.flash(format!(
            "Converted to {}: languages ja, plus the text's",
            path.display()
        ));
        return Ok(());
    }
    if !own_file {
        core.documents
            .set_path(index, Some(path))
            .expect("in range");
    }
    let OpenDocument {
        document,
        history,
        sync,
        ..
    } = core.documents.get_mut(index).expect("in range");
    remember_saved(sync, document, history, text.as_bytes());
    Ok(())
}

fn remember_saved(
    sync: &mut DiskSync,
    document: &Document,
    history: &mut UndoHistory,
    data: &[u8],
) {
    sync.remember(document, history, Some(data));
    history.mark_saved();
}

/// Saves the documents in `indices` with unsaved changes; stops at the
/// first that cannot be saved.
fn write_modified(core: &mut Core, indices: impl Iterator<Item = usize>) -> CommandResult {
    for index in indices {
        if core
            .documents
            .get(index)
            .is_some_and(|open| open.history.is_modified())
        {
            write_document(core, index, None, false)?;
        }
    }
    Ok(())
}

/// `:xit`: saves the active document if it has changes, then closes it.
fn exit(core: &mut Core, force: bool) -> CommandResult {
    if let Some(index) = core.documents.active_index()
        && core
            .documents
            .get(index)
            .is_some_and(|open| open.history.is_modified())
    {
        write_document(core, index, None, force)?;
    }
    quit_active(core);
    Ok(())
}

fn recover(core: &mut Core) -> CommandResult {
    let none = || failed("No recovery file");
    let (Some(recovery), Some(open)) = (core.recovery.as_mut(), core.documents.active_mut()) else {
        return Err(none());
    };
    if !recovery.recover(&mut open.document, &mut open.history) {
        return Err(none());
    }
    let path = open
        .document
        .source_path
        .as_deref()
        .map_or_else(String::new, |path| path.display().to_string());
    core.editor
        .flash(format!("Recovered unsaved changes to {path}"));
    Ok(())
}

#[expect(clippy::too_many_lines, reason = "one table of the file commands")]
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    let file = |action| Handler::top_level(File(action));
    let commands = [
        (
            Spec::new("e")
                .alias("edit")
                .usage("e [PATH]")
                .completes(ArgCompletion::FromCwd)
                .describe(
                    "open a subtitle file in place of the active document, or without \
                 one reload it from disk; refuses if it has unsaved changes",
                ),
            file(Action::Open { force: false }),
        ),
        (
            Spec::new("e!")
                .alias("edit!")
                .usage("e! [PATH]")
                .completes(ArgCompletion::FromCwd)
                .describe(
                    "open a subtitle file in place of the active document, or without \
                 one reload it from disk; discards unsaved changes",
                ),
            file(Action::Open { force: true }),
        ),
        (
            Spec::new("q")
                .alias("quit")
                .describe("close the active document, refusing if it has unsaved changes"),
            file(Action::Quit { force: false }),
        ),
        (
            Spec::new("q!")
                .alias("quit!")
                .describe("close the active document, discarding unsaved changes"),
            file(Action::Quit { force: true }),
        ),
        (
            Spec::new("qa").describe("quit the app, refusing if any document has unsaved changes"),
            file(Action::QuitAll { force: false }),
        ),
        (
            Spec::new("qa!").describe("quit the app, discarding unsaved changes"),
            file(Action::QuitAll { force: true }),
        ),
        (
            Spec::new("w")
                .alias("write")
                .usage("w [PATH]")
                .completes(ArgCompletion::FromCwd)
                .describe("save the active document; to another file, only a copy (see :saveas)"),
            file(Action::Write { force: false }),
        ),
        (
            Spec::new("w!")
                .alias("write!")
                .usage("w! [PATH]")
                .completes(ArgCompletion::FromCwd)
                .describe(
                    "save the active document, even over changes to its file not folded in yet",
                ),
            file(Action::Write { force: true }),
        ),
        (
            Spec::new("saveas")
                .alias("sav")
                .usage("saveas PATH")
                .completes(ArgCompletion::FromCwd)
                .describe(
                    "save the active document to another file and carry on in that one, \
                 refusing to replace an existing file",
                ),
            file(Action::SaveAs { force: false }),
        ),
        (
            Spec::new("saveas!")
                .alias("sav!")
                .usage("saveas! PATH")
                .completes(ArgCompletion::FromCwd)
                .describe(
                    "save the active document to another file and carry on in that one, \
                 replacing the file if it exists",
                ),
            file(Action::SaveAs { force: true }),
        ),
        (
            Spec::new("recover").alias("rec").describe(
                "load the recovery copy of the active document, newer than its file, \
                 as unsaved changes",
            ),
            file(Action::Recover),
        ),
        (
            Spec::new("wq").describe("save the active document, then close it"),
            file(Action::WriteQuit { force: false }),
        ),
        (
            Spec::new("wq!").describe(
                "save the active document, even over changes to its file not folded in \
                 yet, then close it",
            ),
            file(Action::WriteQuit { force: true }),
        ),
        (
            Spec::new("wall")
                .alias("wa")
                .describe("save every document with unsaved changes"),
            file(Action::WriteAll),
        ),
        (
            Spec::new("xit")
                .alias("x")
                .describe("save the active document if it has unsaved changes, then close it"),
            file(Action::Exit { force: false }),
        ),
        (
            Spec::new("xit!")
                .alias("x!")
                .describe("as :xit, saving even over changes to its file not folded in yet"),
            file(Action::Exit { force: true }),
        ),
        (
            Spec::new("xall")
                .alias("xa")
                .alias("wqall")
                .alias("wqa")
                .describe("save every document with unsaved changes, then quit the app"),
            file(Action::ExitAll),
        ),
        (
            Spec::new("unselect").describe("clear the subtitle selection"),
            file(Action::Unselect),
        ),
        (
            Spec::new("nohighlight").describe("hide the search highlight until the next search"),
            file(Action::NoHighlight),
        ),
        (
            Spec::new("fileinfo")
                .alias("file")
                .describe("show the file's name, whether it is modified and the line you are on"),
            file(Action::FileInfo),
        ),
        (
            Spec::new("conflicts").describe(
                "list what the last merge of the file's changes on disk kept your side \
                 of; enter goes to its line, t takes the disk's",
            ),
            file(Action::Conflicts),
        ),
        (
            Spec::new("oldfiles")
                .alias("ol")
                .alias("recent")
                .describe("list the files opened lately, newest first; enter opens one"),
            file(Action::OldFiles),
        ),
        (
            Spec::new("oldfiles_open")
                .hidden()
                .describe("close the recent files and open the one picked, as :e"),
            file(Action::OpenOld),
        ),
    ];
    for (spec, handler) in commands {
        registry.register(spec, handler)?;
    }
    registry.add::<Cquit>().map(drop)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::autobreak::{SOFT_BREAK, TextMeasurer};
    use crate::changes::Topic;
    use crate::cmd::testing::{ex, setup};
    use crate::document::AssStyle;
    use crate::input::dispatch_key;
    use crate::test_support::TempDir;

    fn flash(core: &Core) -> &str {
        core.editor.flash.as_deref().unwrap_or("")
    }

    #[test]
    fn fileinfo_flashes_the_name_and_the_position() {
        let (mut core, registry) = setup(4);
        ex(&mut core, &registry, "fileinfo");
        assert_eq!(flash(&core), "\"[No Name]\" 1 of 4 lines --25%--");
    }

    fn modified(core: &Core, index: usize) -> bool {
        core.documents.get(index).unwrap().history.is_modified()
    }

    fn count_in(path: &Path) -> usize {
        load_subtitles(path).unwrap().subs.count()
    }

    /// A three-line document saved to `doc.ass`.
    fn saved(dir: &TempDir) -> (Core, Registry, PathBuf) {
        let (mut core, registry) = setup(3);
        let path = dir.path().join("doc.ass");
        ex(&mut core, &registry, &format!("w {}", path.display()));
        assert_eq!(flash(&core), "");
        (core, registry, path)
    }

    /// Two saved documents, the second active.
    fn two_saved(dir: &TempDir) -> (Core, Registry, PathBuf, PathBuf) {
        let (mut core, registry, first) = saved(dir);
        ex(&mut core, &registry, &format!("tabnew {}", first.display()));
        let second = dir.path().join("second.ass");
        ex(&mut core, &registry, &format!("sav {}", second.display()));
        (core, registry, first, second)
    }

    /// 10 per character, whatever the style.
    struct Tenfold;

    impl TextMeasurer for Tenfold {
        fn width(&mut self, _: &Document, _: &[AssStyle], _: &str, text: &str) -> i64 {
            10 * i64::try_from(text.chars().count()).unwrap()
        }
    }

    const LONG: &str = "Przypłynęłam taki kawał, a tu wcale nie jest ciekawie. Wracam do domu.";

    #[test]
    fn write_breaks_long_lines_as_the_autobreak_setting_says() {
        let dir = TempDir::new();
        let path = dir.path().join("doc.ass");
        fs::write(
            &path,
            format!(
                "[Script Info]\nPlayResX: 640\nPlayResY: 480\n\n[V4+ Styles]\n\
                 Format: Name, Fontname, Fontsize, Alignment, MarginL, MarginR, MarginV\n\
                 Style: Default,Sans,32,2,20,20,20\n\n[Events]\n\
                 Format: Layer, Start, End, Style, Text\n\
                 Dialogue: 0,0:00:00.00,0:00:01.00,Default,{LONG}\n"
            ),
        )
        .unwrap();
        let (mut core, registry) = setup(0);
        ex(&mut core, &registry, &format!("e! {}", path.display()));
        ex(&mut core, &registry, "w");
        assert!(!fs::read_to_string(&path).unwrap().contains(SOFT_BREAK));
        core.editor.services.measurer.set(Some(Box::new(Tenfold)));
        ex(&mut core, &registry, "w");
        assert!(fs::read_to_string(&path).unwrap().contains(SOFT_BREAK));
        assert_eq!(load_subtitles(&path).unwrap().subs.line(0).text, LONG);
        ex(&mut core, &registry, "set autobreak=off");
        ex(&mut core, &registry, "w");
        assert!(!fs::read_to_string(&path).unwrap().contains(SOFT_BREAK));
    }

    #[test]
    fn write_saves_to_the_remembered_path_and_clears_modified() {
        let dir = TempDir::new();
        let (mut core, registry, path) = saved(&dir);
        ex(&mut core, &registry, "1,1d");
        assert!(modified(&core, 0));
        ex(&mut core, &registry, "w");
        assert!(!modified(&core, 0));
        assert_eq!(count_in(&path), 2);
    }

    #[test]
    fn saving_announces_the_document_for_the_tab_label() {
        let dir = TempDir::new();
        let (mut core, registry, _) = saved(&dir);
        ex(&mut core, &registry, "1,1d");
        core.editor.changes.take();
        ex(&mut core, &registry, "w");
        assert!(core.editor.changes.take().contains(Topic::DOCUMENT));
    }

    #[test]
    fn saving_under_a_new_name_announces_the_document() {
        let dir = TempDir::new();
        let (mut core, registry, _) = saved(&dir);
        core.editor.changes.take();
        let second = dir.path().join("renamed.ass");
        ex(&mut core, &registry, &format!("sav {}", second.display()));
        assert!(core.editor.changes.take().contains(Topic::DOCUMENT));
    }

    #[test]
    fn write_with_an_explicit_path_remembers_it() {
        let dir = TempDir::new();
        let (core, _, path) = saved(&dir);
        let open = core.documents.active().unwrap();
        assert_eq!(open.document.source_path.as_deref(), Some(path.as_path()));
        assert!(!open.history.is_modified());
    }

    #[test]
    fn without_a_file_name_write_wq_and_x_refuse() {
        for command in ["w", "wq", "x"] {
            let (mut core, registry) = setup(2);
            ex(&mut core, &registry, "1,1d");
            ex(&mut core, &registry, command);
            assert_eq!(flash(&core), "No file name", "{command}");
            assert!(!core.editor.quit_requested, "{command}");
        }
    }

    #[test]
    fn write_quit_saves_then_quits() {
        let dir = TempDir::new();
        let (mut core, registry, path) = saved(&dir);
        ex(&mut core, &registry, "1,1d");
        ex(&mut core, &registry, "wq");
        assert_eq!(count_in(&path), 2);
        assert!(core.editor.quit_requested);
    }

    #[test]
    fn quit_refuses_unsaved_changes_unless_forced() {
        for (command, modify, quits) in [
            ("q", true, false),
            ("q", false, true),
            ("q!", true, true),
            ("qa", true, false),
            ("qa", false, true),
            ("qa!", true, true),
        ] {
            let (mut core, registry) = setup(2);
            ex(&mut core, &registry, "tabnew");
            core.documents.set_active(Some(0)).unwrap();
            if modify {
                ex(&mut core, &registry, "1,1d");
            }
            ex(&mut core, &registry, command);
            let quit = command.starts_with("qa") && core.editor.quit_requested
                || command.starts_with('q')
                    && !command.starts_with("qa")
                    && core.documents.len() == 1;
            assert_eq!(quit, quits, "{command} {modify}");
            if !quits {
                assert_eq!(flash(&core), UNSAVED_CHANGES);
            }
        }
    }

    #[test]
    fn quitting_the_last_document_quits() {
        let (mut core, registry) = setup(2);
        ex(&mut core, &registry, "q");
        assert!(core.documents.is_empty());
        assert!(core.editor.quit_requested);
    }

    #[test]
    fn cquit_sets_the_exit_code() {
        for (command, code) in [("cquit", 1), ("cq 3", 3)] {
            let (mut core, registry) = setup(1);
            ex(&mut core, &registry, "1,1d");
            ex(&mut core, &registry, command);
            assert!(core.editor.quit_requested);
            assert_eq!(core.editor.exit_code, code);
        }
    }

    #[test]
    fn edit_reloads_from_disk_on_the_same_line() {
        let dir = TempDir::new();
        let (mut core, registry, path) = saved(&dir);
        core.documents
            .active_mut()
            .unwrap()
            .document
            .subs
            .set_current(Some(2));
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace(",2\n", ",changed on disk\n")).unwrap();
        ex(&mut core, &registry, "e");
        let subs = &core.documents.active().unwrap().document.subs;
        assert_eq!(subs.get(2).unwrap().text, "changed on disk");
        assert_eq!(subs.current_sub(), Some(2));
        assert_eq!(flash(&core), format!("Reloaded {}", path.display()));
    }

    #[test]
    fn oldfiles_lists_the_recent_files_and_opens_the_one_picked() {
        let dir = TempDir::new();
        let (mut core, registry, path) = saved(&dir);
        ex(&mut core, &registry, "oldfiles");
        assert_eq!(flash(&core), "No recent files");
        let copy = dir.path().join("other file.ass");
        fs::copy(&path, &copy).unwrap();
        core.editor.recent_files = vec![copy.display().to_string(), path.display().to_string()];
        ex(&mut core, &registry, "oldfiles");
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        assert_eq!(overlay.rows[0], format!("  {}", path.display()));
        dispatch_key(&mut core, &registry, "j").unwrap();
        dispatch_key(&mut core, &registry, "<enter>").unwrap();
        assert!(core.editor.modal.overlay.is_none(), "{}", flash(&core));
        let open = core.documents.active().unwrap();
        assert_eq!(open.document.source_path.as_deref(), Some(copy.as_path()));
    }

    #[test]
    fn edit_refuses_to_drop_unsaved_changes() {
        let dir = TempDir::new();
        for other in [false, true] {
            let (mut core, registry, path) = saved(&dir);
            let copy = dir.path().join("other.ass");
            fs::copy(&path, &copy).unwrap();
            ex(&mut core, &registry, "1,1d");
            let command = if other {
                format!("e {}", copy.display())
            } else {
                "e".to_owned()
            };
            ex(&mut core, &registry, &command);
            assert_eq!(flash(&core), UNSAVED_CHANGES);
            assert_eq!(core.documents.active().unwrap().document.subs.count(), 2);
        }
    }

    #[test]
    fn edit_bang_opens_or_reloads_discarding_changes() {
        let dir = TempDir::new();
        let (mut core, registry, path) = saved(&dir);
        let other = dir.path().join("other.ass");
        fs::copy(&path, &other).unwrap();
        ex(&mut core, &registry, "1,1d");
        ex(&mut core, &registry, &format!("e! {}", other.display()));
        let open = core.documents.active().unwrap();
        assert_eq!(open.document.source_path.as_deref(), Some(other.as_path()));
        assert_eq!(open.document.subs.count(), 3);
        ex(&mut core, &registry, "1,1d");
        ex(&mut core, &registry, "e!");
        assert_eq!(core.documents.active().unwrap().document.subs.count(), 3);
        assert!(!modified(&core, 0));
        assert_eq!(core.documents.len(), 1);
    }

    #[test]
    fn write_all_saves_every_modified_document() {
        for command in ["wa", "wall"] {
            let dir = TempDir::new();
            let (mut core, registry, first, second) = two_saved(&dir);
            ex(&mut core, &registry, "1,1d");
            core.documents.set_active(Some(0)).unwrap();
            ex(&mut core, &registry, "1,1d");
            ex(&mut core, &registry, command);
            assert!(!modified(&core, 0) && !modified(&core, 1));
            assert_eq!((count_in(&first), count_in(&second)), (2, 2));
            assert!(!core.editor.quit_requested);
        }
    }

    #[test]
    fn exit_saves_only_if_modified_then_closes() {
        let dir = TempDir::new();
        for (command, modify) in [("x", true), ("xit", false)] {
            let (mut core, registry, path) = saved(&dir);
            if modify {
                ex(&mut core, &registry, "1,1d");
            }
            fs::write(&path, fs::read(&path).unwrap()).unwrap();
            let before = fs::metadata(&path).unwrap().modified().unwrap();
            ex(&mut core, &registry, command);
            assert!(core.editor.quit_requested);
            assert_eq!(count_in(&path), if modify { 2 } else { 3 });
            let after = fs::metadata(&path).unwrap().modified().unwrap();
            assert_eq!(after != before || modify, modify);
        }
    }

    #[test]
    fn the_long_and_bang_names_write_and_close() {
        let dir = TempDir::new();
        for command in ["write", "wq!", "x!", "xit!"] {
            let (mut core, registry, path) = saved(&dir);
            ex(&mut core, &registry, "1,1d");
            ex(&mut core, &registry, command);
            assert_eq!(count_in(&path), 2, "{command}");
            assert_eq!(core.editor.quit_requested, command != "write", "{command}");
        }
        let (mut core, registry, _) = saved(&dir);
        ex(&mut core, &registry, "quit");
        assert!(core.editor.quit_requested);
    }

    #[test]
    fn quit_is_never_suggested_as_cquit() {
        let (mut core, registry, _) = saved(&TempDir::new());
        ex(&mut core, &registry, "qiut");
        assert!(!flash(&core).contains("cquit"), "{}", flash(&core));
    }

    #[test]
    fn exit_all_saves_every_modified_document_then_quits() {
        for command in ["xa", "xall", "wqa"] {
            let dir = TempDir::new();
            let (mut core, registry, first, second) = two_saved(&dir);
            ex(&mut core, &registry, "1,1d");
            ex(&mut core, &registry, command);
            assert!(core.editor.quit_requested);
            assert!(!modified(&core, 0) && !modified(&core, 1));
            assert_eq!((count_in(&first), count_in(&second)), (3, 2));
        }
    }

    #[test]
    fn write_to_another_path_writes_a_copy() {
        let dir = TempDir::new();
        let (mut core, registry, path) = saved(&dir);
        ex(&mut core, &registry, "1,1d");
        let copy = dir.path().join("copy.ass");
        ex(&mut core, &registry, &format!("w {}", copy.display()));
        assert_eq!((count_in(&copy), count_in(&path)), (2, 3));
        let open = core.documents.active().unwrap();
        assert_eq!(open.document.source_path.as_deref(), Some(path.as_path()));
        assert!(open.history.is_modified());
        assert_eq!(flash(&core), format!("Wrote a copy to {}", copy.display()));
    }

    #[test]
    fn writing_over_an_existing_file_needs_a_bang() {
        let dir = TempDir::new();
        for (command, written) in [("w", false), ("w!", true), ("sav", false), ("sav!", true)] {
            let (mut core, registry, _) = saved(&dir);
            let other = dir.path().join("other.ass");
            fs::write(&other, "").unwrap();
            core.editor.clear_flash();
            ex(
                &mut core,
                &registry,
                &format!("{command} {}", other.display()),
            );
            assert_eq!(fs::read(&other).unwrap().is_empty(), !written, "{command}");
            if !written {
                assert_eq!(
                    flash(&core),
                    format!("File exists (add ! to override): {}", other.display())
                );
            }
        }
    }

    #[test]
    fn saveas_carries_on_in_the_new_file() {
        let dir = TempDir::new();
        let (mut core, registry, path) = saved(&dir);
        ex(&mut core, &registry, "1,1d");
        let renamed = dir.path().join("renamed.ass");
        ex(
            &mut core,
            &registry,
            &format!("saveas {}", renamed.display()),
        );
        assert_eq!((count_in(&renamed), count_in(&path)), (2, 3));
        let open = core.documents.active().unwrap();
        assert_eq!(
            open.document.source_path.as_deref(),
            Some(renamed.as_path())
        );
        assert!(!open.history.is_modified());
    }

    #[test]
    fn writing_over_changes_on_disk_needs_a_bang() {
        let dir = TempDir::new();
        let (mut core, registry, path) = saved(&dir);
        fs::write(&path, fs::read_to_string(&path).unwrap() + "\n").unwrap();
        ex(&mut core, &registry, "1,1d");
        ex(&mut core, &registry, "w");
        assert_eq!(flash(&core), CHANGED_ON_DISK_MESSAGE);
        ex(&mut core, &registry, "w!");
        assert_eq!(count_in(&path), 2);
    }

    #[test]
    fn unselect_and_nohighlight_clear() {
        let (mut core, registry) = setup(3);
        core.documents.active_mut().unwrap().document.subs.selection =
            Some(crate::document::Selection::range(0, 1));
        core.editor.search.query.push('x');
        ex(&mut core, &registry, "unselect");
        ex(&mut core, &registry, "nohighlight");
        assert!(
            core.documents
                .active()
                .unwrap()
                .document
                .subs
                .selection
                .is_none()
        );
        assert_eq!(core.editor.search.query, "x");
        assert_eq!(core.editor.search.highlighted(), "");
    }
}
