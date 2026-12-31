//! Key bindings at run time and the lists of commands and bindings, and
//! help.
//!
//! Differences from Python: the popups are plain [`Overlay`] rows, so
//! `<enter>` does not open a command's help from them. The built-in
//! commands parse their words by hand, not with argparse, so a usage
//! line shows only where one was written down ([`Spec::usage`]: every
//! Lua command with declared `args`, and some built-ins); elsewhere it
//! is the bare name. Refusals are errors for the caller to flash.
//!
//! [`Spec::usage`]: crate::cmd::Spec::usage

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use crate::cmd::{ArgCompletion, ArgError};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::editor::{CharPrompt, Editor, Overlay};
use crate::keymap::{
    Binding, KEYMAP_PRESETS, Mode, parse_binding_fields, spell_key, tokenize_keys,
};

/// The width of the bindings list's mode column, and of its keys column.
const MODE_COLUMN_WIDTH: usize = 14;
const KEYS_COLUMN_WIDTH: usize = 10;

fn show(editor: &mut Editor, title: String, rows: Vec<String>) {
    editor.enter_overlay_mode(Overlay::new(title, rows));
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
#[derive(Default)]
pub(super) struct Bind;

command!(
    Bind,
    AsEdit,
    "bind",
    "add or replace a keybinding at runtime (same syntax as \
     bindings.txt), saved to the user's bindings.txt",
    usage("bind mode keys target [args ...]")
);

impl ParseArgs for Bind {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, ArgError> {
        if argv.len() < 2 {
            return Err(ArgError::Invalid("expected a mode and keys".to_owned()));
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
        add_binding(editor, registry, mode, keys, rest)?;
        let mut message = format!("bound: {mode} {keys}");
        push_words(&mut message, rest.iter().copied());
        editor.flash(message);
        Ok(())
    }
}

/// What `:bind` does once its words are split: binds `keys` in `mode` and
/// writes the line to the user's bindings.txt.
fn add_binding(
    editor: &mut Editor,
    registry: &Registry,
    mode: &str,
    keys: &str,
    rest: &[&str],
) -> CommandResult {
    let binding = parse_binding_fields(registry, mode, keys, rest)
        .map_err(|error| CommandError::Failed(error.to_string()))?;
    Arc::make_mut(&mut editor.keymap).add(binding);
    if let Some(user) = &editor.user_bindings
        && let Err(error) = user.persist_bind(mode, keys, rest)
    {
        return Err(CommandError::Failed(format!(
            "bound, but not saved to {}: {error}",
            user.path.display()
        )));
    }
    Ok(())
}

/// `:keymap [NAME]`: binds a preset's keys as `:bind` would, each line
/// saved to the user's bindings.txt, so `:unbind` takes one back and the
/// file shows what the preset did; without a name, lists the presets.
#[derive(Default)]
struct KeymapPreset;

command!(
    KeymapPreset,
    AsEdit,
    "keymap",
    "bind a preset's keys (:keymap aegisub), saved to the user's \
     bindings.txt; without a name, list the presets",
    usage("keymap [name]")
);

impl ParseArgs for KeymapPreset {
    type Args<'a> = Option<&'a str>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Option<&'a str>, ArgError> {
        match argv.len() {
            0 | 1 => Ok(argv.get(0)),
            _ => Err(ArgError::Invalid("expected one preset's name".to_owned())),
        }
    }
}

impl Edit for KeymapPreset {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, name: Option<&str>) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        let names = || {
            KEYMAP_PRESETS
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let Some(name) = name else {
            editor.flash(format!("keymap presets: {}", names()));
            return Ok(());
        };
        let Some((_, text)) = KEYMAP_PRESETS.iter().find(|(preset, _)| *preset == name) else {
            return Err(CommandError::Failed(format!(
                "no keymap preset {name} (there are: {})",
                names()
            )));
        };
        // a line naming a command not loaded (a plugin's, the Lua ones in
        // a bare registry) is skipped, as the bundled bindings' are
        let mut count = 0;
        let mut skipped = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let words: Vec<&str> = line.split_whitespace().collect();
            if let [mode, keys, rest @ ..] = words.as_slice() {
                match add_binding(editor, registry, mode, keys, rest) {
                    Ok(()) => count += 1,
                    Err(error) => skipped.push(format!("{keys}: {error}")),
                }
            }
        }
        let mut message = format!(
            "keymap {name}: {count} bindings added (:bindings lists them, :unbind takes one back)"
        );
        if !skipped.is_empty() {
            message.push_str("; skipped ");
            message.push_str(&skipped.join(", "));
        }
        editor.flash(message);
        Ok(())
    }
}

