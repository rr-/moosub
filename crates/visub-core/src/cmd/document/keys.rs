//! Key bindings at run time and their list: ports of
//! `bubblesub2/commands/keybinding_commands.py` and
//! `bindings_commands.py`.
//!
//! Differences from Python: the list is plain [`Overlay`] rows, and
//! overlay keys are not ported yet, so `/` does not filter it and
//! `<enter>` does not open a command's help from it. Refusals are errors
//! for the caller to flash.

use std::rc::Rc;

use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec, no_args,
};
use crate::editor::{Editor, Overlay};
use crate::keymap::{Binding, Mode, parse_binding_fields, tokenize_keys};
use crate::state::VimMode;

/// The width of the bindings list's mode column, and of its keys column.
const MODE_COLUMN_WIDTH: usize = 14;
const KEYS_COLUMN_WIDTH: usize = 10;

fn show(editor: &mut Editor, title: String, rows: Vec<String>) {
    editor.overlay = Some(Overlay { title, rows });
    editor.set_mode(VimMode::Overlay);
}

/// The keymap's bindings, by mode then keys.
fn sorted_bindings(editor: &Editor) -> Vec<&Binding> {
    let mut bindings: Vec<&Binding> = editor.keymap.iter().collect();
    bindings.sort_unstable_by(|a, b| (a.mode().name(), a.keys()).cmp(&(b.mode().name(), b.keys())));
    bindings
}

/// The commands a binding runs, with their arguments.
fn steps(binding: &Binding) -> Vec<(&str, &[String])> {
    match binding {
        Binding::Command { target, args, .. } => vec![(target.as_str(), args.as_slice())],
        Binding::Sequence { steps, .. } => steps
            .iter()
            .map(|step| (step.target.as_str(), step.args.as_slice()))
            .collect(),
    }
}

fn push_words<'a>(out: &mut String, words: impl IntoIterator<Item = &'a str>) {
    for word in words {
        out.push(' ');
        out.push_str(word);
    }
}

/// `:bind <mode> <keys> <target> [args...]`.
pub(super) struct Bind;

impl ParseArgs for Bind {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, String> {
        if argv.len() < 2 {
            return Err("expected a mode and keys".to_owned());
        }
        Ok(argv)
    }
}

impl Edit for Bind {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, words: Argv<'_>) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        let words: Vec<&str> = words.iter().collect();
        let [mode, keys, rest @ ..] = words.as_slice() else {
            return Ok(());
        };
        if rest.is_empty() {
            return Err(CommandError::Failed(
                "Usage: bind <mode> <keys> <target> [args...]".to_owned(),
            ));
        }
        let binding = parse_binding_fields(registry, mode, keys, rest)
            .map_err(|error| CommandError::Failed(error.to_string()))?;
        Rc::make_mut(&mut editor.keymap).add(binding);
        if let Some(user) = &editor.user_bindings
            && let Err(error) = user.persist_bind(mode, keys, rest)
        {
            return Err(CommandError::Failed(format!(
                "bound, but not saved to {}: {error}",
                user.path.display()
            )));
        }
        let mut message = format!("bound: {mode} {keys}");
        push_words(&mut message, rest.iter().copied());
        editor.flash(message);
        Ok(())
    }
}

/// `:unbind <mode> <keys>`.
pub(super) struct Unbind;

impl ParseArgs for Unbind {
    type Args<'a> = (&'a str, &'a str);

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<(&'a str, &'a str), String> {
        match (argv.get(0), argv.get(1), argv.get(2)) {
            (Some(mode), Some(keys), None) => Ok((mode, keys)),
            (_, _, Some(word)) => Err(format!("unexpected argument: {word}")),
            _ => Err("expected a mode and keys".to_owned()),
        }
    }
}

impl Edit for Unbind {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (mode, keys): (&str, &str)) -> CommandResult {
        let editor = cx.editor_mut();
        let tokens = tokenize_keys(keys).map_err(|error| CommandError::Failed(error.0))?;
        let removed = Mode::from_name(mode)
            .is_some_and(|parsed| Rc::make_mut(&mut editor.keymap).remove(parsed, &tokens));
        if !removed {
            return Err(CommandError::Failed(format!(
                "no binding for: {mode} {keys}"
            )));
        }
        if let Some(user) = &editor.user_bindings
            && let Err(error) = user.persist_unbind(mode, keys)
        {
            return Err(CommandError::Failed(format!(
                "unbound, but not saved to {}: {error}",
                user.path.display()
            )));
        }
        editor.flash(format!("unbound: {mode} {keys}"));
        Ok(())
    }
}

/// `:reload_bindings`: applies the user's bindings file again.
pub(super) struct ReloadBindings;

impl ParseArgs for ReloadBindings {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for ReloadBindings {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        let Some(user) = &editor.user_bindings else {
            return Err(CommandError::Failed("No user bindings file".to_owned()));
        };
        let warnings = user.reload(Rc::make_mut(&mut editor.keymap), registry);
        let message = match warnings.first() {
            None => format!("Reloaded {}", user.path.display()),
            Some(first) => format!("Reloaded {}: {first}", user.path.display()),
        };
        editor.flash(message);
        Ok(())
    }
}

