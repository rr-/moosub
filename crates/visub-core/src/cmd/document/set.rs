//! `:set`, `:unset` and `:themes`: ports of
//! `bubblesub2/commands/set_commands.py` and `theme_commands.py`.
//!
//! Differences from Python: the lists go to [`Editor::overlay`] as plain
//! rows; `<enter>` in `:themes` runs `:theme` with the selected row's
//! name.

use std::borrow::Cow;

use crate::cmd::{
    Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec, no_args,
};
use crate::editor::{Editor, Overlay};
use crate::settings::{
    Settings, SettingsError, Value, is_bool_setting, iter_setting_names, needs_restart,
};
use crate::theme::theme_names;

#[expect(
    clippy::needless_pass_by_value,
    reason = "used as `map_err(failed)`, which passes the error by value"
)]
fn failed(error: SettingsError) -> CommandError {
    CommandError::Failed(error.to_string())
}

pub(super) struct Set;

impl ParseArgs for Set {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, String> {
        Ok(argv)
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        std::iter::once("all")
            .chain(iter_setting_names())
            .map(Cow::Borrowed)
            .collect()
    }
}

impl Set {
    fn flash_value(editor: &mut Editor, name: &str) -> CommandResult {
        let mut message = editor.settings.format(name).map_err(failed)?;
        if needs_restart(name).map_err(failed)? {
            message.push_str(" (takes effect after a restart)");
        }
        editor.flash(message);
        Ok(())
    }

    fn set(editor: &mut Editor, name: &str, value: &str) -> CommandResult {
        editor.settings.set_by_name(name, value).map_err(failed)?;
        Self::flash_value(editor, name)
    }

    fn show_list(editor: &mut Editor, title: &str, names: impl Iterator<Item = &'static str>) {
        let rows = names
            .filter_map(|name| editor.settings.format(name).ok())
            .collect();
        editor.enter_overlay_mode(Overlay::new(title.to_owned(), rows));
    }

    fn apply(editor: &mut Editor, arg: &str) -> CommandResult {
        if let Some((name, value)) = arg.split_once('=') {
            return Self::set(editor, name, value);
        }
        let is_bool = |name: &str| is_bool_setting(name).map_err(failed);
        let name = if let Some(name) = arg.strip_suffix('?') {
            is_bool(name)?;
            name
        } else if let Some(name) = arg.strip_suffix('&') {
            editor.settings.reset_by_name(name).map_err(failed)?;
            name
        } else if let Some(name) = arg.strip_suffix('!').or_else(|| arg.strip_prefix("inv")) {
            if !is_bool(name)? {
                return Err(CommandError::Failed(format!(
                    "Not an on/off setting: {name}"
                )));
            }
            let on = editor.settings.get_by_name(name).map_err(failed)? == Value::Bool(true);
            editor
                .settings
                .set_by_name(name, if on { "false" } else { "true" })
                .map_err(failed)?;
            name
        } else if let Some(name) = arg
            .strip_prefix("no")
            .filter(|name| is_bool_setting(name) == Ok(true))
        {
            editor.settings.set_by_name(name, "false").map_err(failed)?;
            name
        } else {
            if is_bool(arg)? {
                editor.settings.set_by_name(arg, "true").map_err(failed)?;
            }
            arg
        };
        Self::flash_value(editor, name)
    }
}

impl Edit for Set {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: Argv<'_>) -> CommandResult {
        let editor = cx.editor_mut();
        match (args.get(0), args.get(1), args.len()) {
            (None, _, _) => {
                let defaults = Settings::default();
                let mut changed = iter_setting_names()
                    .filter(|name| {
                        editor.settings.get_by_name(name).ok() != defaults.get_by_name(name).ok()
                    })
                    .peekable();
                if changed.peek().is_none() {
                    editor.flash("No settings changed from their defaults");
                    return Ok(());
                }
                let mut names: Vec<&'static str> = changed.collect();
                names.sort_unstable();
                Self::show_list(editor, "Changed settings", names.into_iter());
                Ok(())
            }
            (Some("all"), None, _) => {
                let mut names: Vec<&'static str> = iter_setting_names().collect();
                names.sort_unstable();
                Self::show_list(editor, "All settings", names.into_iter());
                Ok(())
            }
            (Some(name), Some(value), 2) if !name.contains('=') && !value.contains('=') => {
                Self::set(editor, name, value)
            }
            _ => args.iter().try_for_each(|arg| Self::apply(editor, arg)),
        }
    }
}

/// `:unset <name>`: resets a setting to its default.
pub(super) struct Unset;

impl ParseArgs for Unset {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, String> {
        Ok(argv)
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        iter_setting_names().map(Cow::Borrowed).collect()
    }
}

impl Edit for Unset {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, words: Argv<'_>) -> CommandResult {
        let (Some(name), 1) = (words.get(0), words.len()) else {
            // unprefixed, as Python's own check flashes it
            return Err(CommandError::Failed("Usage: unset <setting>".to_owned()));
        };
        let editor = cx.editor_mut();
        editor.settings.reset_by_name(name).map_err(failed)?;
        Set::flash_value(editor, name)
    }
}

/// `:themes`: the bundled themes, the current one marked.
pub(super) struct Themes;

impl ParseArgs for Themes {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), String> {
        no_args(argv)
    }
}

impl Edit for Themes {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let editor = cx.editor_mut();
        let mut names: Vec<&str> = theme_names().collect();
        names.sort_unstable();
        let rows = names
            .into_iter()
            .map(|name| {
                let mark = if name == editor.settings.theme {
                    '*'
                } else {
                    ' '
                };
                format!("{mark} {name}")
            })
            .collect();
        editor.enter_overlay_mode(Overlay::new("Themes".to_owned(), rows).on_enter("theme"));
        Ok(())
    }
}

