//! Port of `bubblesub2/fonts.py` and `outlines.find_font`: the extra
//! fonts directory (the `fonts_dir` setting), and finding a font file by
//! family for [`outlines`](crate::outlines).
//!
//! Python keeps the directory in a module global that every renderer
//! reads; here it is passed to each one ([`FontBook::new`],
//! [`FontSetup::with_dir`](crate::libass::FontSetup::with_dir),
//! [`SubtitleRenderer::set_fonts_dir`](moosub_core::media::subtitle_render::SubtitleRenderer::set_fonts_dir)).

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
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

    /// Whether the face says it is bold and italic.
    fn style(&self) -> (bool, bool) {
        face_style(&self.face())
    }
}

/// Whether `face` says it is bold and italic (OS/2 `fsSelection`),
/// neither without that table.
fn face_style(face: &FontRef<'_>) -> (bool, bool) {
    face.os2().map_or((false, false), |os2| {
        let flags = os2.fs_selection();
        (
            flags.contains(SelectionFlags::BOLD),
            flags.contains(SelectionFlags::ITALIC),
        )
    })
}

/// One face of an installed font file, as the Windows family index
/// keeps it.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct FaceRecord {
    path: PathBuf,
    bold: bool,
    italic: bool,
}

/// The record that fits `bold` and `italic` best: the exact style, else
/// the one differing in the fewest respects (earliest path on a tie).
/// Windows keeps each style of a family in its own file, so this is what
/// fontconfig's style matching does for `fc_match` there.
#[cfg(any(windows, test))]
fn best_face(records: &[FaceRecord], bold: bool, italic: bool) -> Option<&FaceRecord> {
    records
        .iter()
        .min_by_key(|record| u8::from(record.bold != bold) + u8::from(record.italic != italic))
}

/// Every family name of `face`, lowercased: family, full and typographic
/// names in all languages.
#[cfg(windows)]
fn lowercase_names(face: &FontRef<'_>) -> Vec<String> {
    [
        StringId::FAMILY_NAME,
        StringId::FULL_NAME,
        StringId::TYPOGRAPHIC_FAMILY_NAME,
    ]
    .into_iter()
    .flat_map(|id| face.localized_strings(id))
    .map(|name| name.to_string().to_lowercase())
    .collect()
}

/// Lowercased family name -> its faces, from one pass over the font
/// files under `dirs` (paths sorted, so ties resolve the same way each
/// run).
#[cfg(windows)]
fn index_families(dirs: &[PathBuf]) -> HashMap<String, Vec<FaceRecord>> {
    let mut paths = Vec::new();
    for dir in dirs {
        font_files(dir, &mut paths);
    }
    paths.sort();
    let mut index: HashMap<String, Vec<FaceRecord>> = HashMap::new();
    for path in paths {
        let Ok(data) = fs::read(&path) else {
            continue;
        };
        let count = match FileRef::new(&data) {
            Ok(FileRef::Collection(collection)) => collection.len(),
            Ok(FileRef::Font(_)) => 1,
            Err(_) => 0,
        };
        for face in (0..count).filter_map(|i| FontRef::from_index(&data, i).ok()) {
            let (bold, italic) = face_style(&face);
            let mut names = lowercase_names(&face);
            names.sort_unstable();
            names.dedup();
            for name in names {
                index.entry(name).or_default().push(FaceRecord {
                    path: path.clone(),
                    bold,
                    italic,
                });
            }
        }
    }
    index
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
/// `fc-match` (a scan of the system's font folders on Windows) in
/// practice, a stand-in in tests.
pub type FontMatcher = fn(&str, bool, bool) -> Option<PathBuf>;

/// The file `fc-match` gives for `family` in the style asked for; it
/// always answers, with a stand-in when the family isn't installed.
#[cfg(not(windows))]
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

/// Windows has no fontconfig: the file of the installed face of `family`
/// that fits the style best, `None` when no font has the family (unlike
/// `fc-match`, which always answers). The system's font folders are
/// indexed once, on the first lookup.
#[cfg(windows)]
pub fn fc_match(family: &str, bold: bool, italic: bool) -> Option<PathBuf> {
    static INDEX: std::sync::OnceLock<HashMap<String, Vec<FaceRecord>>> =
        std::sync::OnceLock::new();
    let index = INDEX.get_or_init(|| index_families(&system_font_dirs()));
    let records = index.get(&family.to_lowercase())?;
    best_face(records, bold, italic).map(|record| record.path.clone())
}

/// Where Windows keeps fonts: the system's, and the current user's.
#[cfg(windows)]
pub fn system_font_dirs() -> Vec<PathBuf> {
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    let windir = var("WINDIR").unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    let mut dirs = vec![windir.join("Fonts")];
    if let Some(local) = var("LOCALAPPDATA") {
        dirs.push(local.join("Microsoft").join("Windows").join("Fonts"));
    }
    dirs
}

/// The family names of every face in the font files under `dirs`
/// (name ID 1 and the typographic family), sorted, each once.
pub fn family_names(dirs: &[PathBuf]) -> Vec<String> {
    let mut paths = Vec::new();
    for dir in dirs {
        font_files(dir, &mut paths);
    }
    let mut names = Vec::new();
    for path in paths {
        let Ok(data) = fs::read(&path) else {
            continue;
        };
        let count = match FileRef::new(&data) {
            Ok(FileRef::Collection(collection)) => collection.len(),
            Ok(FileRef::Font(_)) => 1,
            Err(_) => 0,
        };
        for face in (0..count).filter_map(|index| FontRef::from_index(&data, index).ok()) {
            for id in [StringId::FAMILY_NAME, StringId::TYPOGRAPHIC_FAMILY_NAME] {
                names.extend(face.localized_strings(id).map(|name| name.to_string()));
            }
        }
    }
    names.sort_unstable();
    names.dedup();
    names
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

    fn record(name: &str, bold: bool, italic: bool) -> FaceRecord {
        FaceRecord {
            path: PathBuf::from(name),
            bold,
            italic,
        }
    }

    #[test]
    fn the_best_face_fits_the_style_asked_for() {
        let arial = [
            record("arial.ttf", false, false),
            record("arialbd.ttf", true, false),
            record("ariali.ttf", false, true),
            record("arialbi.ttf", true, true),
        ];
        for (bold, italic, file) in [
            (false, false, "arial.ttf"),
            (true, false, "arialbd.ttf"),
            (false, true, "ariali.ttf"),
            (true, true, "arialbi.ttf"),
        ] {
            let best = best_face(&arial, bold, italic).unwrap();
            assert_eq!(
                best.path,
                PathBuf::from(file),
                "bold {bold} italic {italic}"
            );
        }
    }

    #[test]
    fn a_missing_style_falls_back_to_the_nearest_face() {
        // no bold italic: either one beats the regular, earliest wins
        let family = [
            record("a.ttf", false, false),
            record("b.ttf", true, false),
            record("c.ttf", false, true),
        ];
        let best = best_face(&family, true, true).unwrap();
        assert_eq!(best.path, PathBuf::from("b.ttf"));
        let only_regular = [record("a.ttf", false, false)];
        let best = best_face(&only_regular, true, false).unwrap();
        assert_eq!(best.path, PathBuf::from("a.ttf"));
        assert_eq!(best_face(&[], false, false), None);
    }
}
