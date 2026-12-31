//! `moosub-export`'s contract: what it parses, prints and exits with.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use moosub_core::config::Paths;
use moosub_core::scripting::TRUST_FILE;
use moosub_core::scripting::source_digest;
use moosub_core::settings::{Settings, save_settings};
use moosub_export::cli::{Args, Parsed, main, parse};
use tempfile::TempDir;

const SCRIPTS: &str = r#"function twice(line, args)
  local dy = args.dy or 10
  return {
    {text = line.text},
    {text = line.language .. ":" .. line.text, layer = line.layer + 1, margin_v = dy},
  }
end

function boom(line)
  error("kaboom")
end"#;

fn document(scripts: &str, call: &str) -> String {
    format!(
        "[Script Info]
PlayResX: 640
PlayResY: 480
Languages: ja, pl, en
Editing: pl
Side Column: ja

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, \
ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, \
MarginR, MarginV, Encoding
Style: Sign,Arial,40.0,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,\
100.0,100.0,0.0,0.0,1,2.0,0.0,2,20,20,20,1

[scripts]
{scripts}

[Events]

0:00:01.000 0:00:02.000 Sign | [title]
  ja: 第一話
  pl: Odcinek 1
  en: Episode 1
  postprocess: {call}

0:00:03.000 0:00:04.000 Sign
  all: Mako
  postprocess: {call}

0:00:05.000 0:00:06.000 Sign
  pl: Zwykła linia
  en: A plain line
"
    )
}

/// A directory with a document in it and a config of its own.
struct Fixture {
    dir: TempDir,
    paths: Paths,
}

impl Fixture {
    fn new(file: &str, text: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let paths = Paths::under(&dir.path().join("config"));
        fs::write(dir.path().join(file), text).unwrap();
        let fixture = Self { dir, paths };
        fixture.trust(true);
        fixture
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("out")
    }

    /// Turns `trust_all_scripts` off in the user's settings file.
    fn distrust(&self) {
        self.trust(false);
    }

    /// Sets `trust_all_scripts` in the user's settings file (a document
    /// starts out trusted here: the setting's default is to ask).
    fn trust(&self, all: bool) {
        let settings = Settings {
            trust_all_scripts: all,
            ..Settings::default()
        };
        fs::create_dir_all(self.paths.config_dir()).unwrap();
        save_settings(&settings, &self.paths.settings_path()).unwrap();
    }

    /// `moosub-export ARGS` with `-o out`: the exit code, stdout, stderr.
    fn run(&self, words: &[&str]) -> (u8, String, String) {
        let mut all = strings(words);
        all.extend(["-o".to_owned(), self.out().display().to_string()]);
        run_in(&self.paths, &all)
    }
}

fn run_in(paths: &Paths, argv: &[String]) -> (u8, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = main("moosub-export", argv, Some(paths), &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|&word| word.to_owned()).collect()
}

fn args(file: &str, languages: &[&str]) -> Args {
    Args {
        file: PathBuf::from(file),
        languages: strings(languages),
        output_dir: PathBuf::new(),
        fonts_dir: None,
        progress: false,
    }
}

#[test]
fn arguments_are_parsed_as_the_python_cli_does() {
    let cases: [(&[&str], Args); 6] = [
        (&["a.moo", "pl"], args("a.moo", &["pl"])),
        (&["a.moo", "pl", "en"], args("a.moo", &["pl", "en"])),
        (
            &["a.moo", "pl", "-o", "out"],
            Args {
                output_dir: PathBuf::from("out"),
                ..args("a.moo", &["pl"])
            },
        ),
        (
            &["-o", "out", "a.moo", "pl", "--progress"],
            Args {
                output_dir: PathBuf::from("out"),
                progress: true,
                ..args("a.moo", &["pl"])
            },
        ),
        (
            &["a.moo", "pl", "--output-dir=out", "--fonts-dir", "f"],
            Args {
                output_dir: PathBuf::from("out"),
                fonts_dir: Some("f".to_owned()),
                ..args("a.moo", &["pl"])
            },
        ),
        (&["--", "-odd.moo", "pl"], args("-odd.moo", &["pl"])),
    ];
    for (argv, expected) in cases {
        assert_eq!(parse(&strings(argv)), Ok(Parsed::Run(expected)), "{argv:?}");
    }
    assert_eq!(parse(&strings(&["-h"])), Ok(Parsed::Help));
}

