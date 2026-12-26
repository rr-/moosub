//! Port of `bubblesub2/view_memory.py`: what a multilingual document's grid
//! showed when it was last open (the language edited, the side column and
//! the columns), kept per file under the state dir so a restart brings
//! them back without writing the file itself for what isn't an edit.
//!
//! A file saved after the view changed holds the same view in its header,
//! and one changed by other means after it holds what was put there: a
//! remembered view is used only when it is newer than the file.
//!
//! The file of a view is `<views dir>/<first 16 hex digits of the SHA-1 of
//! the document's absolute path>.json` holding `{"path", "editing",
//! "side", "columns"}`, as bubblesub2 writes it. Differences from Python:
//! [`remember`] returns its IO error rather than logging "cannot remember
//! the view" (the caller decides), and the JSON isn't ASCII-escaped.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use crate::config::{Paths, write_atomic};
use crate::document::Document;
use crate::document::languages::{ALL_COLUMNS, NOTE, apply_view};

/// `os.path.abspath`: absolute, with `.`, `..` and repeated separators
/// folded away lexically (symlinks are not looked at).
fn abspath(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path));
    let mut folded = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                if matches!(folded.components().next_back(), Some(Component::Normal(_))) {
                    folded.pop();
                }
            }
            Component::CurDir => {}
            other => folded.push(other),
        }
    }
    folded
}

fn path_for(paths: &Paths, source_path: &Path) -> (PathBuf, PathBuf) {
    let absolute = abspath(source_path);
    let digest = Sha1::digest(absolute.as_os_str().as_encoded_bytes());
    let name: String = digest[..8]
        .iter()
        .fold(String::with_capacity(16), |mut name, byte| {
            let _ = write!(name, "{byte:02x}");
            name
        });
    (paths.view_dir().join(format!("{name}.json")), absolute)
}

/// Keeps `document`'s view for the next time its file is opened.
pub fn remember(document: &Document, paths: &Paths) -> io::Result<()> {
    let (Some(view), Some(source_path)) = (&document.view, &document.source_path) else {
        return Ok(());
    };
    if source_path.as_os_str().is_empty() {
        return Ok(());
    }
    let (target, absolute) = path_for(paths, source_path);
    let (editing, side) = view.as_ref();
    let state = json!({
        "path": absolute.to_string_lossy(),
        "editing": editing,
        "side": side,
        "columns": document.columns,
    });
    write_atomic(&target, state.to_string().as_bytes())
}

