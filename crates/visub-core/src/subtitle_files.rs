//! Port of `bubblesub2/subtitle_files.py`: opening and saving subtitle
//! files by kind, ASS or bsub's own multilingual .bsub.
//!
//! No file I/O of its own beyond [`load_subtitles`] and
//! [`save_subtitles`]; [`parse_subtitles`] and [`write_subtitles`] work on
//! bytes and a `fmt::Write`.

use std::fmt::{self, Write};
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;

use crate::ass::{DumpError, DumpOptions, ParseError, parse_ass, write_ass};
use crate::bsub_format::{BsubError, is_bsub_path, parse_bsub, write_bsub, write_bsub_single};
use crate::document::Document;
use crate::includes::IncludeCache;

#[derive(Debug)]
pub enum SaveError {
    Dump(DumpError),
    Bsub(BsubError),
    /// A multilingual document can't be saved as ASS, only exported a
    /// language at a time.
    SeveralLanguages,
    Io(io::Error),
}

impl fmt::Display for SaveError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dump(error) => write!(out, "{error}"),
            Self::Bsub(error) => write!(out, "{error}"),
            Self::SeveralLanguages => out.write_str("it has several languages: :export one to ASS"),
            Self::Io(error) => write!(out, "{error}"),
        }
    }
}

impl std::error::Error for SaveError {}

pub fn load_subtitles(path: &Path) -> Result<Document, ParseError> {
    let data = fs::read(path).map_err(|e| ParseError(format!("{}: {e}", path.display())))?;
    parse_subtitles(&data, &path.to_string_lossy())
}

/// The document in `data`, a file's bytes, read as the kind of file
/// `path` names.
pub fn parse_subtitles(data: &[u8], path: &str) -> Result<Document, ParseError> {
    let text = std::str::from_utf8(data).map_err(|e| ParseError(format!("not UTF-8: {e}")))?;
    if is_bsub_path(path) {
        parse_bsub(text, Some(path))
    } else {
        parse_ass(text, Some(path))
    }
}

/// Whether saving `document` to `path` makes a multilingual copy of it.
pub fn converts(document: &Document, path: &str) -> bool {
    is_bsub_path(path) && document.view.is_none()
}

/// `document` as the text [`save_subtitles`] writes to `path`. A
/// single-language document written as .bsub is written as a
/// multilingual one (see `write_bsub_single`), leaving it be.
pub fn write_subtitles(
    out: &mut impl Write,
    document: &Document,
    path: &str,
    includes: &mut IncludeCache,
    options: DumpOptions<'_>,
) -> Result<(), SaveError> {
    if is_bsub_path(path) {
        if document.view.is_none() {
            return write_bsub_single(out, document).map_err(SaveError::Bsub);
        }
        return write_bsub(out, document).map_err(SaveError::Bsub);
    }
    if document.view.is_some() {
        return Err(SaveError::SeveralLanguages);
    }
    write_ass(out, document, includes, options).map_err(SaveError::Dump)
}

/// Saves `document` to `path`, as .bsub or ASS by its name, and returns
/// the bytes written.
pub fn save_subtitles(
    document: &Document,
    path: &Path,
    includes: &mut IncludeCache,
    options: DumpOptions<'_>,
) -> Result<Arc<[u8]>, SaveError> {
    let mut text = String::new();
    write_subtitles(
        &mut text,
        document,
        &path.to_string_lossy(),
        includes,
        options,
    )?;
    fs::write(path, &text).map_err(SaveError::Io)?;
    Ok(Arc::from(text.into_bytes()))
}
