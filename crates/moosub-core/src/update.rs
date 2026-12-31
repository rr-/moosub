//! Which build this is, and getting a newer one.
//!
//! Every push to main is built by CI and published as a GitHub release
//! tagged `r<N>`, `N` the count of commits up to it: a number that only
//! grows, which this build carries too (stamped by build.rs), so
//! "newer" is a comparison of two numbers. A release holds one archive
//! per platform ([`ARCHIVE`], a `.tar.xz` of the programs, flat) and
//! `SHA256SUMS`.
//!
//! Updating downloads the archive, checks its sum and puts each program
//! next to the running one. Linux renames the new file over the old,
//! which a running program survives; Windows will not replace a running
//! exe but lets it be renamed, so the old one moves aside to `.old`
//! first and [`clean_up`] deletes it on the next start. Run from the
//! Linux `AppImage` ([`APPIMAGE`], also in a release), the programs sit
//! on its read-only mount, so the update replaces the `AppImage` file
//! instead. Either way the new build runs from the next start on.
//!
//! The editor looks for a newer build at most once a day
//! ([`check_in_background`], when the `update_check` setting is on),
//! remembering when it last asked in the cache directory.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::editor::Editor;

/// The GitHub repository whose releases are the builds.
pub const REPOSITORY: &str = "rr-/moosub";

/// This platform's archive in a release.
pub const ARCHIVE: &str = if cfg!(windows) {
    "moosub-windows-x64.tar.xz"
} else {
    "moosub-linux-x64.tar.xz"
};

/// The `AppImage` in a release, which replaces the `AppImage` the editor
/// runs from.
pub const APPIMAGE: &str = "moosub-x86_64.AppImage";

/// The programs in the archive, put next to the running one.
pub const PROGRAMS: &[&str] = if cfg!(windows) {
    &["moosub.exe", "moosub-gui.exe"]
} else {
    &["moosub", "moosub-gui", "moosub-splash", "moosub-export"]
};

/// How long the editor waits between two looks for a newer build.
pub const CHECK_EVERY: Duration = Duration::from_hours(24);

/// The cache file holding when the editor last looked, in seconds since
/// the epoch.
const STAMP: &str = "update-check";

/// Where this build came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Build {
    /// Its release number, the count of commits up to it; None when it
    /// was not built from a git checkout.
    pub number: Option<u32>,
    /// The commit's short hash.
    pub commit: &'static str,
    /// The commit's date, `YYYY-MM-DD`.
    pub date: &'static str,
}

/// This build.
pub fn build() -> Build {
    Build {
        number: env!("MOOSUB_BUILD_NUMBER").parse().ok(),
        commit: env!("MOOSUB_BUILD_COMMIT"),
        date: env!("MOOSUB_BUILD_DATE"),
    }
}

impl fmt::Display for Build {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.number {
            Some(number) => write!(f, "r{number} ({}, {})", self.commit, self.date),
            None => write!(f, "{} (not built from git)", env!("CARGO_PKG_VERSION")),
        }
    }
}

/// A published build: its number and where its files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub number: u32,
    /// The download link of the file the update needs: [`ARCHIVE`] or
    /// [`APPIMAGE`].
    file: String,
    sums: String,
}

/// What an update replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// The programs in this folder, from [`ARCHIVE`].
    Programs(PathBuf),
    /// This `AppImage` file, by [`APPIMAGE`].
    AppImage(PathBuf),
}

