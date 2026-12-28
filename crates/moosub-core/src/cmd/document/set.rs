//! `:themes` and `:theme` (`:set` and `:unset` are Lua, in
//! `commands/settings.lua`).
//!
//! Differences from Python: the lists go to [`Editor::modal`] as plain
//! rows; `<enter>` in `:themes` runs `:theme` with the selected row's
//! name.

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::editor::Overlay;
use crate::settings::SettingsError;
use crate::theme::theme_names;

#[expect(
    clippy::needless_pass_by_value,
    reason = "used as `map_err(failed)`, which passes the error by value"
)]
fn failed(error: SettingsError) -> CommandError {
    CommandError::Failed(error.to_string())
}

/// `:themes`: the bundled themes, the current one marked.
#[derive(Default)]
pub(super) struct Themes;

command!(
    Themes,
    AsEdit,
    "themes",
    "list themes, applying the selected one on enter"
);

no_args!(Themes);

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
#[derive(Default)]
pub(super) struct Theme;

command!(Theme, AsEdit, "theme", "show or change the active theme");

impl ParseArgs for Theme {
    type Args<'a> = Option<&'a str>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Option<&'a str>, ArgError> {
        match (argv.get(0), argv.len()) {
            (name, 0 | 1) => Ok(name),
            _ => Err(ArgError::Invalid("Usage: theme <name>".to_owned())),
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
            .modal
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
    registry.add::<Theme>()?;
    registry.add::<Themes>()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::cmd::testing::{ex, setup};
    use crate::state::VimMode;

    #[test]
    fn themes_lists_the_bundled_ones_marking_the_current() {
        let (mut core, registry) = setup(1);
        ex(&mut core, &registry, "themes");
        let overlay = core.editor.modal.overlay.clone().unwrap();
        assert_eq!(overlay.title, "Themes");
        assert_eq!(overlay.rows, ["* dark", "  light"]);
        assert_eq!(core.editor.modal.mode, VimMode::Overlay);
    }
}
