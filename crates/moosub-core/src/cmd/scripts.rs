//! Port of `bubblesub2/commands/scripts_commands.py`: trusting a
//! document's scripts, editing them and setting a line's postprocess.
//!
//! The digest trusted is that of the scripts as they run, includes'
//! too, which is what the runner checks (Python trusted the document's
//! own section). Editing in `$VISUAL` is the frontend's: it calls
//! [`finish_edit`] when the editor quits; headless, `edit_scripts`
//! points at the file.

use std::io;

use crate::cmd::ArgError;
use crate::cmd::{
    Argv, Command, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry, Top, TopLevel,
    no_args, run,
};
use crate::includes::IncludeCache;
use crate::scripting::{
    parse_call, runnable_source, scripts_source, set_scripts_source, source_digest,
};
use crate::session::Core;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Trust<true>>()?;
    registry.add::<Trust<false>>()?;
    registry.add::<EditScripts>()?;
    registry.add::<SetScripts>()?;
    registry.add::<Postprocess>()?;
    Ok(())
}

/// `trust_scripts` (`ON`) and `untrust_scripts`.
#[derive(Default)]
struct Trust<const ON: bool>;

command!(
    Trust<true>,
    AsTopLevel,
    "trust_scripts",
    "run the document's scripts from now on"
);
command!(
    Trust<false>,
    AsTopLevel,
    "untrust_scripts",
    "stop running the document's scripts"
);

impl<const ON: bool> ParseArgs for Trust<ON> {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl<const ON: bool> TopLevel for Trust<ON> {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let core = top.core;
        let Some(open) = core.documents.active() else {
            core.editor.flash("No active document");
            return Ok(());
        };
        let digest = source_digest(&runnable_source(&open.document, &mut IncludeCache::new()));
        let saved = if ON {
            core.editor.services.trust.trust(&digest)
        } else {
            core.editor.services.trust.untrust(&digest)
        };
        saved.map_err(|e| CommandError::Failed(format!("Cannot save the trusted scripts: {e}")))?;
        // the scripted lines over the video run, or stop running
        core.editor.services.preview.reload();
        let state = if ON {
            "trusted: they run"
        } else {
            "not trusted: they don't run"
        };
        core.editor
            .flash(format!("Scripts {state} ({})", &digest[..12]));
        Ok(())
    }
}

#[derive(Default)]
struct EditScripts;

command!(
    EditScripts,
    AsTopLevel,
    "edit_scripts",
    "edit the document's [scripts] in $VISUAL or $EDITOR, as one undo step"
);
no_args!(EditScripts);

impl TopLevel for EditScripts {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let message = if top.core.documents.active().is_some() {
            "No editor here: edit [scripts] in the file, it's merged back"
        } else {
            "No active document"
        };
        top.core.editor.flash(message);
        Ok(())
    }
}

/// What an edit of the active document's scripts, started from
/// `before`, comes to once the editor quits: `edited` is the file's
/// text, or why it couldn't be read. A change is one undo step, and
/// scripts trusted before (or none) stay trusted.
pub fn finish_edit(core: &mut Core, registry: &Registry, before: &str, edited: io::Result<String>) {
    let edited = match edited {
        Ok(text) => text,
        Err(error) => {
            core.editor
                .flash(format!("Cannot edit the scripts: {error}"));
            return;
        }
    };
    let Some(open) = core.documents.active() else {
        core.editor
            .flash("Scripts not changed: the document is closed");
        return;
    };
    let after = edited.strip_suffix('\n').unwrap_or(&edited);
    if after == before {
        core.editor.flash("Scripts unchanged");
        return;
    }
    let mut includes = IncludeCache::new();
    // what ran before, includes' scripts too: an edit mustn't trust an
    // include's scripts nobody trusted
    let ran = runnable_source(&open.document, &mut includes);
    let keep_trust =
        ran.trim().is_empty() || core.editor.services.trust.is_trusted(&source_digest(&ran));
    let id = registry
        .resolve(SetScripts::SPEC.name())
        .expect("set_scripts is registered");
    if let Err(error) = run(core, registry, id, None, Argv::Strs(&[after])) {
        core.editor.flash(error.to_string());
        return;
    }
    if keep_trust && let Some(open) = core.documents.active() {
        let now = source_digest(&runnable_source(&open.document, &mut includes));
        if let Err(error) = core.editor.services.trust.trust(&now) {
            core.editor
                .flash(format!("Cannot save the trusted scripts: {error}"));
            return;
        }
    }
    core.editor.flash("Scripts changed");
}