#[test]
fn wrong_arguments_exit_2_with_the_usage() {
    let fixture = Fixture::new("a.moo", "");
    let cases: [&[&str]; 5] = [
        &[],
        &["a.moo"],
        &["a.moo", "pl", "--bogus"],
        &["a.moo", "pl", "-o"],
        &["a.moo", "pl", "--progress=yes"],
    ];
    for argv in cases {
        let (code, out, err) = run_in(&fixture.paths, &strings(argv));
        assert_eq!((code, out.as_str()), (2, ""), "{argv:?}");
        assert!(err.starts_with("usage: moosub-export"), "{err}");
        assert!(err.contains("moosub-export: error: "), "{err}");
    }
}

#[test]
fn help_goes_to_stdout_and_exits_0() {
    let fixture = Fixture::new("a.moo", "");
    let (code, out, err) = run_in(&fixture.paths, &strings(&["--help"]));
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.starts_with("usage: moosub-export"), "{out}");
}

#[test]
fn it_prints_each_path_written_one_a_line() {
    let fixture = Fixture::new("01.moo", &document(SCRIPTS, "twice(dy=7)"));
    let (code, out, err) = fixture.run(&[fixture.file("01.moo").to_str().unwrap(), "pl", "en"]);
    assert_eq!((code, err.as_str()), (0, ""));
    let expected: Vec<PathBuf> = ["01.pl.ass", "01.en.ass"]
        .iter()
        .map(|name| fixture.out().join(name))
        .collect();
    let printed: Vec<&str> = out.lines().collect();
    assert_eq!(
        printed,
        expected
            .iter()
            .map(|path| path.to_str().unwrap())
            .collect::<Vec<_>>()
    );
    let pl = fs::read_to_string(&expected[0]).unwrap();
    // the scripted line is its script's two events; its scripts are gone
    assert!(pl.contains("pl:Odcinek 1"), "{pl}");
    assert!(!pl.contains("[scripts]"), "{pl}");
    assert!(
        fs::read_to_string(&expected[1])
            .unwrap()
            .contains("en:Episode 1")
    );
}

#[test]
fn it_accepts_bsub_files_too() {
    let fixture = Fixture::new("01.bsub", &document(SCRIPTS, "twice"));
    let (code, out, _) = fixture.run(&[fixture.file("01.bsub").to_str().unwrap(), "pl"]);
    assert_eq!(code, 0);
    assert!(out.trim_end().ends_with("01.pl.ass"), "{out}");
}

#[test]
fn progress_counts_the_scripted_lines_over_every_language() {
    let fixture = Fixture::new("01.moo", &document(SCRIPTS, "twice"));
    let file = fixture.file("01.moo");
    let (code, out, err) = fixture.run(&[file.to_str().unwrap(), "pl", "en", "--progress"]);
    assert_eq!(code, 0);
    assert_eq!(out.lines().count(), 2);
    let expected: Vec<String> = (0..=4).map(|done| format!("progress {done} 4")).collect();
    assert_eq!(err.lines().collect::<Vec<_>>(), expected);
}

#[test]
fn a_document_without_scripts_has_nothing_to_count() {
    let fixture = Fixture::new(
        "01.moo",
        &document("", "twice").replace("  postprocess: twice\n", ""),
    );
    let file = fixture.file("01.moo");
    let (code, _, err) = fixture.run(&[file.to_str().unwrap(), "pl", "--progress"]);
    assert_eq!((code, err.as_str()), (0, "progress 0 0\n"));
}