/// `:unbind <mode> <keys>`.
#[derive(Default)]
pub(super) struct Unbind;

command!(
    Unbind,
    AsEdit,
    "unbind",
    "remove a keybinding (mode + keys only), saved to the user's bindings.txt",
    usage("unbind mode keys")
);

impl ParseArgs for Unbind {
    type Args<'a> = (&'a str, &'a str);

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<(&'a str, &'a str), ArgError> {
        match (argv.get(0), argv.get(1), argv.get(2)) {
            (Some(mode), Some(keys), None) => Ok((mode, keys)),
            (_, _, Some(word)) => Err(ArgError::Unexpected(word.to_owned())),
            _ => Err(ArgError::Invalid("expected a mode and keys".to_owned())),
        }
    }
}

impl Edit for Unbind {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (mode, keys): (&str, &str)) -> CommandResult {
        let editor = cx.editor_mut();
        let tokens = tokenize_keys(keys).map_err(|error| CommandError::Failed(error.0))?;
        let removed = Mode::from_name(mode)
            .is_some_and(|parsed| Arc::make_mut(&mut editor.keymap).remove(parsed, &tokens));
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
#[derive(Default)]
pub(super) struct ReloadBindings;

command!(
    ReloadBindings,
    AsEdit,
    "reload_bindings",
    "apply the user's bindings.txt again, after editing it"
);

no_args!(ReloadBindings);

impl Edit for ReloadBindings {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        let Some(user) = &editor.user_bindings else {
            return Err(CommandError::Failed("No user bindings file".to_owned()));
        };
        let warnings = user.reload(Arc::make_mut(&mut editor.keymap), registry);
        let message = match warnings.first() {
            None => format!("Reloaded {}", user.path.display()),
            Some(first) => format!("Reloaded {}: {first}", user.path.display()),
        };
        editor.flash(message);
        Ok(())
    }
}

/// `:bindings`: every current binding, one per row.
#[derive(Default)]
pub(super) struct Bindings;

command!(
    Bindings,
    AsEdit,
    "bindings",
    "list every current keybinding"
);

no_args!(Bindings);

impl Edit for Bindings {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let rows = sorted_bindings(editor)
            .into_iter()
            .map(binding_row)
            .collect();
        show(editor, "Bindings".to_owned(), rows);
        Ok(())
    }
}

/// A binding as `:bindings` and `:keys` list it: mode, keys, then what
/// it runs.
fn binding_row(binding: &Binding) -> String {
    let mut row = format!(
        "{:<MODE_COLUMN_WIDTH$}{:<KEYS_COLUMN_WIDTH$}",
        binding.mode().name(),
        binding.keys().concat()
    );
    binding.write_steps(&mut row);
    row.truncate(row.trim_end().len());
    row
}

/// How wide the cheat sheet's column of what a key runs may grow.
const CHEAT_SHEET_STEPS_WIDTH: usize = 32;

/// `:cheat_sheet [mode]`: the keys that work in a mode (the current one
/// by default), each with what it runs and that command's description,
/// grouped by command. A mode's own binding hides its parents' and
/// `any`'s at the same keys, as the keymap looks them up.
#[derive(Default)]
pub(super) struct CheatSheet;

command!(
    CheatSheet,
    AsEdit,
    "cheat_sheet",
    "list the keys that work in a mode (the current one by default), \
     grouped by command, with descriptions",
    usage("cheat_sheet [mode]")
);

impl ParseArgs for CheatSheet {
    type Args<'a> = Option<Mode>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<Mode>, ArgError> {
        match (argv.get(0), argv.get(1)) {
            (None, _) => Ok(None),
            (Some(name), None) => Mode::from_name(name)
                .map(Some)
                .ok_or_else(|| ArgError::Invalid(format!("unknown mode: {name}"))),
            (Some(_), Some(extra)) => Err(ArgError::Unexpected(extra.to_owned())),
        }
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        Mode::ALL
            .iter()
            .map(|mode| Cow::Borrowed(mode.name()))
            .collect()
    }
}

