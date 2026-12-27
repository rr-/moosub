//! `moosub-export`: a document's languages as `.ass` files, without the
//! editor: port of `bubblesub2/export.py`, for release tools to bake a
//! document in. See [`cli`] for the command line and `docs/EXPORT.md` for
//! its contract.
//!
//! It writes what the editor's `:export` writes (the same dump, scripts
//! and autobreak, see [`host`] and [`measure`]), with the user's settings.
//! Unlike the editor it fails rather than write a line as it is.

pub mod cli;
pub mod host;
pub mod measure;
