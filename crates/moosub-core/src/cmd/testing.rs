//! Helpers the command modules' tests share.

use crate::session::Core;

use std::borrow::Cow;

use crate::cmd::{
    ArgError, Argv, AsEdit, Command, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry,
    StaticSpec,
};
use crate::editor::{Editor, Overlay};
use crate::settings::{SettingsError, iter_setting_names};
pub(crate) use crate::testing::ex;

/// What `set` (Lua, so not in the built-in registry) does, for the tests
/// of what settings change: `set name=value`, `set name value`, and
/// `set all`, which lists every setting.
#[derive(Default)]
struct SetStandIn;

impl Command for SetStandIn {
    const SPEC: StaticSpec = StaticSpec::named("set").about("stand-in for the Lua one");
    type Kind = AsEdit;
}

impl ParseArgs for SetStandIn {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, ArgError> {
        Ok(argv)
    }

    fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
        std::iter::once("all")
            .chain(iter_setting_names())
            .map(Cow::Borrowed)
            .collect()
    }
}

impl Edit for SetStandIn {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, words: Argv<'_>) -> CommandResult {
        let editor = cx.editor_mut();
        let failed = |error: SettingsError| CommandError::Failed(error.to_string());
        match (words.get(0), words.get(1)) {
            (Some("all"), None) => {
                let rows = iter_setting_names()
                    .filter_map(|name| editor.settings.format(name).ok())
                    .collect();
                editor.enter_overlay_mode(Overlay::new("All settings".to_owned(), rows));
            }
            (Some(name), Some(value)) => {
                editor.settings.set_by_name(name, value).map_err(failed)?;
            }
            (Some(word), None) => {
                let (name, value) = word.split_once('=').unwrap_or((word, ""));
                editor.settings.set_by_name(name, value).map_err(failed)?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// Registers the stand-in `set` in `registry`.
pub(crate) fn register_set(registry: &mut Registry) {
    registry.add::<SetStandIn>().unwrap();
}

/// [`crate::testing::setup`], with the stand-in `set`.
pub(crate) fn setup(lines: usize) -> (Core, Registry) {
    let (core, mut registry) = crate::testing::setup(lines);
    register_set(&mut registry);
    (core, registry)
}

/// The active document's texts.
pub(crate) fn texts(core: &Core) -> Vec<String> {
    let subs = &core.documents.active().unwrap().document.subs;
    subs.iter().map(|line| line.text.clone()).collect()
}