impl Edit for CheatSheet {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, mode: Option<Mode>) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        let mode = mode.unwrap_or_else(|| editor.modal.mode.keymap_mode());
        let chain: Vec<Mode> = std::iter::successors(Some(mode), |mode| mode.parent())
            .chain((mode != Mode::Any).then_some(Mode::Any))
            .collect();
        let mut seen: Vec<&Binding> = Vec::new();
        for &link in &chain {
            for binding in sorted_bindings(editor) {
                if binding.mode() == link && !seen.iter().any(|kept| kept.keys() == binding.keys())
                {
                    seen.push(binding);
                }
            }
        }
        let mut rows: Vec<(&str, String, String)> = seen
            .into_iter()
            .map(|binding| {
                let mut what = String::new();
                binding.write_steps(&mut what);
                let target = steps(binding).first().map_or("", |(target, _)| *target);
                (target, binding.keys().concat(), what.trim().to_owned())
            })
            .collect();
        rows.sort_unstable_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let width = rows
            .iter()
            .map(|(_, _, what)| what.chars().count())
            .max()
            .unwrap_or(0)
            .min(CHEAT_SHEET_STEPS_WIDTH);
        let rows = rows
            .into_iter()
            .map(|(target, keys, what)| {
                let description = registry
                    .get(target)
                    .map_or("", |entry| &*entry.spec.description);
                let row = format!("{keys:<KEYS_COLUMN_WIDTH$}{what:<width$}  {description}");
                row.trim_end().to_owned()
            })
            .collect();
        show(editor, format!("Cheat sheet: {}", mode.name()), rows);
        Ok(())
    }
}

/// `:keys KEYS|COMMAND`: the bindings of a chord in every mode (and the
/// longer chords it begins), and those that run a command, so "what
/// does `bf` do" and "what runs `shift`" are one lookup.
#[derive(Default)]
pub(super) struct Keys;

command!(
    Keys,
    AsEdit,
    "keys",
    "list the bindings of a chord in every mode, or those that run a command",
    usage("keys keys|command"),
    completes(ArgCompletion::CommandName)
);

impl ParseArgs for Keys {
    type Args<'a> = &'a str;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<&'a str, ArgError> {
        match (argv.get(0), argv.get(1)) {
            (Some(word), None) => Ok(word),
            (None, _) => Err(ArgError::Missing("keys or command".to_owned())),
            (Some(_), Some(extra)) => Err(ArgError::Unexpected(extra.to_owned())),
        }
    }
}

impl Edit for Keys {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, word: &str) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        let chord = tokenize_keys(word).unwrap_or_default();
        let command = registry.get(word).map(|entry| entry.spec.name.clone());
        let rows: Vec<String> = sorted_bindings(editor)
            .into_iter()
            .filter(|binding| {
                (!chord.is_empty() && binding.keys().starts_with(&chord))
                    || command.as_deref().is_some_and(|name| {
                        steps(binding).iter().any(|(target, _)| *target == name)
                    })
            })
            .map(binding_row)
            .collect();
        if rows.is_empty() {
            return Err(CommandError::Failed(format!(
                "no binding is or runs {word}"
            )));
        }
        show(editor, format!("Keys: {word}"), rows);
        Ok(())
    }
}

/// `mode keys [args]` of every binding that runs command `name`.
fn bound_keys(editor: &Editor, name: &str) -> Vec<String> {
    sorted_bindings(editor)
        .into_iter()
        .filter_map(|binding| {
            let (_, args) = steps(binding)
                .into_iter()
                .find(|(target, _)| *target == name)?;
            let mut row = format!("{} {}", binding.mode().name(), binding.keys().concat());
            push_words(&mut row, args.iter().map(String::as_str));
            Some(row)
        })
        .collect()
}

/// `:help [command]`: every ex command, or one's help.
#[derive(Default)]
pub(super) struct Help;

command!(
    Help,
    AsEdit,
    "help",
    "list all commands, or show one's full help and the keys bound to it",
    usage("help [command]"),
    completes(ArgCompletion::CommandName)
);

impl ParseArgs for Help {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, ArgError> {
        Ok(argv)
    }
}

impl Help {
    /// One row per ex-visible command (not per alias), by name.
    fn overview(registry: &Registry) -> Vec<String> {
        let entries: Vec<_> = registry
            .ex_names()
            .into_iter()
            .filter_map(|name| registry.get(name).filter(|entry| &*entry.spec.name == name))
            .collect();
        let width = entries
            .iter()
            .map(|entry| entry.spec.name.chars().count())
            .max()
            .unwrap_or(0);
        entries
            .into_iter()
            .map(|entry| format!("{:<width$}  {}", entry.spec.name, entry.spec.description))
            .collect()
    }
}