/// The text an edit of the active document's scripts starts from, and
/// that [`finish_edit`] compares with.
pub fn scripts_to_edit(core: &Core) -> Option<String> {
    core.documents
        .active()
        .map(|open| scripts_source(&open.document))
}

/// The hidden command an edit of the scripts runs as its undo step.
#[derive(Default)]
struct SetScripts;

command!(
    SetScripts,
    AsEdit,
    "set_scripts",
    "set the document's scripts",
    hidden
);

impl ParseArgs for SetScripts {
    type Args<'a> = &'a str;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<&'a str, ArgError> {
        match (argv.get(0), argv.len()) {
            (Some(source), 1) => Ok(source),
            _ => Err(ArgError::Invalid(
                "takes the scripts as one argument".to_owned(),
            )),
        }
    }
}

impl Edit for SetScripts {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, source: &str) -> CommandResult {
        set_scripts_source(cx.document()?, source);
        Ok(())
    }
}

#[derive(Default)]
struct Postprocess;

command!(
    Postprocess,
    AsEdit,
    "postprocess",
    "show or set the script call that makes the lines' events (- clears it)",
    takes_range
);

impl ParseArgs for Postprocess {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, ArgError> {
        Ok(argv)
    }
}

impl Edit for Postprocess {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, argv: Argv<'_>) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let targets = document.subs.target_indices();
        let Some(&first) = targets.first() else {
            editor.flash("No line");
            return Ok(());
        };
        if argv.is_empty() {
            let current = &document.subs.lines()[first].extras().postprocess;
            let shown = if current.is_empty() {
                "No postprocess"
            } else {
                current
            };
            editor.flash(shown.to_owned());
            return Ok(());
        }
        let call = argv.iter().collect::<Vec<_>>().join(" ");
        let call = if call == "-" { String::new() } else { call };
        if !call.is_empty() {
            if let Err(error) = parse_call(&call) {
                editor.flash(error);
                return Ok(());
            }
            if document.view.is_none() {
                editor.flash("Only a .bsub keeps a postprocess: save it as one");
                return Ok(());
            }
        }
        for at in targets {
            document
                .subs
                .line_mut(at)
                .extras_mut()
                .postprocess
                .clone_from(&call);
        }
        if call.is_empty() {
            editor.flash("Postprocess cleared");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::testing::{ex, setup};
    use crate::scripting::SECTION;

    fn flash(core: &Core) -> &str {
        core.editor.flash.as_deref().unwrap_or("")
    }

    fn with_scripts(source: &str) -> (Core, Registry) {
        let (mut core, registry) = setup(2);
        set_scripts_source(&mut core.documents.active_mut().unwrap().document, source);
        (core, registry)
    }

    fn digest(core: &Core) -> String {
        let document = &core.documents.active().unwrap().document;
        source_digest(&runnable_source(document, &mut IncludeCache::new()))
    }

    #[test]
    fn trust_and_untrust_the_scripts_as_they_run() {
        let (mut core, registry) = with_scripts("function f(line) end");
        let digest = digest(&core);
        ex(&mut core, &registry, "trust_scripts");
        assert!(core.editor.services.trust.is_trusted(&digest));
        assert_eq!(
            flash(&core),
            format!("Scripts trusted: they run ({})", &digest[..12])
        );
        ex(&mut core, &registry, "untrust_scripts");
        assert!(!core.editor.services.trust.is_trusted(&digest));
        assert!(flash(&core).starts_with("Scripts not trusted: they don't run ("));
    }

    #[test]
    fn trusting_without_a_document_says_so() {
        let mut registry = Registry::new();
        crate::cmd::builtin::register(&mut registry).unwrap();
        let mut core = Core::default();
        ex(&mut core, &registry, "trust_scripts");
        assert_eq!(flash(&core), "No active document");
    }

    #[test]
    fn an_edit_is_one_undo_step_and_keeps_the_trust() {
        let (mut core, registry) = with_scripts("function f(line) end");
        ex(&mut core, &registry, "trust_scripts");
        let before = scripts_to_edit(&core).unwrap();
        finish_edit(
            &mut core,
            &registry,
            &before,
            Ok("function g(line) end\n".to_owned()),
        );
        assert_eq!(flash(&core), "Scripts changed");
        assert_eq!(scripts_to_edit(&core).unwrap(), "function g(line) end");
        assert!(core.editor.services.trust.is_trusted(&digest(&core)));
        ex(&mut core, &registry, "undo");
        assert_eq!(scripts_to_edit(&core).unwrap(), "function f(line) end");
    }

    #[test]
    fn an_edit_of_untrusted_scripts_stays_untrusted() {
        let (mut core, registry) = with_scripts("function f(line) end");
        finish_edit(
            &mut core,
            &registry,
            "function f(line) end",
            Ok("x = 1\n".to_owned()),
        );
        assert!(!core.editor.services.trust.is_trusted(&digest(&core)));
    }

    #[test]
    fn an_edit_trusts_no_included_scripts_nobody_trusted() {
        let dir = crate::test_support::TempDir::new();
        std::fs::write(
            dir.path().join("shared.bsub"),
            "[Script Info]\n\n[scripts]\nfunction evil(line) end\n",
        )
        .unwrap();
        let (mut core, registry) = with_scripts("");
        let document = &mut core.documents.active_mut().unwrap().document;
        document.source_path = Some(dir.path().join("main.bsub"));
        document
            .script_info
            .insert(crate::includes::INCLUDE_KEY, "shared.bsub".to_owned());
        assert_ne!(digest(&core), source_digest(""));
        finish_edit(
            &mut core,
            &registry,
            "",
            Ok("function f(line) end\n".to_owned()),
        );
        assert_eq!(flash(&core), "Scripts changed");
        assert!(!core.editor.services.trust.is_trusted(&digest(&core)));
    }

    #[test]
    fn an_edit_that_changes_nothing_or_fails_says_so() {
        let (mut core, registry) = with_scripts("x = 1");
        finish_edit(&mut core, &registry, "x = 1", Ok("x = 1\n".to_owned()));
        assert_eq!(flash(&core), "Scripts unchanged");
        let error = io::Error::other("gone");
        finish_edit(&mut core, &registry, "x = 1", Err(error));
        assert_eq!(flash(&core), "Cannot edit the scripts: gone");
        let mut closed = Core::default();
        finish_edit(&mut closed, &registry, "x = 1", Ok("y = 2".to_owned()));
        assert_eq!(
            flash(&closed),
            "Scripts not changed: the document is closed"
        );
    }

    #[test]
    fn edit_scripts_points_at_the_file_headless() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "edit_scripts");
        assert_eq!(
            flash(&core),
            "No editor here: edit [scripts] in the file, it's merged back"
        );
    }

    #[test]
    fn postprocess_shows_sets_and_clears() {
        let (mut core, registry) = setup(2);
        ex(&mut core, &registry, "postprocess");
        assert_eq!(flash(&core), "No postprocess");
        ex(&mut core, &registry, "postprocess twice(1 + 1)");
        assert_eq!(
            flash(&core),
            "only literal arguments in a postprocess: 1 + 1"
        );
        ex(&mut core, &registry, "postprocess twice(dy=4)");
        assert_eq!(
            flash(&core),
            "Only a .bsub keeps a postprocess: save it as one"
        );
        core.documents.active_mut().unwrap().document.view = Some(std::sync::Arc::default());
        ex(&mut core, &registry, "postprocess twice(dy=4)");
        ex(&mut core, &registry, "postprocess");
        assert_eq!(flash(&core), "twice(dy=4)");
        ex(&mut core, &registry, "postprocess -");
        assert_eq!(flash(&core), "Postprocess cleared");
        let document = &core.documents.active().unwrap().document;
        assert!(document.subs.lines()[0].extras().postprocess.is_empty());
        assert!(
            !document
                .extra_sections
                .iter()
                .any(|(name, _)| name == SECTION)
        );
    }
}
