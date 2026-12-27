//! Port of bubblesub2/config.py (and `view_memory.view_dir`): where the
//! editor keeps its files.
//!
//! All path logic is here. A [`Paths`] is a value: nothing reads the
//! environment after [`Paths::discover`], so a test points everything at a
//! temp dir with [`Paths::under`], and the same value goes to every module
//! that touches disk.
//!
//! Differences from Python: on Windows the config dir is under
//! `%APPDATA%` and the state dir under `%LOCALAPPDATA%` (found with the
//! `directories` crate), not `~/.config` and `~/.local/state`; elsewhere
//! the XDG rules are Python's, macOS included (`~/.config/bubblesub2`, so
//! an existing config loads). A theme name that is not a plain file name
//! has no user theme path, rather than reaching outside the themes dir.

use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use directories::BaseDirs;

const APP_DIR: &str = "bubblesub2";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    config: PathBuf,
    state: PathBuf,
    cache: PathBuf,
}

impl Paths {
    /// The paths of this machine and user: the XDG ones, or Windows'
    /// known folders. None when the user has no home directory.
    pub fn discover() -> Option<Self> {
        let base = BaseDirs::new()?;
        if cfg!(windows) {
            return Some(Self {
                config: base.config_dir().join(APP_DIR),
                state: base.data_local_dir().join(APP_DIR),
                cache: base.cache_dir().join(APP_DIR),
            });
        }
        let var = |name| std::env::var_os(name).map(PathBuf::from);
        Some(Self::from_xdg(
            var("XDG_CONFIG_HOME").as_deref(),
            var("XDG_STATE_HOME").as_deref(),
            var("XDG_CACHE_HOME").as_deref(),
            base.home_dir(),
        ))
    }

    /// `$XDG_CONFIG_HOME/bubblesub2` (`~/.config/bubblesub2` when it is
    /// unset or empty), `$XDG_STATE_HOME/bubblesub2` (`~/.local/state`)
    /// and `$XDG_CACHE_HOME/bubblesub2` (`~/.cache`).
    pub fn from_xdg(
        xdg_config: Option<&Path>,
        xdg_state: Option<&Path>,
        xdg_cache: Option<&Path>,
        home: &Path,
    ) -> Self {
        let set = |dir: Option<&Path>| dir.filter(|d| !d.as_os_str().is_empty()).map(PathBuf::from);
        Self {
            config: set(xdg_config)
                .unwrap_or_else(|| home.join(".config"))
                .join(APP_DIR),
            state: set(xdg_state)
                .unwrap_or_else(|| home.join(".local").join("state"))
                .join(APP_DIR),
            cache: set(xdg_cache)
                .unwrap_or_else(|| home.join(".cache"))
                .join(APP_DIR),
        }
    }

    /// Everything under `root`, for tests.
    pub fn under(root: &Path) -> Self {
        Self {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config
    }

    /// Where derived media data (spectrogram and video band bins) is
    /// cached; bubblesub2 keeps its caches here too, so both editors
    /// share them.
    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config.join("settings.txt")
    }

    pub fn history_path(&self) -> PathBuf {
        self.config.join("history.json")
    }

    pub fn usage_log_path(&self) -> PathBuf {
        self.config.join("usage.jsonl")
    }

    pub fn bindings_path(&self) -> PathBuf {
        self.config.join("bindings.txt")
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.config.join("plugins")
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.config.join("themes")
    }

    /// The user's overlay for theme `name`; None unless `name` is one
    /// plain file name.
    pub fn user_theme_path(&self, name: &str) -> Option<PathBuf> {
        let mut parts = Path::new(name).components();
        let plain = matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none();
        plain.then(|| self.themes_dir().join(format!("{name}.txt")))
    }

    pub fn spelling_dir(&self) -> PathBuf {
        self.config.join("spelling")
    }

    /// The global word list for a base language code (`pl`, `en`).
    pub fn spelling_words_path(&self, lang: &str) -> PathBuf {
        self.spelling_dir().join(format!("{lang}.txt"))
    }

    /// Where `view_memory` keeps what each file's grid showed.
    pub fn view_dir(&self) -> PathBuf {
        self.state.join("views")
    }

    /// Where `recovery` keeps the copies of documents with unsaved changes.
    pub fn recovery_dir(&self) -> PathBuf {
        self.state.join("recovery")
    }
}