impl Edit for Help {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, words: Argv<'_>) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        if words.len() > 1 {
            // unprefixed, as Python's own check flashes it
            return Err(CommandError::Failed("Usage: help [command]".to_owned()));
        }
        let Some(name) = words.get(0) else {
            let rows = Self::overview(registry);
            show(editor, "Help: all commands".to_owned(), rows);
            return Ok(());
        };
        let Some(entry) = registry.get(name).filter(|entry| entry.spec.ex_visible) else {
            return Err(CommandError::Unknown(name.to_owned()));
        };
        let spec = &entry.spec;
        let aliases = if spec.aliases.is_empty() {
            "(none)".to_owned()
        } else {
            spec.aliases.join(", ")
        };
        let usage = if spec.usage.is_empty() {
            &spec.name
        } else {
            &spec.usage
        };
        let mut rows = vec![
            format!("usage: {usage}"),
            String::new(),
            spec.description.to_string(),
            String::new(),
            format!("aliases: {aliases}"),
        ];
        let keys = bound_keys(editor, &spec.name);
        if keys.is_empty() {
            rows.push("keys: (none)".to_owned());
        }
        for (at, key) in keys.into_iter().enumerate() {
            rows.push(if at == 0 {
                format!("keys: {key}")
            } else {
                format!("      {key}")
            });
        }
        show(editor, format!("Help: {}", spec.name), rows);
        Ok(())
    }
}

/// How many of a command's keys the palette shows, and how wide their
/// column may grow.
const PALETTE_KEYS: usize = 3;
const PALETTE_KEYS_WIDTH: usize = 16;

/// `:palette`: every ex command with its keys and description, the
/// filter open, so typing narrows the rows by any of the three; `<enter>`
/// puts the picked command on the command line, where its arguments go.
#[derive(Default)]
struct Palette;

command!(
    Palette,
    AsEdit,
    "palette",
    "find a command by its name, keys or description and put it on the \
     command line"
);

no_args!(Palette);

impl Palette {
    /// The keys each command is bound to (a sequence's every step), the
    /// first [`PALETTE_KEYS`] of them, by mode then keys.
    fn keys(editor: &Editor) -> HashMap<&str, Vec<String>> {
        let mut by_command: HashMap<&str, Vec<String>> = HashMap::new();
        for binding in sorted_bindings(editor) {
            let keys: String = binding.keys().iter().map(|key| spell_key(key)).collect();
            for (target, _) in steps(binding) {
                let known = by_command.entry(target).or_default();
                if known.len() < PALETTE_KEYS && !known.contains(&keys) {
                    known.push(keys.clone());
                }
            }
        }
        by_command
    }
}

impl Edit for Palette {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (_, editor, registry) = cx.parts();
        let keys = Self::keys(editor);
        let entries: Vec<_> = registry
            .ex_names()
            .into_iter()
            .filter_map(|name| registry.get(name).filter(|entry| &*entry.spec.name == name))
            .map(|entry| {
                let name = &*entry.spec.name;
                let bound = keys
                    .get(name)
                    .map_or_else(String::new, |keys| keys.join(" "));
                (name, bound, &*entry.spec.description)
            })
            .collect();
        let name_width = entries
            .iter()
            .map(|(name, ..)| name.chars().count())
            .max()
            .unwrap_or(0);
        let keys_width = entries
            .iter()
            .map(|(_, keys, _)| keys.chars().count())
            .max()
            .unwrap_or(0)
            .min(PALETTE_KEYS_WIDTH);
        let rows = entries
            .into_iter()
            .map(|(name, keys, description)| {
                let mut row = format!("{name:<name_width$}  {keys:<keys_width$}  {description}");
                row.truncate(row.trim_end().len());
                row
            })
            .collect();
        let mut overlay =
            Overlay::new("Commands".to_owned(), rows).on_enter_first_word("palette_pick");
        overlay.list.filtering = true;
        editor.enter_overlay_mode(overlay);
        Ok(())
    }
}

/// `palette_pick COMMAND`: the palette's `<enter>`, which closes it and
/// opens the command line with `COMMAND ` typed.
#[derive(Default)]
struct PalettePick;

command!(
    PalettePick,
    AsEdit,
    "palette_pick",
    "close the palette and type a command's name on the command line",
    hidden()
);