/// `:bindings`: every current binding, one per row.
pub(super) struct Bindings;

impl ParseArgs for Bindings {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for Bindings {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let rows = sorted_bindings(editor)
            .into_iter()
            .map(|binding| {
                let mut row = format!(
                    "{:<MODE_COLUMN_WIDTH$}{:<KEYS_COLUMN_WIDTH$}",
                    binding.mode().name(),
                    binding.keys().concat()
                );
                for (at, (target, args)) in steps(binding).into_iter().enumerate() {
                    if at > 0 {
                        row.push_str(" | ");
                    }
                    row.push_str(target);
                    push_words(&mut row, args.iter().map(String::as_str));
                }
                row.truncate(row.trim_end().len());
                row
            })
            .collect();
        show(editor, "Bindings".to_owned(), rows);
        Ok(())
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([
        (
            Spec::new("bind").describe(
                "add or replace a keybinding at runtime (same syntax as \
                 bindings.txt), saved to the user's bindings.txt",
            ),
            Handler::edit(Bind),
        ),
        (
            Spec::new("unbind").describe(
                "remove a keybinding (mode + keys only), saved to the user's bindings.txt",
            ),
            Handler::edit(Unbind),
        ),
        (
            Spec::new("reload_bindings")
                .describe("apply the user's bindings.txt again, after editing it"),
            Handler::edit(ReloadBindings),
        ),
        (
            Spec::new("bindings").describe("list every current keybinding"),
            Handler::edit(Bindings),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use crate::cmd::testing::{ex, setup};
    use crate::keymap::{Binding, Keymap, Mode, UserBindings};
    use crate::session::Core;
    use crate::state::VimMode;
    use crate::test_support::TempDir;

    // test_keybinding_commands.py

    fn bound(core: &Core, keys: &str) -> Option<String> {
        let binding = core.editor.keymap.get(Mode::Normal, &[keys.to_owned()])?;
        let Binding::Command { target, args, .. } = binding else {
            return Some("a sequence".to_owned());
        };
        Some(
            [target.as_str()]
                .into_iter()
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    #[test]
    fn bind_and_unbind_at_run_time() {
        let (mut core, registry) = setup(1);
        let cases = [
            ("bind normal Z undo", Some("undo"), "bound: normal Z undo"),
            (
                "bind normal Z enter_mode visual",
                Some("enter_mode visual"),
                "bound: normal Z enter_mode visual",
            ),
            ("unbind normal Z", None, "unbound: normal Z"),
            ("unbind normal Z", None, "no binding for: normal Z"),
        ];
        for (line, expected, message) in cases {
            ex(&mut core, &registry, line);
            assert_eq!(bound(&core, "Z").as_deref(), expected, "{line}");
            assert_eq!(core.editor.flash.as_deref(), Some(message), "{line}");
        }
    }

    #[test]
    fn bind_refuses_what_cannot_run() {
        let cases = [
            ("bind normal Z nope", "Unknown command: nope"),
            ("bind normal Z undo | nope", "Unknown command: nope"),
            (
                "bind normal Z enter_mode sideways",
                "unknown mode: sideways",
            ),
            (
                "bind normal Z",
                "Usage: bind <mode> <keys> <target> [args...]",
            ),
            ("bind nomode Z undo", "Unknown mode"),
        ];
        for (line, message) in cases {
            let (mut core, registry) = setup(1);
            ex(&mut core, &registry, line);
            assert_eq!(bound(&core, "Z"), None, "{line}");
            let flash = core.editor.flash.clone().unwrap_or_default();
            assert!(flash.starts_with(message), "{line}: {flash}");
        }
    }

    #[test]
    fn bind_and_unbind_save_to_the_user_file_and_reload_reads_it() {
        let dir = TempDir::new();
        let path = dir.path().join("bindings.txt");
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "reload_bindings");
        assert_eq!(core.editor.flash.as_deref(), Some("No user bindings file"));
        core.editor.user_bindings = Some(UserBindings {
            path: path.clone(),
            base: Vec::new(),
        });
        ex(&mut core, &registry, "bind normal Z undo");
        ex(&mut core, &registry, "bind normal Y redo");
        ex(&mut core, &registry, "unbind normal Y");
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains('Z') && saved.contains("undo"), "{saved}");
        core.editor.keymap = Rc::new(Keymap::new());
        ex(&mut core, &registry, "reload_bindings");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some(format!("Reloaded {}", path.display()).as_str())
        );
        assert_eq!(bound(&core, "Z").as_deref(), Some("undo"));
        assert_eq!(bound(&core, "Y"), None);
    }

    // test_bindings_commands.py

    #[test]
    fn bindings_lists_every_binding_runtime_ones_included() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "bind normal j relative 1");
        ex(&mut core, &registry, "bind visual Z undo | redo");
        ex(&mut core, &registry, "bindings");
        assert_eq!(core.editor.mode, VimMode::Overlay);
        let overlay = core.editor.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Bindings");
        assert_eq!(
            overlay.rows,
            [
                "normal        j         relative 1",
                "visual        Z         undo | redo",
            ]
        );
    }
}