impl Target {
    /// The running install: the `AppImage` `$APPIMAGE` names (its runtime
    /// sets it) when there is one, else the folder of the program.
    fn running() -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|why| format!("where am I: {why}"))?;
        Self::of(std::env::var_os("APPIMAGE").map(PathBuf::from), &exe)
    }

    fn of(appimage: Option<PathBuf>, exe: &Path) -> Result<Self, String> {
        if let Some(appimage) = appimage.filter(|path| path.is_file()) {
            return Ok(Self::AppImage(appimage));
        }
        let dir = exe
            .parent()
            .ok_or_else(|| format!("{} has no directory", exe.display()))?;
        if is_cargo_output(dir) {
            return Err(format!(
                "{} is cargo's output, not an install",
                dir.display()
            ));
        }
        Ok(Self::Programs(dir.to_path_buf()))
    }

    /// The file of a release it needs.
    fn file(&self) -> &'static str {
        match self {
            Self::Programs(_) => ARCHIVE,
            Self::AppImage(_) => APPIMAGE,
        }
    }
}

impl Release {
    /// Whether it is newer than `build`; any is newer than a build of
    /// unknown number.
    pub fn is_newer_than(&self, build: &Build) -> bool {
        build.number.is_none_or(|number| self.number > number)
    }
}

/// Reads GitHub's answer about a release: its `r<N>` tag and the
/// download links of `file` and `SHA256SUMS`.
fn parse_release(json: &str, file: &str) -> Result<Release, String> {
    let release: serde_json::Value =
        serde_json::from_str(json).map_err(|why| format!("GitHub's answer: {why}"))?;
    let tag = release["tag_name"].as_str().unwrap_or_default();
    let number = tag
        .strip_prefix('r')
        .and_then(|number| number.parse().ok())
        .ok_or_else(|| format!("the latest release's tag {tag:?} is not r<number>"))?;
    let link = |name: &str| {
        release["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|asset| asset["name"] == name)
            .and_then(|asset| asset["browser_download_url"].as_str())
            .map(str::to_owned)
            .ok_or_else(|| format!("release {tag} has no {name}"))
    };
    Ok(Release {
        number,
        file: link(file)?,
        sums: link("SHA256SUMS")?,
    })
}

/// The sum `SHA256SUMS` lists for `name`.
fn listed_sum<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let (sum, file) = line.split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name).then_some(sum)
    })
}

/// The newest published build, with the link of `file`.
fn latest(file: &str) -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    let json = net::get_text(&url)?;
    parse_release(&json, file)
}

/// Installs `release` over `target`; returns where it went.
fn install(release: &Release, target: &Target) -> Result<PathBuf, String> {
    let file = target.file();
    let sums = net::get_text(&release.sums)?;
    let sum = listed_sum(&sums, file)
        .ok_or_else(|| format!("SHA256SUMS has no {file}"))?
        .to_owned();
    let bytes = net::get_checked(&release.file, &sum)?;
    match target {
        Target::AppImage(path) => {
            let (Some(dir), Some(name)) =
                (path.parent(), path.file_name().and_then(|n| n.to_str()))
            else {
                return Err(format!("{} is not a file's path", path.display()));
            };
            replace(dir, name, &bytes).map_err(|why| format!("{}: {why}", path.display()))?;
            Ok(path.clone())
        }
        Target::Programs(dir) => {
            let tar = net::unxz(&bytes)?;
            let programs: Vec<(&str, &[u8])> = PROGRAMS
                .iter()
                .map(|name| {
                    net::tar_entry(&tar, name)
                        .map(|bytes| (*name, bytes))
                        .ok_or_else(|| format!("{name} is not in {ARCHIVE}"))
                })
                .collect::<Result<_, _>>()?;
            for (name, bytes) in programs {
                replace(dir, name, bytes)
                    .map_err(|why| format!("{}: {why}", dir.join(name).display()))?;
            }
            Ok(dir.clone())
        }
    }
}

/// Whether `dir` is where cargo builds to (`target/debug`, say): a
/// developer's build, which an update would clobber.
fn is_cargo_output(dir: &Path) -> bool {
    let profile = dir
        .file_name()
        .is_some_and(|name| name == "debug" || name == "release");
    profile
        && dir
            .ancestors()
            .any(|dir| dir.file_name().is_some_and(|name| name == "target"))
}

