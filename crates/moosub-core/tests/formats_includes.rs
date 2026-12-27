//! Ports of `tests/bubblesub2/test_includes.py` (the parts that don't need
//! libass or the script runner: a fake `ScriptHost` stands in).

use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use moosub_core::ass::{DumpOptions, dump_ass};
use moosub_core::autobreak::{AutoBreak, TextMeasurer};
use moosub_core::bsub_format::{dump_bsub, export_ass};
use moosub_core::document::subtitle::SubtitleLine;
use moosub_core::document::{AssStyle, Document};
use moosub_core::includes::{IncludeCache, format_snap, parse_snap};
use moosub_core::scripting::{ScriptHost, scripts_source};
use moosub_core::subtitle_files::load_subtitles;

const FORMAT: &str = "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, \
BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding";

fn style(name: &str, font: &str, size: u32) -> String {
    format!(
        "Style: {name},{font},{size},&H00FFFFFF,&H000000FF,&H00000000,&H00000000,\
         0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1"
    )
}

fn common() -> String {
    format!(
        "[Script Info]\nPlayResX: 640\nPlayResY: 480\nWrapStyle: 1\nLanguages: en\n\n\
         [V4+ Styles]\n{FORMAT}\n{}\n{}\n\n[scripts]\ndef shout(line):\n    pass\n\n[Events]\n",
        style("Shared", "Arial", 20),
        style("Default", "Comic", 99)
    )
}

fn op() -> String {
    format!(
        "[Script Info]\nInclude: common.bsub\nInclude Origin: 0:00:01.000\n\
         Burned In ja: [karaoke]\nLanguages: ja, en\n\n[V4+ Styles]\n{FORMAT}\n{}\n\n[Events]\n\n\
         0:00:01.000 0:00:03.000 Song | [karaoke]\n  ja: うた\n  en: first verse\n  \
         postprocess: shout\n\n\
         0:00:03.000 0:00:05.000 Song | [karaoke]\n  ja: うた\n  en: second verse\n\n\
         0:00:09.000 0:00:20.000 Song | [karaoke]\n  en: past the end\n\n\
         # 0:00:01.000 0:00:01.000 Default | [chapter]\n  en: Opening\n",
        style("Song", "Arial", 30)
    )
}

fn episode() -> String {
    format!(
        "[Script Info]\nInclude: common.bsub\nPlayResX: 1280\nLanguages: ja, en\n\n\
         [V4+ Styles]\n{FORMAT}\n{}\n\n[scripts]\ndef whisper(line):\n    pass\n\n[Events]\n\n\
         0:00:10.000 0:00:18.000 Default | [op]\n  include: op.bsub\n  snap: 0:00:03.000 +40\n\n\
         0:00:20.000 0:00:21.000 Default | Mako\n  en: hello\n  postprocess: whisper\n",
        style("Default", "Arial", 32)
    )
}

/// A directory under the system's temp dir, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("moosub-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("makes a temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn setup(name: &str) -> (Dir, Document) {
    let dir = Dir::new(name);
    fs::write(dir.path().join("common.bsub"), common()).expect("writes");
    fs::write(dir.path().join("op.bsub"), op()).expect("writes");
    fs::write(dir.path().join("ep.bsub"), episode()).expect("writes");
    let document = load_subtitles(&dir.path().join("ep.bsub")).expect("loads");
    (dir, document)
}

/// Runs `shout` (upper case) and `whisper` ("own: ") the way the Python
/// scripts of the fixtures do.
#[derive(Default)]
struct FakeScripts {
    failures: Vec<String>,
}

impl ScriptHost for FakeScripts {
    fn expand(
        &mut self,
        owner: &Document,
        line: &SubtitleLine,
        _language: &str,
    ) -> Vec<SubtitleLine> {
        let mut event = line.clone();
        event.extras_mut().postprocess.clear();
        match line.extras().postprocess.as_str() {
            "shout" => event.text = line.text.to_uppercase(),
            "whisper" if scripts_source(owner).contains("whisper") => {
                event.text = format!("own: {}", line.text);
            }
            _ => {}
        }
        vec![event]
    }

    fn report(&mut self, message: &str) {
        self.failures.push(message.to_owned());
    }
}

fn events(text: &str) -> Vec<&str> {
    text.lines()
        .filter(|l| l.starts_with("Dialogue:"))
        .collect()
}

fn export(document: &Document, language: &str) -> String {
    let mut scripts = FakeScripts::default();
    let options = DumpOptions {
        scripts: Some(&mut scripts),
        ..DumpOptions::default()
    };
    export_ass(document, language, &mut IncludeCache::new(), options).expect("exports")
}