impl ParseArgs for PalettePick {
    type Args<'a> = &'a str;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<&'a str, ArgError> {
        match (argv.get(0), argv.len()) {
            (Some(command), 1) => Ok(command),
            _ => Err(ArgError::Invalid("expected a command's name".to_owned())),
        }
    }
}

impl Edit for PalettePick {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, command: &str) -> CommandResult {
        let editor = cx.editor_mut();
        editor.exit_overlay_mode();
        editor.enter_command_line();
        if let Some(line) = editor.modal.command_line.as_mut() {
            line.insert_text(command);
            line.insert_text(" ");
        }
        Ok(())
    }
}

/// Adds this module's commands to `registry`.
/// `await_char COMMAND`: runs `COMMAND` with the next key's character as
/// its one word, and this one's count (`m a` is `mark a`). Another key
/// than a character, `<esc>` included, drops it.
#[derive(Default)]
struct AwaitChar;

command!(
    AwaitChar,
    AsEdit,
    "await_char",
    "run a command with the next key typed as its argument",
    hidden()
);

impl ParseArgs for AwaitChar {
    type Args<'a> = &'a str;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<&'a str, ArgError> {
        match (argv.get(0), argv.len()) {
            (Some(command), 1) => Ok(command),
            _ => Err(ArgError::Invalid("expected a command's name".to_owned())),
        }
    }
}

