//! Port of `tests/bubblesub2/test_run.py`: `visub run` as a process.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use visub_core::cmd::{Registry, builtin, ex};
use visub_core::document::{Document, SubsNamespace, SubtitleLine};
use visub_core::session::Core;
use visub_core::subtitle_files::load_subtitles;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A fresh directory with `subs.ass` (`line 0` to `line 2`) and an empty
/// config dir, removed on drop.
struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("visub-cli-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("config")).unwrap();
        let fixture = Self(root);
        let mut core = Core::default();
        let mut document = Document::new();
        document.subs = SubsNamespace::new(
            (0..3)
                .map(|i| SubtitleLine::with_text(&format!("line {i}")))
                .collect(),
        );
        core.open(document);
        let mut registry = Registry::new();
        builtin::register(&mut registry).unwrap();
        let write = format!("w {}", fixture.subtitles().display());
        ex::execute(&mut core, &registry, &write).unwrap();
        fixture
    }

    fn subtitles(&self) -> PathBuf {
        self.0.join("subs.ass")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_visub"))
            .arg("run")
            .args(args)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XDG_CACHE_HOME", self.0.join("cache"))
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn texts(path: &Path) -> Vec<String> {
    let document = load_subtitles(path).unwrap();
    document
        .subs
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

#[test]
fn runs_the_commands_in_order_and_prints_their_messages() {
    let fixture = Fixture::new();
    let path = fixture.subtitles();
    let output = fixture.run(&[
        path.to_str().unwrap(),
        "-c",
        "1d",
        "-c",
        ":w",
        "--no-plugins",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(texts(&path), ["line 1", "line 2"]);
    assert!(!text(&output.stdout).contains("Unknown command"));
}

#[test]
fn prints_a_failing_command_s_message() {
    let fixture = Fixture::new();
    let path = fixture.subtitles();
    let output = fixture.run(&[path.to_str().unwrap(), "-c", "nosuchcmd", "--no-plugins"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(text(&output.stdout), "Unknown command: nosuchcmd\n");
}

#[test]
fn lists_commands_matching_a_query() {
    let fixture = Fixture::new();
    let output = fixture.run(&["--commands", "only a copy", "--no-plugins"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(
        text(&output.stdout).starts_with("w\n    save the active document;"),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn video_without_one_fails() {
    let fixture = Fixture::new();
    let path = fixture.subtitles();
    let output = fixture.run(&[path.to_str().unwrap(), "--video", "--no-plugins"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("video"));
}

#[test]
fn needs_a_file() {
    let fixture = Fixture::new();
    let output = fixture.run(&["-c", "w"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("no files given"));
}

#[test]
fn a_command_s_bad_arguments_fail_the_run() {
    let fixture = Fixture::new();
    let path = fixture.subtitles();
    let output = fixture.run(&[path.to_str().unwrap(), "-c", "d foo"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stderr),
        "visub run: invalid arguments: d foo\n"
    );
}

/// A line far wider than the script's 640 pixels at any font.
const LONG: &str = "Przypłynęłam taki kawał, a tu wcale nie jest ciekawie. Wracam do domu.";

/// `subs.ass` as one line of `text` in a 640 pixel wide script.
fn write_one_line(fixture: &Fixture, text: &str) -> PathBuf {
    let path = fixture.subtitles();
    fs::write(
        &path,
        format!(
            "[Script Info]\nPlayResX: 640\nPlayResY: 480\n\n[V4+ Styles]\n\
             Format: Name, Fontname, Fontsize, Alignment, MarginL, MarginR, MarginV\n\
             Style: Default,sans-serif,40,2,20,20,20\n\n[Events]\n\
             Format: Layer, Start, End, Style, Text\n\
             Dialogue: 0,0:00:00.00,0:00:01.00,Default,{text}\n"
        ),
    )
    .unwrap();
    path
}

#[test]
fn writing_soft_breaks_a_line_too_wide_for_the_screen() {
    let fixture = Fixture::new();
    let path = write_one_line(&fixture, LONG);
    let output = fixture.run(&[path.to_str().unwrap(), "-c", "w", "--no-plugins"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let written = fs::read_to_string(&path).unwrap();
    assert!(written.contains("\\n"), "{written}");
    assert_eq!(texts(&path), [LONG]);
}