#[test]
fn the_fields_are_kept_through_a_save() {
    let (_dir, document) = setup("fields");
    let placeholder = document.subs.line(0);
    assert_eq!(placeholder.extras().include, "op.bsub");
    assert_eq!(placeholder.extras().snap, "0:00:03.000 +40");
    assert!(
        dump_bsub(&document)
            .expect("dumps")
            .contains("  include: op.bsub\n  snap: 0:00:03.000 +40\n")
    );
}

#[test]
fn included_lines_shift_snap_and_stop_at_the_lines_end() {
    let (_dir, document) = setup("shift");
    let included = IncludeCache::new()
        .inclusion(&document, document.subs.line(0), Some("en"))
        .expect("includes");
    assert_eq!(included.shift, 9000);
    // the third starts where the line ends: left out
    let got: Vec<_> = included
        .lines
        .iter()
        .map(|l| (l.start_time_ms, l.end_time_ms, l.text.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (10000, 12040, "first verse"),
            (12040, 14000, "second verse")
        ]
    );
}

#[test]
fn an_export_shows_included_lines_with_their_own_scripts() {
    let (_dir, document) = setup("export");
    let text = export(&document, "en");
    assert_eq!(
        events(&text),
        [
            "Dialogue: 0,0:00:10.00,0:00:12.04,Song,[karaoke],0,0,0,,FIRST VERSE",
            "Dialogue: 0,0:00:12.04,0:00:14.00,Song,[karaoke],0,0,0,,second verse",
            "Dialogue: 0,0:00:20.00,0:00:21.00,Default,Mako,0,0,0,,own: hello",
        ]
    );
}

/// 10 per character.
struct Tenfold;

impl TextMeasurer for Tenfold {
    fn width(
        &mut self,
        _document: &Document,
        _styles: &[AssStyle],
        _style: &str,
        text: &str,
    ) -> i64 {
        10 * i64::try_from(text.chars().count()).unwrap()
    }
}

/// 100 per character: every line is too wide for its room.
struct Hundredfold;

impl TextMeasurer for Hundredfold {
    fn width(
        &mut self,
        _document: &Document,
        _styles: &[AssStyle],
        _style: &str,
        text: &str,
    ) -> i64 {
        100 * i64::try_from(text.chars().count()).unwrap()
    }
}

#[test]
fn included_lines_are_autobroken_in_their_own_context() {
    let (_dir, document) = setup("autobreak");
    let mut measurer = Hundredfold;
    let mut breaker = AutoBreak::new(&mut measurer);
    let options = DumpOptions {
        autobreak: Some(&mut breaker),
        export: true,
        ..DumpOptions::default()
    };
    let text = export_ass(&document, "en", &mut IncludeCache::new(), options).expect("exports");
    let shown = events(&text);
    assert!(shown[0].ends_with(",first\\Nverse"), "{shown:?}");
    assert!(shown[1].ends_with(",second\\Nverse"), "{shown:?}");
    assert!(text.contains("WrapStyle: 2"));
}

#[test]
fn what_the_video_shows_already_stays_out() {
    let (_dir, document) = setup("burned");
    assert!(
        !events(&export(&document, "ja"))
            .iter()
            .any(|e| e.contains("うた"))
    );
}

#[test]
fn a_header_include_gives_what_the_document_lacks() {
    let (_dir, document) = setup("header");
    let text = export(&document, "en");
    let head = text.split("[Events]").next().expect("a head");
    let styles: Vec<&str> = head
        .lines()
        .filter(|l| l.starts_with("Style:"))
        .map(|l| l.split(',').next().expect("a name"))
        .collect();
    assert_eq!(styles, ["Style: Default", "Style: Shared", "Style: Song"]);
    assert!(
        head.contains("Style: Default,Arial,32"),
        "its own, not the included one"
    );
    let info: Vec<&str> = head
        .split("[V4+ Styles]")
        .next()
        .expect("info")
        .lines()
        .collect();
    let at = |wanted: &str| info.iter().position(|l| *l == wanted);
    assert!(at("PlayResX: 1280") < at("PlayResY: 480"));
    assert!(info.contains(&"WrapStyle: 2"), "an export always has it");
    assert!(!info.iter().any(|l| l.starts_with("Include")));
}

#[test]
fn a_missing_file_is_a_failure_the_runner_reports() {
    let dir = Dir::new("missing");
    fs::write(dir.path().join("ep.bsub"), episode()).expect("writes");
    let document = load_subtitles(&dir.path().join("ep.bsub")).expect("loads");
    let mut scripts = FakeScripts::default();
    let options = DumpOptions {
        scripts: Some(&mut scripts),
        ..DumpOptions::default()
    };
    let _ = dump_ass(&document, &mut IncludeCache::new(), options);
    assert!(
        scripts
            .failures
            .first()
            .is_some_and(|f| f.contains("common.bsub")),
        "{:?}",
        scripts.failures
    );
}

