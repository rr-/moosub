//! Helpers the command modules' tests share.

use crate::session::Core;

pub(crate) use crate::testing::{ex, setup};

/// The active document's texts.
pub(crate) fn texts(core: &Core) -> Vec<String> {
    let subs = &core.documents.active().unwrap().document.subs;
    subs.iter().map(|line| line.text.clone()).collect()
}

// test_undo_commands.py
