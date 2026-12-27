//! The built-in commands, registered from one module per group of
//! bubblesub2 command files (see [the mapping](crate::cmd)).

use crate::cmd::{
    CommandError, Registry, document, field, field_motion, file, grid, grid_motion, media,
    problems, scripts, style, timing,
};

/// Adds the built-in commands to `registry`.
pub fn register(registry: &mut Registry) -> Result<(), CommandError> {
    grid::register(registry)?;
    grid_motion::register(registry)?;
    field::register(registry)?;
    field_motion::register(registry)?;
    file::register(registry)?;
    timing::register(registry)?;
    style::register(registry)?;
    media::register(registry)?;
    scripts::register(registry)?;
    document::register(registry)?;
    problems::register(registry)
}