#[test]
fn snaps_read_and_write() {
    let snaps = parse_snap("0:00:06.715 -42, 0:01:00.000 +41").expect("parses");
    assert_eq!(snaps, BTreeMap::from([(6715, -42), (60000, 41)]));
    let mut more = snaps;
    more.insert(7000, 0);
    assert_eq!(format_snap(&more), "0:00:06.715 -42, 0:01:00.000 +41");
    assert!(parse_snap("6.7 later").is_err());
}

#[test]
fn a_document_can_use_its_includes_styles() {
    let (_dir, document) = setup("styles");
    let styles = IncludeCache::new().styles_of(&document).expect("styles");
    let names: Vec<&str> = styles.iter().map(|s| &*s.name).collect();
    assert_eq!(names, ["Default", "Shared"]);
}

#[test]
fn an_unreadable_include_leaves_the_documents_own_styles() {
    let dir = Dir::new("unreadable");
    fs::write(dir.path().join("ep.bsub"), episode()).expect("writes");
    let document = load_subtitles(&dir.path().join("ep.bsub")).expect("loads");
    let styles = IncludeCache::new().styles_in_effect(&document);
    assert_eq!(styles, document.styles);
}

// ---- autobreak calibration over included files ----------------------------

/// Hand-broken lines in the house style: 57 characters in one line, a
/// ratio of 0.58 of the 980 units of room.
const HAND_BROKEN: &str = "alpha bravo delta gamma sigma\\Nomega kappa theta zeta iota";
/// 69 characters (ratio 0.70): under the corpus default (0.76), over a
/// threshold calibrated from `HAND_BROKEN`.
const PROBE: &str = "probe bravo delta gamma sigma omega kappa theta zeta iota alpha bravo";

/// An include with `hand` hand-broken lines, then `probe` lines at the
/// end.
fn include_file(hand: usize, probe: usize) -> String {
    let mut text = format!(
        "[Script Info]\nPlayResX: 1000\nPlayResY: 480\nLanguages: en\n\n[V4+ Styles]\n{FORMAT}\n{}\n\n\
         [Events]\n",
        style("Default", "Arial", 20)
    );
    let lines = std::iter::repeat_n(HAND_BROKEN, hand).chain(std::iter::repeat_n(PROBE, probe));
    for (at, line) in lines.enumerate() {
        let _ = write!(
            text,
            "\n0:00:{at:02}.000 0:00:{at:02}.900 Default | x\n  en: {line}\n"
        );
    }
    text
}

/// A document including each of `files`, a minute apart, exported with
/// autobreak; how many of the included lines got a soft break.
fn soft_breaks_over(files: &[(&str, String)]) -> usize {
    let dir = Dir::new(&format!("calibrate-{}", files.len()));
    let mut episode = format!(
        "[Script Info]\nPlayResX: 1000\nLanguages: en\n\n[V4+ Styles]\n{FORMAT}\n{}\n\n[Events]\n",
        style("Default", "Arial", 20)
    );
    for (at, (name, content)) in files.iter().enumerate() {
        fs::write(dir.path().join(name), content).expect("writes");
        let _ = write!(
            episode,
            "\n0:{at:02}:00.000 0:{at:02}:59.000 Default | [inc]\n  include: {name}\n"
        );
    }
    fs::write(dir.path().join("ep.bsub"), episode).expect("writes");
    let document = load_subtitles(&dir.path().join("ep.bsub")).expect("loads");
    let mut measurer = Tenfold;
    let mut breaker = AutoBreak::new(&mut measurer);
    let options = DumpOptions {
        autobreak: Some(&mut breaker),
        export: true,
        ..DumpOptions::default()
    };
    let text = export_ass(&document, "en", &mut IncludeCache::new(), options).expect("exports");
    events(&text)
        .iter()
        .filter(|event| event.contains("probe") && event.contains("\\N"))
        .count()
}

/// Three files of eight hand breaks each reach `CALIBRATE_MIN` (20) only
/// together. Python calibrates over all included lines at once; moosub
/// plans per file, so each file keeps the corpus default, and the same
/// lines in one file calibrate.
#[test]
fn small_included_files_do_not_calibrate_together() {
    let split = soft_breaks_over(&[
        ("a.bsub", include_file(8, 0)),
        ("b.bsub", include_file(8, 0)),
        ("c.bsub", include_file(8, 0)),
        ("probe.bsub", include_file(0, 1)),
    ]);
    assert_eq!(split, 0, "the default threshold lets the probe be");
    let one = soft_breaks_over(&[("a.bsub", include_file(24, 1))]);
    assert_eq!(one, 1, "24 hand breaks in one file calibrate it");
}
