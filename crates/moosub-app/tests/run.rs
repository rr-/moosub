//! `moosub run` as a process.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use moosub_app::{App, Options, SceneCuts};
use moosub_core::changes::Topic;
use moosub_core::cmd::{Registry, builtin, ex};
use moosub_core::document::{Document, SubsNamespace, SubtitleLine};
use moosub_core::includes::IncludeCache;
use moosub_core::scripting::{TRUST_FILE, runnable_source, set_scripts_source, source_digest};
use moosub_core::session::Core;
use moosub_core::subtitle_files::load_subtitles;

static NEXT: AtomicU32 = AtomicU32::new(0);

/// A fresh directory with `subs.ass` (`line 0` to `line 2`) and an empty
/// config dir, removed on drop.
struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("moosub-app-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("config")).unwrap();
        let fixture = Self(root);
        let mut core = Core::default();
        let mut document = Document::new();
        document.subs = SubsNamespace::new(
            (0..3)
                .map(|i| SubtitleLine {
                    start_time_ms: i * 1000,
                    end_time_ms: i * 1000 + 1000,
                    ..SubtitleLine::with_text(&format!("line {i}"))
                })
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

    /// Settings that run a document's scripts without asking (the default
    /// asks once for each version).
    fn trust_all_scripts(&self) {
        let config = self.0.join("config/moosub");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("settings.txt"), "trust_all_scripts = on\n").unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_moosub"))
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
fn a_frontend_with_a_waker_plays_the_video_and_is_woken() {
    let fixture = Fixture::new();
    let Some(path) = with_video(&fixture) else {
        return;
    };
    let woken = Arc::new(AtomicU32::new(0));
    let counter = Arc::clone(&woken);
    let options = Options {
        player: Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        })),
        ..Options::default()
    };
    let mut app = App::open(&[path], options).unwrap();
    let media = &mut app.core_mut().editor.services.media;
    let deadline = Instant::now() + Duration::from_secs(10);
    // the player may show its first frame before the first drive, so
    // drive until both the frame and what the player reported are in
    let mut topics = Topic::NONE;
    while media.shown().and_then(|shown| shown.frame).is_none()
        || !topics.contains(Topic::PLAYBACK | Topic::MEDIA)
    {
        assert!(Instant::now() < deadline, "no frame shown: {topics:?}");
        topics |= media.drive();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(woken.load(Ordering::Relaxed) > 0);
}

