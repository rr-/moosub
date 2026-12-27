//! Port of `bubblesub2/fonts.py` and `outlines.find_font`: the extra
//! fonts directory (the `fonts_dir` setting), and finding a font file by
//! family for [`outlines`](crate::outlines).
//!
//! Python keeps the directory in a module global that every renderer
//! reads; here it is passed to each one ([`FontBook::new`],
//! [`FontSetup::with_dir`](crate::libass::FontSetup::with_dir),
//! [`SubtitleRenderer::set_fonts_dir`](visub_core::media::subtitle_render::SubtitleRenderer::set_fonts_dir)).

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use skrifa::raw::tables::os2::SelectionFlags;
use skrifa::raw::{FileRef, TableProvider};
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider};

/// The directory a `fonts_dir` setting names (`~` expanded); `None` when
/// it's empty.
pub fn resolve(setting: &str) -> Option<PathBuf> {
    let setting = setting.trim();
    if setting.is_empty() {
        return None;
    }
    let home = || std::env::home_dir().filter(|home| !home.as_os_str().is_empty());
    if setting == "~" {
        return Some(home().unwrap_or_else(|| PathBuf::from("~")));
    }
    if let Some(rest) = setting.strip_prefix("~/")
        && let Some(home) = home()
    {
        return Some(home.join(rest));
    }
    Some(PathBuf::from(setting))
}

/// No font of the family asked for is in the fonts directory or
/// installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontNotFoundError(pub String);

impl fmt::Display for FontNotFoundError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Font not found: {}", self.0)
    }
}

impl std::error::Error for FontNotFoundError {}

/// A font file's bytes and which face of it (collections hold several).
#[derive(Debug, Clone)]
pub struct FontFile {
    pub data: Arc<[u8]>,
    pub index: u32,
}

impl FontFile {
    pub fn face(&self) -> FontRef<'_> {
        FontRef::from_index(&self.data, self.index).expect("checked when it was found")
    }

    /// Whether the face says it is bold and italic (OS/2 `fsSelection`),
    /// neither without that table.
    fn style(&self) -> (bool, bool) {
        self.face().os2().map_or((false, false), |os2| {
            let flags = os2.fs_selection();
            (
                flags.contains(SelectionFlags::BOLD),
                flags.contains(SelectionFlags::ITALIC),
            )
        })
    }
}

const FONT_SUFFIXES: [&str; 4] = ["ttf", "otf", "ttc", "otc"];

/// Whether `face` names `wanted` (already lowercased) as its family, full
/// name or typographic family.
fn has_family(face: &FontRef<'_>, wanted: &str) -> bool {
    [
        StringId::FAMILY_NAME,
        StringId::FULL_NAME,
        StringId::TYPOGRAPHIC_FAMILY_NAME,
    ]
    .into_iter()
    .flat_map(|id| face.localized_strings(id))
    .any(|name| name.to_string().to_lowercase() == wanted)
}

/// The faces of the font at `path` that are of family `wanted`.
fn faces_of(path: &Path, wanted: &str) -> Vec<FontFile> {
    let Ok(data) = fs::read(path) else {
        return Vec::new();
    };
    let data: Arc<[u8]> = Arc::from(data);
    let count = match FileRef::new(&data) {
        Ok(FileRef::Collection(collection)) => collection.len(),
        Ok(FileRef::Font(_)) => 1,
        Err(_) => 0,
    };
    (0..count)
        .filter(|&index| {
            FontRef::from_index(&data, index).is_ok_and(|face| has_family(&face, wanted))
        })
        .map(|index| FontFile {
            data: Arc::clone(&data),
            index,
        })
        .collect()
}

fn font_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            font_files(&path, out);
        } else if path
            .extension()
            .and_then(|suffix| suffix.to_str())
            .is_some_and(|suffix| FONT_SUFFIXES.contains(&suffix.to_ascii_lowercase().as_str()))
        {
            out.push(path);
        }
    }
}

/// What finds a font file when the directory has none: fontconfig's
/// `fc-match` in practice, a stand-in in tests.
pub type FontMatcher = fn(&str, bool, bool) -> Option<PathBuf>;

/// The file `fc-match` gives for `family` in the style asked for; it
/// always answers, with a stand-in when the family isn't installed.
pub fn fc_match(family: &str, bold: bool, italic: bool) -> Option<PathBuf> {
    let style = match (bold, italic) {
        (false, false) => String::new(),
        (true, false) => ":bold".to_owned(),
        (false, true) => ":italic".to_owned(),
        (true, true) => ":bold:italic".to_owned(),
    };
    let output = Command::new("fc-match")
        .args(["-f", "%{file}", &format!("{family}{style}")])
        .output()
        .ok()?;
    let path = String::from_utf8(output.stdout).ok()?;
    (output.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
}

/// Finds fonts by family, in the fonts directory first, then through
/// fontconfig, remembering what it found.
#[derive(Debug)]
pub struct FontBook {
    dir: Option<PathBuf>,
    matcher: FontMatcher,
    found: HashMap<(String, bool, bool), FontFile>,
}

impl FontBook {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self::with_matcher(dir, fc_match)
    }

    pub fn with_matcher(dir: Option<PathBuf>, matcher: FontMatcher) -> Self {
        Self {
            dir,
            matcher,
            found: HashMap::new(),
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// The font for `family`, the face matching `bold` and `italic` if
    /// there is one, else the first of the family.
    pub fn find(
        &mut self,
        family: &str,
        bold: bool,
        italic: bool,
    ) -> Result<&FontFile, FontNotFoundError> {
        let key = (family.to_owned(), bold, italic);
        if !self.found.contains_key(&key) {
            let font = self.search(family, bold, italic)?;
            self.found.insert(key.clone(), font);
        }
        Ok(&self.found[&key])
    }

    fn search(
        &self,
        family: &str,
        bold: bool,
        italic: bool,
    ) -> Result<FontFile, FontNotFoundError> {
        let wanted = family.to_lowercase();
        let mut found = Vec::new();
        if let Some(dir) = &self.dir {
            let mut paths = Vec::new();
            font_files(dir, &mut paths);
            paths.sort();
            for path in paths {
                found.extend(faces_of(&path, &wanted));
            }
        }
        if found.is_empty() {
            let path = (self.matcher)(family, bold, italic)
                .ok_or_else(|| FontNotFoundError(family.to_owned()))?;
            // the matcher answers every family: drawing its stand-in in
            // the family's place would bake the wrong font
            found = faces_of(&path, &wanted);
            if found.is_empty() {
                let dir = self.dir.as_ref().map_or_else(
                    || "no fonts dir".to_owned(),
                    |dir| dir.display().to_string(),
                );
                return Err(FontNotFoundError(format!(
                    "{family} (not in {dir}, nor installed)"
                )));
            }
        }
        let styled = found.iter().position(|font| font.style() == (bold, italic));
        Ok(found.swap_remove(styled.unwrap_or(0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_expands_home_and_treats_empty_as_none() {
        assert_eq!(resolve(""), None);
        assert_eq!(resolve("  "), None);
        let home = std::env::home_dir().unwrap();
        assert_eq!(resolve("~/fonts"), Some(home.join("fonts")));
        assert_eq!(resolve(" /srv/fonts "), Some(PathBuf::from("/srv/fonts")));
    }

    #[test]
    fn a_family_the_matcher_does_not_find_is_said() {
        let mut book = FontBook::with_matcher(None, |_, _, _| None);
        let error = book
            .find("No Such Font Anywhere", false, false)
            .unwrap_err();
        assert_eq!(error.to_string(), "Font not found: No Such Font Anywhere");
    }
}
