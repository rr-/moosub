//! `moosub-export` writes what the editor's `:export` writes.

use std::fs;

use moosub_app::{App, Options};
use moosub_core::config::Paths;
use moosub_export::cli::main;
use tempfile::TempDir;

const SCRIPTS: &str = r#"function twice(line, args)
  local dy = args.dy or 10
  return {
    {text = line.text},
    {text = line.language .. ":" .. line.text, layer = line.layer + 1, margin_v = dy},
  }
end"#;

const DOCUMENT: &str = "[Script Info]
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
SCRIPTS

[Events]

0:00:01.000 0:00:02.000 Sign | [title]
  ja: 第一話
  pl: Odcinek 1
  en: Episode 1
  postprocess: twice(dy=7)

0:00:03.000 0:00:04.000 Sign
  all: Mako
  postprocess: twice

0:00:05.000 0:00:06.000 Sign
  pl: A rather long line that autobreak may well want to break in two somewhere
  en: A plain line
";

/// `scripted`: the text has scripts, whose extra events say `LANG:` first.
fn same_bytes(file: &str, text: &str, scripted: bool) {
    let dir = TempDir::new().unwrap();
    let paths = Paths::under(&dir.path().join("config"));
    let source = dir.path().join(file);
    fs::write(&source, text).unwrap();
    // the default asks before running a document's scripts
    fs::create_dir_all(paths.config_dir()).unwrap();
    fs::write(
        paths.config_dir().join("settings.txt"),
        "trust_all_scripts = on\n",
    )
    .unwrap();
    let mut app = App::open(
        std::slice::from_ref(&source),
        Options {
            paths: Some(paths.clone()),
            ..Options::default()
        },
    )
    .unwrap();
    for language in ["pl", "en"] {
        let edited = dir.path().join(format!("edited-{language}.ass"));
        app.run(&format!("export {language} {}", edited.display()))
            .unwrap();
        let stem = source.file_stem().unwrap().to_str().unwrap();
        let argv: Vec<String> = [
            source.to_str().unwrap(),
            language,
            "-o",
            dir.path().to_str().unwrap(),
        ]
        .iter()
        .map(|&arg| arg.to_owned())
        .collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = main("moosub-export", &argv, Some(&paths), &mut out, &mut err);
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let exported = fs::read(dir.path().join(format!("{stem}.{language}.ass"))).unwrap();
        let edited = fs::read(&edited).unwrap();
        let shown = String::from_utf8_lossy(&edited);
        assert_eq!(
            shown.contains(&format!(",,{language}:")),
            scripted,
            "{shown}"
        );
        assert_eq!(
            String::from_utf8_lossy(&exported),
            String::from_utf8_lossy(&edited),
            "{file} {language}"
        );
    }
}

#[test]
fn a_scripted_document_comes_out_as_the_editor_writes_it() {
    same_bytes("scripted.moo", &DOCUMENT.replace("SCRIPTS", SCRIPTS), true);
}

#[test]
fn a_document_with_no_scripts_does_too() {
    let plain = DOCUMENT
        .replace("[scripts]\nSCRIPTS\n\n", "")
        .replace("  postprocess: twice(dy=7)\n", "")
        .replace("  postprocess: twice\n", "");
    same_bytes("plain.bsub", &plain, false);
}
