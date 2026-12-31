//! Which moosub this is and getting a newer one (see [`crate::update`]).

use crate::cmd::ArgError;
use crate::cmd::{Argv, CommandError, CommandResult, ParseArgs, Registry, Top, TopLevel, no_args};
use crate::update;

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Version>()?;
    registry.add::<Autoupdate>()?;
    Ok(())
}

/// `version`: flashes the build.
#[derive(Default)]
struct Version;

command!(
    Version,
    AsTopLevel,
    "version",
    "show which build of moosub this is"
);

impl ParseArgs for Version {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl TopLevel for Version {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        top.core.editor.flash(format!("moosub {}", update::build()));
        Ok(())
    }
}

/// `autoupdate`: installs the newest build in the background.
#[derive(Default)]
struct Autoupdate;

command!(
    Autoupdate,
    AsTopLevel,
    "autoupdate",
    "download and install the newest build of moosub"
);

impl ParseArgs for Autoupdate {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl TopLevel for Autoupdate {
    fn run(&self, top: Top<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let core = top.core;
        let cache_dir = core
            .paths
            .as_ref()
            .map(|paths| paths.cache_dir().to_path_buf());
        update::update_in_background(&mut core.editor, cache_dir.as_deref());
        Ok(())
    }
}