/// The fixture's subtitles naming `clip.mkv` (six seconds of 64x48 at
/// 10 fps, its frames 100 ms apart, cutting from a test pattern to red
/// at 3 s) next to them; `None`, skipping, without ffmpeg.
fn with_video(fixture: &Fixture) -> Option<PathBuf> {
    let clip = fixture.0.join("clip.mkv");
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc=size=64x48:rate=10:duration=3")
        .args([
            "-f",
            "lavfi",
            "-i",
            "color=c=red:size=64x48:rate=10:duration=3",
        ])
        .args([
            "-filter_complex",
            "[0:v][1:v]concat=n=2:v=1",
            "-c:v",
            "ffv1",
        ])
        .arg(&clip)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("skipped: ffmpeg cannot make a test video");
        return None;
    }
    let path = fixture.subtitles();
    let output = fixture.run(&[
        path.to_str().unwrap(),
        "-c",
        "video clip.mkv",
        "-c",
        "w",
        "--no-plugins",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    Some(path)
}

fn end_times(path: &Path) -> Vec<i64> {
    let document = load_subtitles(path).unwrap();
    document
        .subs
        .lines()
        .iter()
        .map(|line| line.end_time_ms)
        .collect()
}

#[test]
fn video_gives_the_commands_its_frames() {
    let fixture = Fixture::new();
    let Some(path) = with_video(&fixture) else {
        return;
    };
    // (Python's session opens the video with or without --video)
    for video in [&["--video"][..], &[]] {
        let before = end_times(&path)[0];
        let args = [path.to_str().unwrap(), "--no-plugins", "-c"];
        let command = ["1,1sub_shift_time 3 --frames --end", "-c", "w"];
        let shift = fixture.run(&[&args[..], &command, video].concat());
        assert_eq!(shift.status.code(), Some(0), "{}", text(&shift.stderr));
        assert_eq!(end_times(&path)[0], before + 300, "{}", text(&shift.stdout));
    }
}

#[test]
fn video_gives_the_checkers_its_scene_cuts() {
    let fixture = Fixture::new();
    let Some(path) = with_video(&fixture) else {
        return;
    };
    plugin(
        &fixture,
        "cuts",
        r#"moosub.lint(function(context)
  if context.line.text ~= "line 0" then return {} end
  local cuts = {}
  for i = 1, #context.scene_changes_ms do cuts[i] = context.scene_changes_ms[i] end
  local message = #context.frame_times_ms .. " frames, cuts " .. table.concat(cuts, ",")
  return {{first = 1, last = 1, message = message}}
end)"#,
    );
    let output = fixture.run(&[path.to_str().unwrap(), "--problems", "--video"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "1: 60 frames, cuts 3000: 'l'\n");
    let output = fixture.run(&[path.to_str().unwrap(), "--problems"]);
    assert_eq!(text(&output.stdout), "1: 60 frames, cuts : 'l'\n");
}

#[test]
fn the_video_band_finds_the_scene_cuts_in_the_background() {
    let fixture = Fixture::new();
    let Some(path) = with_video(&fixture) else {
        return;
    };
    let options = Options {
        scene_cuts: SceneCuts::Band,
        ..Options::default()
    };
    let mut app = App::open(&[path], options).unwrap();
    let media = &mut app.core_mut().editor.services.media;
    assert!(
        media.scene_cuts().is_empty(),
        "opening does not wait for them"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while media.scene_cuts() != [3000] {
        assert!(Instant::now() < deadline, "{media:?}");
        media.drive();
        std::thread::sleep(Duration::from_millis(5));
    }
    media.stop_video_band();
}

#[test]
fn video_takes_a_screenshot_of_the_playhead() {
    let fixture = Fixture::new();
    let Some(path) = with_video(&fixture) else {
        return;
    };
    let shot = fixture.0.join("shot.png");
    let command = format!("save_screenshot {}", shot.display());
    let output = fixture.run(&[
        path.to_str().unwrap(),
        "--video",
        "--no-plugins",
        "-c",
        &command,
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let png = fs::read(&shot).unwrap_or_else(|_| panic!("{}", text(&output.stdout)));
    assert!(png.starts_with(b"\x89PNG"));
    // a white box over the whole picture
    let mut ass = fs::read_to_string(&path).unwrap();
    ass.push_str(
        "Dialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,\
         {\\an7\\pos(0,0)\\bord0\\shad0\\p1}m 0 0 l 384 0 384 288 0 288\n",
    );
    fs::write(&path, ass).unwrap();
    let with_subs = fixture.0.join("subs.png");
    let command = format!("save_screenshot {} --with-subs", with_subs.display());
    let output = fixture.run(&[
        path.to_str().unwrap(),
        "--video",
        "--no-plugins",
        "-c",
        &command,
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let drawn = fs::read(&with_subs).unwrap_or_else(|_| panic!("{}", text(&output.stdout)));
    assert!(drawn.starts_with(b"\x89PNG"));
    assert_ne!(drawn, png, "the subtitles are drawn over the frame");
}

#[test]
fn video_that_will_not_open_fails_with_why() {
    let fixture = Fixture::new();
    let Some(path) = with_video(&fixture) else {
        return;
    };
    fs::write(fixture.0.join("clip.mkv"), b"not a video").unwrap();
    let output = fixture.run(&[path.to_str().unwrap(), "--video", "--no-plugins"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(!text(&output.stderr).trim().is_empty());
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
        "moosub run: invalid arguments: d foo (unrecognized arguments: foo (usage: sub_delete))\n"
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

// plugins and the problem listing

/// A plugin `name.lua` in the fixture's config dir.
fn plugin(fixture: &Fixture, name: &str, source: &str) {
    let dir = fixture.0.join("config/moosub/plugins");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{name}.lua")), source).unwrap();
}

const HELLO: &str = r#"moosub.command{name = "hello", run = function(cx) cx:flash("hi") end}"#;

const OOPS: &str = r#"moosub.lint(function(context)
  local first, last = context.line.text:find("oops")
  if not first then return {} end
  return {{first = first, last = last, message = "oops", fix = ""}}
end)"#;

#[test]
fn a_broken_plugin_is_reported_and_the_others_load() {
    let fixture = Fixture::new();
    plugin(&fixture, "broken", "error('nope')");
    plugin(&fixture, "hello", HELLO);
    let path = fixture.subtitles();
    let output = fixture.run(&[path.to_str().unwrap(), "-c", "hello"]);
    assert_eq!(output.status.code(), Some(0));
    let stderr = text(&output.stderr);
    assert!(
        stderr.starts_with("moosub run: plugin failed: broken: "),
        "{stderr}"
    );
    assert!(stderr.contains("nope"), "{stderr}");
    assert_eq!(text(&output.stdout), "hi\n");
}

#[test]
fn plugins_can_be_left_out() {
    let fixture = Fixture::new();
    plugin(&fixture, "hello", HELLO);
    let path = fixture.subtitles();
    let output = fixture.run(&[path.to_str().unwrap(), "-c", "hello", "--no-plugins"]);
    assert_eq!(
        text(&output.stdout),
        "Unknown command: hello (did you mean :help?)\n"
    );
}

#[test]
fn problems_are_numbered_like_the_grid() {
    let fixture = Fixture::new();
    plugin(&fixture, "oops", OOPS);
    let path = fixture.subtitles();
    let output = fixture.run(&[
        path.to_str().unwrap(),
        "-c",
        "%s/line 1/line 1 oops/",
        "--problems",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(
        text(&output.stdout).ends_with("2: oops: 'oops' -> ''\n"),
        "{}",
        text(&output.stdout)
    );
}

#[test]
fn a_shift_into_the_next_line_is_an_overlap_problem() {
    let fixture = Fixture::new();
    let path = fixture.subtitles();
    let output = fixture.run(&[path.to_str().unwrap(), "-c", "1shift +500ms", "--problems"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(
        text(&output.stdout).contains("1: overlaps line 2 by 500 ms"),
        "{}",
        text(&output.stdout)
    );
}

/// Draws a white box over the whole picture, whatever the line says.
const WHITE_BOX: &str = r#"function white_box(line)
  return {{text = "{\\an7\\pos(0,0)\\bord0\\shad0\\p1}m 0 0 l 384 0 384 288 0 288"}}
end"#;

/// A screenshot with the subtitles of `path` saved as a `.bsub` whose
/// first line is empty, run through `postprocess`.
fn scripted_screenshot(fixture: &Fixture, path: &Path, postprocess: &str) -> Vec<u8> {
    let mut document = load_subtitles(path).unwrap();
    set_scripts_source(&mut document, WHITE_BOX);
    let line = document.subs.line_mut(0);
    line.start_time_ms = 0;
    line.end_time_ms = 5000;
    line.text = String::new();
    postprocess.clone_into(&mut line.extras_mut().postprocess);
    let bsub = fixture.0.join(format!("scripted-{postprocess}.bsub"));
    let mut core = Core::default();
    core.open(document);
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    ex::execute(&mut core, &registry, &format!("w {}", bsub.display())).unwrap();
    let shot = fixture.0.join(format!("scripted-{postprocess}.png"));
    let command = format!("save_screenshot {} --with-subs", shot.display());
    let output = fixture.run(&[
        bsub.to_str().unwrap(),
        "--video",
        "--no-plugins",
        "-c",
        &command,
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    fs::read(&shot).unwrap_or_else(|_| panic!("{}", text(&output.stdout)))
}

#[test]
fn a_screenshot_with_subs_draws_the_scripts_events() {
    let fixture = Fixture::new();
    fixture.trust_all_scripts();
    let Some(path) = with_video(&fixture) else {
        return;
    };
    let raw = scripted_screenshot(&fixture, &path, "");
    let scripted = scripted_screenshot(&fixture, &path, "white_box");
    assert_ne!(
        raw, scripted,
        "the script's box is drawn, not the empty line"
    );
}

const MAKO: &str = r#"function lint(context)
  local first, last = context.line.text:find("Mako")
  if not first then return {} end
  return {{first = first, last = last, message = "say Makoto", fix = "Makoto"}}
end"#;

#[test]
fn a_document_s_own_lint_runs_once_its_scripts_are_trusted() {
    let fixture = Fixture::new();
    let path = fixture.subtitles();
    let mut document = load_subtitles(&path).unwrap();
    document.subs.line_mut(1).text = "Mako".to_owned();
    set_scripts_source(&mut document, MAKO);
    let digest = source_digest(&runnable_source(&document, &mut IncludeCache::new()));
    let mut core = Core::default();
    core.open(document);
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    ex::execute(&mut core, &registry, "w").unwrap();
    let off = "set trust_all_scripts=off";
    let args = [
        path.to_str().unwrap(),
        "-c",
        off,
        "--problems",
        "--no-plugins",
    ];
    let set = "trust_all_scripts=False\n";
    assert_eq!(text(&fixture.run(&args).stdout), set);
    let config = fixture.0.join("config/moosub");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join(TRUST_FILE), format!("{digest}\n")).unwrap();
    let output = fixture.run(&args);
    assert_eq!(
        text(&output.stdout),
        format!("{set}2: say Makoto: 'Mako' -> 'Makoto'\n"),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_failing_document_lint_is_reported_once() {
    let fixture = Fixture::new();
    fixture.trust_all_scripts();
    let path = fixture.subtitles();
    let mut document = load_subtitles(&path).unwrap();
    set_scripts_source(
        &mut document,
        "function lint(context) error('broken lint') end",
    );
    let mut core = Core::default();
    core.open(document);
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    ex::execute(&mut core, &registry, "w").unwrap();
    let output = fixture.run(&[path.to_str().unwrap(), "--problems", "--no-plugins"]);
    assert_eq!(output.status.code(), Some(0));
    let stderr = text(&output.stderr);
    assert!(
        stderr.starts_with("moosub run: Line checker failed: "),
        "{stderr}"
    );
    assert!(stderr.contains("broken lint"), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
}

#[test]
fn a_failing_checker_is_reported_after_the_rest() {
    let fixture = Fixture::new();
    plugin(
        &fixture,
        "bad",
        "moosub.lint(function(context) error('broken checker') end)",
    );
    let path = fixture.subtitles();
    let output = fixture.run(&[path.to_str().unwrap(), "--problems"]);
    assert_eq!(output.status.code(), Some(0));
    let stderr = text(&output.stderr);
    assert!(
        stderr.starts_with("moosub run: Line checker failed: "),
        "{stderr}"
    );
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
}

/// What `--bench-postprocess` finds with `scripts/golden/probe/lint.lua`
/// on its fixture document, against the recorded findings
/// (`expected.jsonl`): the same multiset of problems.
#[test]
fn the_bench_s_probe_lint_finds_what_python_found() {
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/golden/probe");
    let fixture = Fixture::new();
    let output = fixture.run(&[
        probe.to_str().unwrap(),
        "--bench-postprocess",
        probe.join("cases.txt").to_str().unwrap(),
        "--cache",
        fixture.0.join("bench").to_str().unwrap(),
        "--scripts-override",
        probe.join("lint.lua").to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let problems = |line: &str| {
        let result: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(result["errors"], serde_json::json!([]), "{line}");
        let mut problems: Vec<String> = result["problems"]
            .as_array()
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();
        problems.sort();
        problems
    };
    let expected = fs::read_to_string(probe.join("expected.jsonl")).unwrap();
    let found = problems(text(&output.stdout).trim());
    assert_eq!(found.len(), 10);
    assert_eq!(found, problems(expected.trim()));
    // only the bench's own folder was made in the cache it was given
    let made: Vec<_> = fs::read_dir(fixture.0.join("bench"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(made, ["moosub_run"]);
}

/// The numbers in `text` and what lies between them.
fn numbers_and_words(text: &str) -> (Vec<f64>, String) {
    let mut numbers = Vec::new();
    let mut words = String::new();
    let mut number = String::new();
    for char in text.chars().chain(['\0']) {
        if char.is_ascii_digit() || char == '.' || (char == '-' && number.is_empty()) {
            number.push(char);
            continue;
        }
        match number.parse::<f64>() {
            Ok(value) => {
                numbers.push(value);
                words.push('#');
            }
            Err(_) => words.push_str(&number),
        }
        number.clear();
        words.push(char);
    }
    (numbers, words)
}

/// What `--bench-postprocess` makes of `scripts/golden/outlines/`'s three
/// made-up warps with `warp.lua` (the outline natives), against the recorded
/// drawings (`expected.jsonl`): the same
/// events, every coordinate within 0.01 px. Needs Noto Sans, as the
/// font tests do.
#[test]
fn the_bench_s_outline_warps_draw_what_python_drew() {
    let installed = Command::new("fc-match")
        .args(["-f", "%{file}", "Noto Sans"])
        .output()
        .is_ok_and(|output| text(&output.stdout).ends_with("NotoSans-Regular.ttf"));
    if !installed {
        assert!(
            std::env::var_os("MOOSUB_REQUIRE_FONTS").is_none(),
            "MOOSUB_REQUIRE_FONTS is set, but Noto Sans isn't installed"
        );
        eprintln!("no Noto Sans: not checked (set MOOSUB_REQUIRE_FONTS to fail)");
        return;
    }
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/golden/outlines");
    let fixture = Fixture::new();
    let output = fixture.run(&[
        probe.to_str().unwrap(),
        "--bench-postprocess",
        probe.join("cases.txt").to_str().unwrap(),
        "--cache",
        fixture.0.join("bench").to_str().unwrap(),
        "--scripts-override",
        probe.join("warp.lua").to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let expected = fs::read_to_string(probe.join("expected.jsonl")).unwrap();
    let found = text(&output.stdout);
    assert_eq!(found.lines().count(), 3);
    for (found, expected) in found.lines().zip(expected.lines()) {
        let found: serde_json::Value = serde_json::from_str(found).unwrap();
        let expected: serde_json::Value = serde_json::from_str(expected).unwrap();
        assert_eq!(found["errors"], serde_json::json!([]), "{found}");
        let (found, expected) = (
            found["events"].as_array().unwrap(),
            expected["events"].as_array().unwrap(),
        );
        assert_eq!(found.len(), expected.len());
        assert!(found.len() >= 7);
        for (found, expected) in found.iter().zip(expected) {
            for field in ["start", "end", "style", "layer"] {
                assert_eq!(found[field], expected[field], "{field}");
            }
            let (found, expected) = (
                numbers_and_words(found["text"].as_str().unwrap()),
                numbers_and_words(expected["text"].as_str().unwrap()),
            );
            assert_eq!(found.1, expected.1);
            assert!(found.0.len() > 500, "{}", found.0.len());
            for (a, b) in found.0.iter().zip(&expected.0) {
                assert!((a - b).abs() <= 0.010_000_1, "{a} against {b}");
            }
        }
    }
}
