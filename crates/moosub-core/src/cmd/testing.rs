//! Helpers the command modules' tests share.

use crate::session::Core;

use std::borrow::Cow;

use crate::cmd::{
    ArgError, Argv, AsEdit, AsMotion, Command, CommandError, CommandResult, Cx, Edit, Motion,
    MotionCx, ParseArgs, Registry, StaticSpec,
};
use crate::document::Document;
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

/// What `relative` (Lua too) does, for the tests of the input machinery
/// and the bindings: N lines down, up when negative, times the count.
/// The real one is tested in `moosub-lua`.
#[derive(Default)]
struct RelativeStandIn;

impl Command for RelativeStandIn {
    const SPEC: StaticSpec = StaticSpec::named("relative")
        .about("stand-in for the Lua one")
        .hidden();
    type Kind = AsMotion;
}

impl ParseArgs for RelativeStandIn {
    type Args<'a> = isize;

    fn parse(&self, argv: Argv<'_>) -> Result<isize, ArgError> {
        let word = argv
            .get(0)
            .ok_or(ArgError::Invalid("expected one number".into()))?;
        word.parse()
            .map_err(|_| ArgError::NotANumber(word.to_owned()))
    }
}

impl Motion for RelativeStandIn {
    fn target(
        &self,
        document: &Document,
        _: &mut MotionCx<'_>,
        count: Option<u32>,
        delta: isize,
    ) -> Option<usize> {
        let subs = &document.subs;
        if subs.count() == 0 {
            return None;
        }
        let count = isize::try_from(count.unwrap_or(1)).unwrap_or(isize::MAX);
        let current = subs.current_sub().unwrap_or(0);
        Some(subs.clamp_index(current.saturating_add_signed(delta.saturating_mul(count))))
    }
}

/// Registers the stand-ins for the commands that are Lua (`set`,
/// `relative`) in `registry`.
pub(crate) fn register_stand_ins(registry: &mut Registry) {
    registry.add::<SetStandIn>().unwrap();
    registry.add::<RelativeStandIn>().unwrap();
}

/// [`crate::testing::setup`], with the stand-in `set`.
pub(crate) fn setup(lines: usize) -> (Core, Registry) {
    let (core, mut registry) = crate::testing::setup(lines);
    register_stand_ins(&mut registry);
    (core, registry)
}

/// The active document's texts.
pub(crate) fn texts(core: &Core) -> Vec<String> {
    let subs = &core.documents.active().unwrap().document.subs;
    subs.iter().map(|line| line.text.clone()).collect()
}