#[test]
fn untrusted_scripts_fail_the_export_and_write_nothing() {
    let fixture = Fixture::new("01.moo", &document(SCRIPTS, "twice"));
    fixture.distrust();
    let file = fixture.file("01.moo");
    let (code, out, err) = fixture.run(&[file.to_str().unwrap(), "pl"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.starts_with("moosub-export: "), "{err}");
    assert!(err.contains("aren't trusted"), "{err}");
    assert!(!fixture.out().join("01.pl.ass").exists());
}

#[test]
fn scripts_trusted_before_run_without_trust_all() {
    let fixture = Fixture::new("01.moo", &document(SCRIPTS, "twice"));
    fixture.distrust();
    fs::write(
        fixture.paths.config_dir().join(TRUST_FILE),
        format!("{}\n", source_digest(SCRIPTS)),
    )
    .unwrap();
    let file = fixture.file("01.moo");
    let (code, _, err) = fixture.run(&[file.to_str().unwrap(), "pl"]);
    assert_eq!((code, err.as_str()), (0, ""));
}

#[test]
fn scripts_that_fail_stop_the_export() {
    let fixture = Fixture::new("01.moo", &document(SCRIPTS, "boom"));
    let file = fixture.file("01.moo");
    let (code, out, err) = fixture.run(&[file.to_str().unwrap(), "pl", "en"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.starts_with("moosub-export: "), "{err}");
    assert!(err.contains("kaboom"), "{err}");
    assert!(!fixture.out().join("01.pl.ass").exists());
}

#[test]
fn python_scripts_are_refused_with_the_way_out() {
    let python = "def twice(line, args):\n    return [line]";
    for file in ["01.bsub", "01.moo"] {
        let fixture = Fixture::new(file, &document(python, "twice"));
        let (code, out, err) = fixture.run(&[fixture.file(file).to_str().unwrap(), "pl"]);
        assert_eq!((code, out.as_str()), (1, ""), "{file}");
        assert!(err.contains("Python"), "{err}");
        assert!(err.contains("migrate"), "{err}");
    }
}

#[test]
fn what_cannot_be_exported_exits_1() {
    let fixture = Fixture::new("01.moo", &document(SCRIPTS, "twice"));
    let file = fixture.file("01.moo");
    let (code, _, err) = fixture.run(&[file.to_str().unwrap(), "de"]);
    assert_eq!(code, 1);
    assert!(err.contains("no de (has ja, pl, en)"), "{err}");
    let (code, _, err) = fixture.run(&[fixture.file("missing.moo").to_str().unwrap(), "pl"]);
    assert_eq!(code, 1);
    assert!(err.starts_with("moosub-export: "), "{err}");
}

/// The built program, not just `main`: its exit code and streams.
fn binary(config: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_moosub-export"))
        .args(args)
        .env("XDG_CONFIG_HOME", config)
        .env("XDG_STATE_HOME", config.join("state"))
        .env("XDG_CACHE_HOME", config.join("cache"))
        .output()
        .unwrap()
}

#[test]
fn the_binary_exits_with_the_codes() {
    let fixture = Fixture::new("01.moo", &document(SCRIPTS, "twice"));
    let config = fixture.dir.path().join("xdg");
    fs::create_dir_all(config.join("moosub")).unwrap();
    let settings = Settings {
        trust_all_scripts: true,
        ..Settings::default()
    };
    save_settings(&settings, &config.join("moosub/settings.txt")).unwrap();
    let file = fixture.file("01.moo");
    let out = fixture.out();
    let run = binary(
        &config,
        &[file.to_str().unwrap(), "pl", "-o", out.to_str().unwrap()],
    );
    assert_eq!(run.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(run.stdout).unwrap(),
        format!("{}\n", out.join("01.pl.ass").display())
    );
    assert_eq!(binary(&config, &[]).status.code(), Some(2));
    assert_eq!(
        binary(&config, &[file.to_str().unwrap(), "xx"])
            .status
            .code(),
        Some(1)
    );
}
