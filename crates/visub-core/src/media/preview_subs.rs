//! Port of `bubblesub2/media/preview_subs.py`: the subtitles the video
//! shows, handed to the player as a file.
//!
//! mpv takes a track in as `memory://TEXT` about twice as slowly as from
//! a file, and a document with animated titles makes a track of
//! megabytes. So the track goes into a file of this process's own under
//! the cache root, rewritten for each change; the player reads it whole
//! when it adds the track, so one file is enough.
//!
//! The root is the caller's (Python's `script_cache.cache_root`, the
//! user's directory under the temporary one); nothing here reads the
//! environment.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// This process's preview track under a cache root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSubs {
    path: PathBuf,
}

impl PreviewSubs {
    /// `<cache_root>/preview/<pid>.ass`.
    pub fn new(cache_root: &Path) -> Self {
        Self {
            path: cache_root
                .join("preview")
                .join(format!("{}.ass", std::process::id())),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What to add as the track for `ass_text`: a file holding it, or,
    /// where no private file can be written, the text itself as a
    /// `memory://` URL.
    pub fn subtitles_url(&self, ass_text: &str) -> String {
        if let Some(dir) = self.path.parent()
            && private_dir(dir).is_ok()
            && fs::write(&self.path, ass_text).is_ok()
        {
            return self.path.to_string_lossy().into_owned();
        }
        format!("memory://{ass_text}")
    }

    /// Remove this process's file, once the video is gone.
    pub fn forget(&self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Make `dir` and its parent, private to the user, unless they exist; an
/// error unless both are real directories closed to others. (Python also
/// checks the owner; a directory of someone else's that is closed to
/// others can't be written to either, so the write fails instead.)
fn private_dir(dir: &Path) -> io::Result<()> {
    let parent = dir.parent().unwrap_or(dir);
    for each in [parent, dir] {
        make_private(each)?;
        let info = fs::symlink_metadata(each)?;
        if !info.is_dir() || open_to_others(&info) {
            return Err(io::Error::other(format!(
                "{} isn't private",
                each.display()
            )));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn make_private(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    match fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)
    {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}

#[cfg(not(unix))]
fn make_private(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_to_others(info: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    info.permissions().mode() & 0o077 != 0
}

#[cfg(not(unix))]
fn open_to_others(_info: &fs::Metadata) -> bool {
    // the per-user temporary directory is the user's own
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn the_track_goes_into_a_private_file() {
        let dir = TempDir::new();
        let preview = PreviewSubs::new(&dir.path().join("cache"));
        let url = preview.subtitles_url("[Script Info]\n");
        let path = Path::new(&url);
        assert_eq!(fs::read_to_string(path).unwrap(), "[Script Info]\n");
        assert_eq!(
            path.file_name().unwrap().to_str(),
            Some(format!("{}.ass", std::process::id()).as_str())
        );
        #[cfg(unix)]
        assert!(!open_to_others(
            &fs::metadata(path.parent().unwrap()).unwrap()
        ));
        preview.forget();
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn without_a_private_directory_the_text_goes_as_memory() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new();
        let shared = dir.path().join("cache").join("preview");
        fs::create_dir_all(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
        let preview = PreviewSubs::new(&dir.path().join("cache"));
        assert_eq!(
            preview.subtitles_url("[Script Info]\n"),
            "memory://[Script Info]\n"
        );
    }
}