/// `:theme [NAME]`: shows or switches the theme (what `:themes` runs on
/// enter).
pub(super) struct Theme;

impl ParseArgs for Theme {
    type Args<'a> = Option<&'a str>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Option<&'a str>, String> {
        match (argv.get(0), argv.len()) {
            (name, 0 | 1) => Ok(name),
            _ => Err("Usage: theme <name>".to_owned()),
        }
    }
}

impl Edit for Theme {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, name: Option<&str>) -> CommandResult {
        let editor = cx.editor_mut();
        let Some(name) = name else {
            let shown = format!("Theme: {}", editor.settings.theme);
            editor.flash(shown);
            return Ok(());
        };
        if !theme_names().any(|known| known == name) {
            return Err(CommandError::Failed(format!("Unknown theme: {name}")));
        }
        editor.settings.set_by_name("theme", name).map_err(failed)?;
        if let Some(overlay) = editor
            .overlay
            .as_mut()
            .filter(|overlay| overlay.enter == Some("theme"))
        {
            // the `*` follows the theme in an open `:themes` popup
            for row in &mut overlay.rows {
                let mark = if row[2..] == *name { "*" } else { " " };
                row.replace_range(..1, mark);
            }
        }
        editor.flash(format!("Theme: {name}"));
        Ok(())
    }
}

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([
        (
            Spec::new("set").describe(
                "show or change settings, as vim's :set: alone lists the changed \
                 ones, `all` every one; X turns an on/off one on, noX off, X! or \
                 invX toggles, X? shows, X& resets, X=value or X value sets",
            ),
            Handler::edit(Set),
        ),
        (
            Spec::new("unset").describe("reset a setting to its default value"),
            Handler::edit(Unset),
        ),
        (
            Spec::new("theme").describe("show or change the active theme"),
            Handler::edit(Theme),
        ),
        (
            Spec::new("themes").describe("list themes, applying the selected one on enter"),
            Handler::edit(Themes),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::testing::{ex, setup};
    use crate::session::Core;
    use crate::state::VimMode;

    // test_vim_cmdline.py, the :set forms

    #[test]
    fn set_forms() {
        let (mut core, registry) = setup(1);
        let flash = |core: &Core| core.editor.flash.clone().unwrap_or_default();
        ex(&mut core, &registry, "set scrolloff=3");
        assert_eq!(
            (core.editor.settings.scrolloff, flash(&core).as_str()),
            (3, "scrolloff=3")
        );
        ex(&mut core, &registry, "set scrolloff 4");
        assert_eq!(core.editor.settings.scrolloff, 4);
        ex(&mut core, &registry, "set scrolloff&");
        assert_eq!(
            core.editor.settings.scrolloff,
            Settings::default().scrolloff
        );
        let flag = iter_setting_names()
            .find(|name| is_bool_setting(name) == Ok(true) && !needs_restart(name).unwrap())
            .unwrap();
        let value = |core: &Core| core.editor.settings.get_by_name(flag).unwrap();
        ex(&mut core, &registry, &format!("set no{flag}"));
        assert_eq!(value(&core), Value::Bool(false));
        ex(&mut core, &registry, &format!("set {flag}"));
        assert_eq!(value(&core), Value::Bool(true));
        ex(&mut core, &registry, &format!("set inv{flag}"));
        assert_eq!(value(&core), Value::Bool(false));
        ex(&mut core, &registry, &format!("set {flag}!"));
        assert_eq!(value(&core), Value::Bool(true));
        ex(&mut core, &registry, &format!("set {flag}?"));
        assert_eq!(flash(&core), format!("{flag}=True"));
        ex(&mut core, &registry, "set scrolloff!");
        assert_eq!(flash(&core), "Not an on/off setting: scrolloff");
        ex(&mut core, &registry, "set nosuch=1");
        assert_eq!(flash(&core), "Unknown setting: nosuch");
    }

    #[test]
    fn unset_resets_and_checks_its_word() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "set scrolloff=9");
        ex(&mut core, &registry, "unset scrolloff");
        assert_eq!(
            core.editor.settings.scrolloff,
            Settings::default().scrolloff
        );
        let cases = [
            ("unset", "Usage: unset <setting>"),
            ("unset nosuch", "Unknown setting: nosuch"),
        ];
        for (line, message) in cases {
            ex(&mut core, &registry, line);
            assert_eq!(core.editor.flash.as_deref(), Some(message), "{line}");
        }
    }

    // test_theme_commands.py

    #[test]
    fn themes_lists_the_bundled_ones_marking_the_current() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "themes");
        let overlay = core.editor.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Themes");
        assert_eq!(overlay.rows, ["* dark", "  light"]);
        assert_eq!(core.editor.mode, VimMode::Overlay);
    }

    #[test]
    fn set_alone_lists_changed_settings() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "set");
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("No settings changed from their defaults")
        );
        ex(&mut core, &registry, "set scrolloff=7");
        ex(&mut core, &registry, "set");
        let overlay = core.editor.overlay.clone().unwrap();
        assert_eq!(
            (overlay.title.as_str(), overlay.rows.as_slice()),
            ("Changed settings", ["scrolloff=7".to_owned()].as_slice())
        );
        assert_eq!(core.editor.mode, VimMode::Overlay);
        ex(&mut core, &registry, "set all");
        assert!(core.editor.overlay.as_ref().unwrap().rows.len() > 10);
    }
}