/// Puts `bytes` at `dir/name`, in place of the program there.
fn replace(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let target = dir.join(name);
    let new = dir.join(format!("{name}.new"));
    std::fs::write(&new, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))?;
    }
    // a running exe cannot be replaced on Windows, only renamed
    #[cfg(windows)]
    if target.exists() {
        let old = dir.join(format!("{name}.old"));
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&target, &old)?;
    }
    std::fs::rename(&new, &target)
}

/// Deletes the programs an update moved aside (Windows), now that they
/// no longer run.
pub fn clean_up() {
    if !cfg!(windows) {
        return;
    }
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return;
    };
    for name in PROGRAMS {
        let _ = std::fs::remove_file(dir.join(format!("{name}.old")));
    }
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Whether a day has passed since the editor last looked for a newer
/// build (or it never did).
pub fn due(cache_dir: &Path, now: SystemTime) -> bool {
    let last = std::fs::read_to_string(cache_dir.join(STAMP))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    last.is_none_or(|last| seconds(now).saturating_sub(last) >= CHECK_EVERY.as_secs())
}

/// Remembers that the editor looked at `now`.
pub fn mark_checked(cache_dir: &Path, now: SystemTime) {
    let stamp = cache_dir.join(STAMP);
    let written = std::fs::create_dir_all(cache_dir)
        .and_then(|()| std::fs::write(&stamp, seconds(now).to_string()));
    if let Err(why) = written {
        log::warn!("{}: {why}", stamp.display());
    }
}

/// Looks for a newer build on a thread of its own, if a day has passed
/// since the last look, and flashes when there is one.
pub fn check_in_background(editor: &Editor, cache_dir: &Path) {
    let now = SystemTime::now();
    if !editor.settings.update_check || !due(cache_dir, now) {
        return;
    }
    mark_checked(cache_dir, now);
    let poster = editor.services.jobs.poster();
    let spawned = std::thread::Builder::new()
        .name("update check".to_owned())
        .spawn(
            move || match latest(Target::running().map_or(ARCHIVE, |target| target.file())) {
                Ok(release) if release.is_newer_than(&build()) => poster.post(move |core| {
                    core.editor.flash(format!(
                        "moosub r{} is out (this is {}): :autoupdate gets it",
                        release.number,
                        build()
                    ));
                    Ok(())
                }),
                Ok(_) => {}
                Err(why) => log::info!("looking for a newer build: {why}"),
            },
        );
    if let Err(why) = spawned {
        log::warn!("starting the update check: {why}");
    }
}

/// `:autoupdate`: installs the newest build, if it is newer, on a thread
/// of its own, and flashes how it went.
pub fn update_in_background(editor: &mut Editor, cache_dir: Option<&Path>) {
    if let Some(cache_dir) = cache_dir {
        mark_checked(cache_dir, SystemTime::now());
    }
    let poster = editor.services.jobs.poster();
    let spawned = std::thread::Builder::new()
        .name("update".to_owned())
        .spawn(move || {
            let message = match Target::running()
                .and_then(|target| latest(target.file()).map(|release| (release, target)))
            {
                Ok((release, target)) if release.is_newer_than(&build()) => {
                    match install(&release, &target) {
                        Ok(path) => format!(
                            "Updated to r{} in {}: restart moosub to run it",
                            release.number,
                            path.display()
                        ),
                        Err(why) => format!("Cannot update to r{}: {why}", release.number),
                    }
                }
                Ok((release, _)) => format!(
                    "moosub {} is up to date (the newest is r{})",
                    build(),
                    release.number
                ),
                Err(why) => format!("Cannot update: {why}"),
            };
            poster.post(move |core| {
                core.editor.flash(message);
                Ok(())
            });
        });
    match spawned {
        Ok(_) => editor.flash("Looking for a newer moosub…"),
        Err(why) => editor.flash(format!("Cannot start the update: {why}")),
    }
}