/// `os.path.abspath`: absolute, with `.`, `..` and repeated separators
/// folded away lexically (symlinks are not looked at).
pub fn abspath(path: &Path) -> PathBuf {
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

/// Writes `data` to `path` (making its directory) so that a reader sees
/// the old file or the new one, never half of it: the data goes to a
/// temp file beside it, which then replaces it.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let temporary = tempfile_beside(path);
    let result = fs::File::create(&temporary)
        .and_then(|mut file| file.write_all(data))
        .and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn tempfile_beside(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/someone";

    #[test]
    fn config_dir_respects_xdg_config_home() {
        let paths = Paths::from_xdg(
            Some(Path::new("/tmp/fake-xdg-config")),
            None,
            None,
            Path::new(HOME),
        );
        assert_eq!(
            paths.config_dir(),
            Path::new("/tmp/fake-xdg-config/bubblesub2")
        );
    }

    #[test]
    fn config_dir_falls_back_to_home_config() {
        for unset in [None, Some(Path::new(""))] {
            let paths = Paths::from_xdg(unset, None, None, Path::new(HOME));
            assert_eq!(
                paths.config_dir(),
                Path::new("/home/someone/.config/bubblesub2")
            );
        }
    }

    #[test]
    fn settings_path_is_inside_config_dir() {
        let paths = Paths::from_xdg(
            Some(Path::new("/tmp/fake-xdg-config")),
            None,
            None,
            Path::new(HOME),
        );
        assert_eq!(
            paths.settings_path(),
            paths.config_dir().join("settings.txt")
        );
    }

    #[test]
    fn cache_dir_follows_xdg_cache_home() {
        let set = Paths::from_xdg(None, None, Some(Path::new("/var/cache")), Path::new(HOME));
        assert_eq!(set.cache_dir(), Path::new("/var/cache/bubblesub2"));
        let unset = Paths::from_xdg(None, None, Some(Path::new("")), Path::new(HOME));
        assert_eq!(
            unset.cache_dir(),
            Path::new("/home/someone/.cache/bubblesub2")
        );
    }

    #[test]
    fn view_dir_follows_xdg_state_home() {
        let set = Paths::from_xdg(None, Some(Path::new("/var/state")), None, Path::new(HOME));
        assert_eq!(set.view_dir(), Path::new("/var/state/bubblesub2/views"));
        let unset = Paths::from_xdg(None, None, None, Path::new(HOME));
        assert_eq!(
            unset.view_dir(),
            Path::new("/home/someone/.local/state/bubblesub2/views")
        );
    }

    #[test]
    fn the_other_files_sit_where_python_puts_them() {
        let paths = Paths::under(Path::new("/r"));
        let config = Path::new("/r/config");
        assert_eq!(paths.history_path(), config.join("history.json"));
        assert_eq!(paths.usage_log_path(), config.join("usage.jsonl"));
        assert_eq!(paths.bindings_path(), config.join("bindings.txt"));
        assert_eq!(paths.plugins_dir(), config.join("plugins"));
        assert_eq!(
            paths.spelling_words_path("pl"),
            config.join("spelling/pl.txt")
        );
    }

    #[test]
    fn a_theme_name_cannot_leave_the_themes_dir() {
        let paths = Paths::under(Path::new("/r"));
        assert_eq!(
            paths.user_theme_path("dark"),
            Some(PathBuf::from("/r/config/themes/dark.txt"))
        );
        for name in ["", "..", "../x", "a/b", "/etc/passwd", "."] {
            assert_eq!(paths.user_theme_path(name), None, "{name:?}");
        }
    }

    #[test]
    fn write_atomic_makes_the_directory_and_replaces_the_file() {
        let root = std::env::temp_dir().join(format!("moosub-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let path = root.join("a").join("b.txt");
        write_atomic(&path, b"one").expect("writes");
        write_atomic(&path, b"two").expect("replaces");
        assert_eq!(fs::read(&path).expect("reads"), b"two");
        let left = fs::read_dir(path.parent().expect("dir"))
            .expect("lists")
            .count();
        assert_eq!(left, 1, "no temp file stays");
        fs::remove_dir_all(&root).expect("cleans");
    }

    #[test]
    fn discover_finds_a_home_here() {
        assert!(Paths::discover().is_some());
    }
}