/// Shows `document` as it was when last open, if that's newer than its
/// file; anything no longer valid (a language since removed) is left as
/// the file has it.
pub fn restore(document: &mut Document, paths: &Paths) {
    let (Some(_), Some(source_path)) = (&document.view, &document.source_path) else {
        return;
    };
    if source_path.as_os_str().is_empty() {
        return;
    }
    let (path, _) = path_for(paths, source_path);
    let remembered = fs::metadata(&path).and_then(|meta| meta.modified());
    let saved = fs::metadata(source_path).and_then(|meta| meta.modified());
    let (Ok(remembered), Ok(saved)) = (remembered, saved) else {
        return;
    };
    if remembered <= saved {
        return;
    }
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let Ok(Value::Object(state)) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    let language = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    let (Some(editing), Some(side)) = (language(state.get("editing")), language(state.get("side")))
    else {
        return;
    };
    let languages = &document.languages;
    if !languages.contains(&editing) || side == editing {
        return;
    }
    if side != NOTE && !languages.contains(&side) {
        return;
    }
    let columns = match state.get("columns") {
        None | Some(Value::Null) => None,
        Some(Value::Array(keys)) => {
            let listed: Option<Vec<String>> = keys
                .iter()
                .map(|key| {
                    key.as_str()
                        .filter(|key| {
                            *key == NOTE
                                || *key == ALL_COLUMNS
                                || languages.contains(&(*key).to_owned())
                        })
                        .map(str::to_owned)
                })
                .collect();
            match listed {
                Some(listed) => Some(listed),
                None => return,
            }
        }
        Some(_) => return,
    };
    document.columns = columns;
    apply_view(document, Arc::new((editing, side)));
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::subtitle_files::load_subtitles;
    use crate::test_support::TempDir;

    const BSUB: &str = "[Script Info]\nLanguages: ja, pl, en\nEditing: en\nSide Column: ja\n\n\
        [Events]\n\n0:00:01.000 0:00:02.000 Default\n  ja: マコ\n  pl: Mako po polsku\n  en: Mako in English\n";

    fn set_mtime(path: &Path, at: SystemTime) {
        fs::File::options()
            .write(true)
            .open(path)
            .expect("opens")
            .set_modified(at)
            .expect("sets the mtime");
    }

    fn file(dir: &TempDir) -> PathBuf {
        let path = dir.path().join("01.bsub");
        fs::write(&path, BSUB).expect("writes");
        set_mtime(&path, UNIX_EPOCH + Duration::from_secs(1_000_000));
        path
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "builds the Option the view field holds"
    )]
    fn view(editing: &str, side: &str) -> Option<Arc<(String, String)>> {
        Some(Arc::new((editing.to_owned(), side.to_owned())))
    }

    fn strings(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| (*key).to_owned()).collect()
    }

    #[test]
    fn a_remembered_view_comes_back_when_the_file_is_opened() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let path = file(&dir);
        let mut document = load_subtitles(&path).expect("loads");
        document.columns = Some(strings(&["pl", "ja"]));
        document.view = view("en", "pl");
        remember(&document, &paths).expect("remembers");

        let mut again = load_subtitles(&path).expect("loads");
        restore(&mut again, &paths);

        assert_eq!(again.columns, Some(strings(&["pl", "ja"])));
        assert_eq!(again.view, view("en", "pl"));
        assert_eq!(again.subs.lines[0].note, "Mako po polsku");
    }

    #[test]
    fn a_file_changed_since_keeps_its_own_view() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let path = file(&dir);
        let mut document = load_subtitles(&path).expect("loads");
        document.view = view("pl", NOTE);
        remember(&document, &paths).expect("remembers");
        // after the view was remembered
        set_mtime(&path, SystemTime::now() + Duration::from_secs(60));

        let mut again = load_subtitles(&path).expect("loads");
        restore(&mut again, &paths);

        assert_eq!(again.view, view("en", "ja"));
        assert_eq!(again.columns, None);
    }

    #[test]
    fn a_view_of_a_language_since_removed_is_left_alone() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let path = file(&dir);
        let mut document = load_subtitles(&path).expect("loads");
        document.languages.push("de".to_owned());
        document.view = view("de", "ja");
        remember(&document, &paths).expect("remembers");

        let mut again = load_subtitles(&path).expect("loads");
        restore(&mut again, &paths);

        assert_eq!(again.view, view("en", "ja"));
    }

    #[test]
    fn a_remembered_view_that_does_not_validate_is_ignored() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let path = file(&dir);
        let document = load_subtitles(&path).expect("loads");
        let (memory, _) = path_for(&paths, &path);
        for state in [
            r#"{"editing": "en", "side": "en", "columns": null}"#,
            r#"{"editing": "pl", "side": "fr", "columns": null}"#,
            r#"{"editing": "pl", "side": "ja", "columns": ["fr"]}"#,
            r#"{"editing": "pl", "side": "ja", "columns": [3]}"#,
            r#"{"editing": "pl", "side": "ja", "columns": "all"}"#,
            r#"{"editing": 4, "side": "ja"}"#,
            r"[1]",
            "not json",
        ] {
            write_atomic(&memory, state.as_bytes()).expect("writes");
            let mut again = load_subtitles(&path).expect("loads");
            restore(&mut again, &paths);
            assert_eq!(again.view, document.view, "{state}");
            assert_eq!(again.columns, None, "{state}");
        }
        write_atomic(
            &memory,
            br#"{"editing": "pl", "side": "note", "columns": ["all", "note"]}"#,
        )
        .expect("writes");
        let mut again = load_subtitles(&path).expect("loads");
        restore(&mut again, &paths);
        assert_eq!(again.view, view("pl", NOTE));
        assert_eq!(again.columns, Some(strings(&["all", "note"])));
    }

    #[cfg(unix)]
    #[test]
    fn paths_that_are_not_utf8_keep_their_own_files() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let paths = Paths::under(Path::new("/state"));
        let first = Path::new(OsStr::from_bytes(b"/subs/\xff.bsub"));
        let second = Path::new(OsStr::from_bytes(b"/subs/\xfe.bsub"));
        // as lossy text both would be "/subs/\u{fffd}.bsub"
        assert_ne!(path_for(&paths, first).0, path_for(&paths, second).0);
    }

    #[test]
    fn the_file_is_named_by_the_sha1_of_the_absolute_path() {
        let paths = Paths::under(Path::new("/state"));
        // echo -n /home/someone/subs/01.bsub | sha1sum | cut -c1-16
        let (path, absolute) = path_for(&paths, Path::new("/home/someone/./subs/x/../01.bsub"));
        assert_eq!(absolute, Path::new("/home/someone/subs/01.bsub"));
        assert_eq!(path.parent(), Some(paths.view_dir().as_path()));
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("name");
        assert_eq!(name.len(), 16 + ".json".len());
        assert_eq!(name, "274fc47e84960236.json");
    }

    #[test]
    fn what_is_written_is_what_bubblesub2_reads() {
        let dir = TempDir::new();
        let paths = Paths::under(dir.path());
        let path = file(&dir);
        let mut document = load_subtitles(&path).expect("loads");
        document.view = view("pl", "ja");
        remember(&document, &paths).expect("remembers");
        let (memory, absolute) = path_for(&paths, &path);
        let state: Value =
            serde_json::from_str(&fs::read_to_string(memory).expect("reads")).expect("json");
        assert_eq!(
            state,
            json!({"path": absolute.to_string_lossy(), "editing": "pl", "side": "ja", "columns": null})
        );
    }
}