#[cfg(feature = "update")]
mod net {
    use std::io::Read;
    use std::time::Duration;

    use sha2::{Digest, Sha256};

    use crate::fetch::agent;
    pub(super) use crate::fetch::tar_entry;
    use crate::scripting::hex_digest;

    /// The archives are tens of megabytes; past this something is wrong.
    const LIMIT: u64 = 512 << 20;

    pub(super) fn get_text(url: &str) -> Result<String, String> {
        agent(Duration::from_secs(60))
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .call()
            .and_then(|response| response.into_body().read_to_string())
            .map_err(|why| format!("{url}: {why}"))
    }

    /// The file at `url`, checked against `sum`.
    pub(super) fn get_checked(url: &str, sum: &str) -> Result<Vec<u8>, String> {
        let response = agent(Duration::from_secs(600))
            .get(url)
            .call()
            .map_err(|why| format!("{url}: {why}"))?;
        let mut bytes = Vec::new();
        response
            .into_body()
            .with_config()
            .limit(LIMIT)
            .reader()
            .read_to_end(&mut bytes)
            .map_err(|why| format!("{url}: {why}"))?;
        let digest = hex_digest(Sha256::digest(&bytes).as_slice());
        if !digest.eq_ignore_ascii_case(sum) {
            return Err(format!("the download's sha256 is {digest}, not {sum}"));
        }
        Ok(bytes)
    }

    /// A `.tar.xz` unpacked: the tar.
    pub(super) fn unxz(archive: &[u8]) -> Result<Vec<u8>, String> {
        let mut tar = Vec::new();
        lzma_rs::xz_decompress(&mut &*archive, &mut tar)
            .map_err(|why| format!("unpacking: {why}"))?;
        Ok(tar)
    }
}

#[cfg(not(feature = "update"))]
mod net {
    const MISSING: &str = "this moosub was built without updates";

    pub(super) fn get_text(_: &str) -> Result<String, String> {
        Err(MISSING.to_owned())
    }

    pub(super) fn get_checked(_: &str, _: &str) -> Result<Vec<u8>, String> {
        Err(MISSING.to_owned())
    }

    pub(super) fn unxz(_: &[u8]) -> Result<Vec<u8>, String> {
        Err(MISSING.to_owned())
    }

