//! The command framework: port of bubblesub2/commands/registry.py and
//! base.py.

/// A command's place in its [`Registry`](crate::cmd): stable while the
/// registry lives, cheap to copy and to hold in pending input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CommandId(pub u32);