impl Edit for AwaitChar {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, command: &str) -> CommandResult {
        let command = cx
            .registry()
            .resolve(command)
            .ok_or_else(|| CommandError::Unknown(command.to_owned()))?;
        cx.editor_mut().modal.input.char_prompt = Some(CharPrompt { command, count });
        Ok(())
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<AwaitChar>()?;
    registry.add::<Bind>()?;
    registry.add::<KeymapPreset>()?;
    registry.add::<Unbind>()?;
    registry.add::<ReloadBindings>()?;
    registry.add::<Bindings>()?;
    registry.add::<Help>()?;
    registry.add::<Keys>()?;
    registry.add::<CheatSheet>()?;
    registry.add::<Palette>()?;
    registry.add::<PalettePick>()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::cmd::testing::{ex, setup};
    use crate::input::dispatch_key;
    use crate::keymap::{Binding, Keymap, Mode, UserBindings};
    use crate::session::Core;
    use crate::state::VimMode;
    use crate::test_support::TempDir;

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
        core.editor.keymap = Arc::new(Keymap::new());
        ex(&mut core, &registry, "reload_bindings");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some(format!("Reloaded {}", path.display()).as_str())
        );
        assert_eq!(bound(&core, "Z").as_deref(), Some("undo"));
        assert_eq!(bound(&core, "Y"), None);
    }

    #[test]
    fn keymap_binds_a_preset_and_saves_it_to_the_user_file() {
        let dir = TempDir::new();
        let path = dir.path().join("bindings.txt");
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "keymap");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("keymap presets: aegisub")
        );
        ex(&mut core, &registry, "keymap vscode");
        let flash = core.editor.flash.clone().unwrap_or_default();
        assert!(flash.starts_with("no keymap preset vscode"), "{flash}");
        core.editor.user_bindings = Some(UserBindings {
            path: path.clone(),
            base: Vec::new(),
        });
        ex(&mut core, &registry, "keymap aegisub");
        let flash = core.editor.flash.clone().unwrap_or_default();
        // the seek and set-time commands are Lua's, not in this registry
        assert!(
            flash.starts_with("keymap aegisub: 5 bindings added"),
            "{flash}"
        );
        assert!(flash.contains("skipped <c-1>: Unknown command"), "{flash}");
        let undo = core.editor.keymap.get(Mode::Any, &["<c-z>".to_owned()]);
        assert!(
            matches!(undo, Some(Binding::Command { target, .. }) if target == "undo"),
            "{undo:?}"
        );
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(
            saved.contains("<s-f3>") && saved.contains("search_previous"),
            "{saved}"
        );
    }

    #[test]
    fn bindings_lists_every_binding_runtime_ones_included() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "bind normal j relative 1");
        ex(&mut core, &registry, "bind visual Z undo | redo");
        ex(&mut core, &registry, "bindings");
        assert_eq!(core.editor.modal.mode, VimMode::Overlay);
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Bindings");
        assert_eq!(
            overlay.rows,
            [
                "normal        j         relative 1",
                "visual        Z         undo | redo",
            ]
        );
    }

    #[test]
    fn help_alone_lists_the_ex_commands() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "help");
        assert_eq!(core.editor.modal.mode, VimMode::Overlay);
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Help: all commands");
        let rows = &overlay.rows;
        assert!(rows.iter().any(|row| row.starts_with("themes ")));
        assert!(!rows.iter().any(|row| row.starts_with("cmdline_")));
        assert!(!rows.iter().any(|row| row.starts_with("u ")));
        assert!(rows.is_sorted());
    }

    #[test]
    fn help_refuses_without_opening_anything() {
        let cases = [
            ("help themes bindings", "Usage: help [command]"),
            ("help bogus_command", "Unknown command: bogus_command"),
            ("help cmdline_execute", "Unknown command: cmdline_execute"),
        ];
        for (line, message) in cases {
            let (mut core, registry) = setup(1);
            ex(&mut core, &registry, line);
            assert_ne!(core.editor.modal.mode, VimMode::Overlay, "{line}");
            assert_eq!(core.editor.flash.as_deref(), Some(message), "{line}");
        }
    }

    #[test]
    fn help_shows_a_commands_description_aliases_and_keys() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "bind normal Z undo");
        ex(&mut core, &registry, "bind normal Y undo | redo");
        ex(&mut core, &registry, "help u");
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Help: undo");
        assert_eq!(overlay.rows[0], "usage: undo");
        assert!(overlay.rows.iter().any(|row| row == "aliases: u"));
        assert_eq!(
            &overlay.rows[overlay.rows.len() - 2..],
            ["keys: normal Y", "      normal Z"]
        );
        ex(&mut core, &registry, "help help");
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.rows[0], "usage: help [command]");
        assert_eq!(overlay.rows.last().unwrap(), "keys: (none)");
    }

    #[test]
    fn the_cheat_sheet_lists_what_works_in_a_mode_by_command() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "bind text_normal Q redo");
        ex(&mut core, &registry, "bind text_normal W undo");
        ex(&mut core, &registry, "bind normal W redo");
        ex(&mut core, &registry, "bind any <f9> undo");
        ex(&mut core, &registry, "bind timing <f8> undo");
        ex(&mut core, &registry, "cheat_sheet");
        let overlay = core.editor.modal.overlay.take().unwrap();
        assert_eq!(overlay.title, "Cheat sheet: normal");
        let keys: Vec<_> = overlay
            .rows
            .iter()
            .map(|row| row.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
            .collect();
        // normal's W hides text_normal's; timing's keys are not normal's
        assert_eq!(keys, ["Q redo", "W redo", "<f9> undo"]);
        let undo = &registry.get("undo").unwrap().spec.description;
        assert!(overlay.rows[2].ends_with(&**undo), "{}", overlay.rows[2]);
    }

    #[test]
    fn keys_lists_a_chords_bindings_and_a_commands() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "bind normal Zu undo");
        ex(&mut core, &registry, "bind timing Z redo");
        ex(&mut core, &registry, "bind normal Y undo | redo");
        let rows = |core: &mut Core, line: &str| {
            ex(core, &registry, line);
            let overlay = core.editor.modal.overlay.take().unwrap();
            core.editor.exit_overlay_mode();
            overlay
                .rows
                .iter()
                .map(|row| row.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
        };
        assert_eq!(rows(&mut core, "keys Z"), ["normal Zu", "timing Z"]);
        assert_eq!(rows(&mut core, "keys redo"), ["normal Y", "timing Z"]);
        ex(&mut core, &registry, "keys <f12>");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("no binding is or runs <f12>")
        );
    }

    #[test]
    fn the_palette_filters_commands_and_types_the_pick_on_the_command_line() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "bind normal Z undo");
        ex(&mut core, &registry, "palette");
        let overlay = core.editor.modal.overlay.as_ref().unwrap();
        assert!(overlay.list.filtering, "the filter is open at once");
        let undo = overlay
            .rows
            .iter()
            .find(|row| row.starts_with("undo "))
            .unwrap();
        assert!(undo.contains(" Z "), "{undo}");
        for key in "redo".chars() {
            dispatch_key(&mut core, &registry, &key.to_string()).unwrap();
        }
        dispatch_key(&mut core, &registry, "<enter>").unwrap();
        assert!(core.editor.modal.overlay.is_none());
        assert_eq!(core.editor.modal.mode, VimMode::CommandLine);
        let line = core.editor.modal.command_line.as_ref().unwrap();
        assert_eq!(line.buffer(), "redo ");
    }
}