    pub(super) fn tar_entry<'a>(_: &'a [u8], _: &str) -> Option<&'a [u8]> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn release_json(tag: &str, assets: &[&str]) -> String {
        let assets: Vec<serde_json::Value> = assets
            .iter()
            .map(|name| {
                serde_json::json!({
                    "name": name,
                    "browser_download_url": format!("https://example.com/{tag}/{name}"),
                })
            })
            .collect();
        serde_json::json!({ "tag_name": tag, "assets": assets }).to_string()
    }

    #[test]
    fn a_release_is_its_tag_number_and_this_platform_s_files() {
        let json = release_json(
            "r1240",
            &[
                "moosub-windows-x64.tar.xz",
                "moosub-linux-x64.tar.xz",
                "moosub-x86_64.AppImage",
                "SHA256SUMS",
            ],
        );
        let release = parse_release(&json, ARCHIVE).unwrap();
        assert_eq!(release.number, 1240);
        assert_eq!(release.file, format!("https://example.com/r1240/{ARCHIVE}"));
        assert_eq!(release.sums, "https://example.com/r1240/SHA256SUMS");
        let appimage = parse_release(&json, APPIMAGE).unwrap();
        assert_eq!(
            appimage.file,
            "https://example.com/r1240/moosub-x86_64.AppImage"
        );
    }

    #[test]
    fn a_release_without_a_number_or_an_archive_is_refused() {
        let all = [ARCHIVE, "SHA256SUMS"];
        assert!(parse_release(&release_json("nightly", &all), ARCHIVE).is_err());
        assert!(parse_release(&release_json("r5", &["SHA256SUMS"]), ARCHIVE).is_err());
        assert!(parse_release(&release_json("r5", &all), APPIMAGE).is_err());
        assert!(parse_release("not json", ARCHIVE).is_err());
    }

    #[test]
    fn newer_compares_the_numbers() {
        let release = |number| Release {
            number,
            file: String::new(),
            sums: String::new(),
        };
        let build = |number| Build {
            number,
            commit: "abc1234",
            date: "2026-12-31",
        };
        assert!(release(11).is_newer_than(&build(Some(10))));
        assert!(!release(10).is_newer_than(&build(Some(10))));
        assert!(!release(9).is_newer_than(&build(Some(10))));
        assert!(release(1).is_newer_than(&build(None)));
    }

    #[test]
    fn a_build_shows_its_number_commit_and_date() {
        let build = Build {
            number: Some(1234),
            commit: "2fbac68",
            date: "2026-12-31",
        };
        assert_eq!(build.to_string(), "r1234 (2fbac68, 2026-12-31)");
        // the stamp read this checkout
        assert!(super::build().number.is_some());
    }

    #[test]
    fn the_listed_sum_is_found_by_file_name() {
        let sums = "aaa  moosub-linux-x64.tar.xz\nbbb *moosub-windows-x64.tar.xz\n";
        assert_eq!(listed_sum(sums, "moosub-linux-x64.tar.xz"), Some("aaa"));
        assert_eq!(listed_sum(sums, "moosub-windows-x64.tar.xz"), Some("bbb"));
        assert_eq!(listed_sum(sums, "other"), None);
    }

    #[test]
    fn the_check_is_due_once_a_day() {
        let dir = TempDir::new();
        let now = SystemTime::UNIX_EPOCH + Duration::from_hours(500_000);
        assert!(due(dir.path(), now), "never looked");
        mark_checked(dir.path(), now);
        assert!(!due(dir.path(), now + Duration::from_secs(60)));
        assert!(!due(dir.path(), now + CHECK_EVERY - Duration::from_secs(1)));
        assert!(due(dir.path(), now + CHECK_EVERY));
    }

    #[test]
    fn cargo_s_output_is_not_an_install() {
        assert!(is_cargo_output(Path::new("/src/moosub/target/release")));
        assert!(is_cargo_output(Path::new(
            "/src/moosub/target/x86_64-pc-windows-gnu/debug"
        )));
        assert!(!is_cargo_output(Path::new("/home/me/.local/bin")));
        assert!(!is_cargo_output(Path::new("/opt/release")));
    }

    #[test]
    fn an_appimage_replaces_itself_and_programs_their_folder() {
        let dir = TempDir::new();
        let appimage = dir.path().join("moosub-x86_64.AppImage");
        std::fs::write(&appimage, b"").unwrap();
        let mounted = Path::new("/tmp/.mount_moosubX/usr/bin/moosub-gui");
        assert_eq!(
            Target::of(Some(appimage.clone()), mounted),
            Ok(Target::AppImage(appimage))
        );
        let installed = Path::new("/home/me/.local/bin/moosub-gui");
        let folder = Target::Programs(PathBuf::from("/home/me/.local/bin"));
        assert_eq!(Target::of(None, installed), Ok(folder.clone()));
        // a stale $APPIMAGE, of one since deleted
        let gone = dir.path().join("gone.AppImage");
        assert_eq!(Target::of(Some(gone), installed), Ok(folder));
        assert!(Target::of(None, Path::new("/src/moosub/target/release/moosub-gui")).is_err());
    }

    #[test]
    fn a_program_is_replaced_in_place() {
        let dir = TempDir::new();
        std::fs::write(dir.path().join("moosub"), b"old").unwrap();
        replace(dir.path(), "moosub", b"new").unwrap();
        assert_eq!(std::fs::read(dir.path().join("moosub")).unwrap(), b"new");
        assert!(!dir.path().join("moosub.new").exists());
    }
}
