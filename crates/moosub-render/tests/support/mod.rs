//! The font the tests pin: Noto Sans by name, copied alone into a fonts
//! directory, so what libass and the outlines draw doesn't depend on
//! which sans fontconfig picks (bubblesub2's `test_outlines`, since
//! "pin the tests' font"). Without Noto Sans installed the font tests
//! say so and pass without checking, unless `MOOSUB_REQUIRE_FONTS` is set
//! (as CI should): then they fail.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use moosub_render::libass::FontSetup;

pub(crate) const FAMILY: &str = "Noto Sans";

/// A fonts directory named `name` (one per test, under cargo's temp dir)
/// holding only Noto Sans Regular, or `None` when it isn't installed.
pub(crate) fn pinned_font_dir(name: &str) -> Option<PathBuf> {
    let listed = Command::new("fc-list")
        .args(["--format", "%{file}\\n", "Noto Sans:style=Regular"])
        .output()
        .ok()
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .unwrap_or_default();
    let Some(font) = listed
        .lines()
        .find(|path| path.ends_with("NotoSans-Regular.ttf"))
    else {
        assert!(
            std::env::var_os("MOOSUB_REQUIRE_FONTS").is_none(),
            "MOOSUB_REQUIRE_FONTS is set, but NotoSans-Regular.ttf isn't installed"
        );
        eprintln!("no NotoSans-Regular.ttf: not checked (set MOOSUB_REQUIRE_FONTS to fail)");
        return None;
    };
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("fonts-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).ok()?;
    fs::copy(font, dir.join("font.ttf")).ok()?;
    Some(dir)
}

/// libass with the pinned font alone: no system fonts at all.
pub(crate) fn pinned_fonts(name: &str) -> Option<FontSetup> {
    let dir = pinned_font_dir(name)?;
    Some(FontSetup {
        system: false,
        default_family: c"Noto Sans".to_owned(),
        ..FontSetup::with_dir(Some(&dir))
    })
}

/// A 640x480 script with one style in the pinned font and `events`.
pub(crate) fn script(events: &str) -> String {
    format!(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 480\nWrapStyle: 0\n\
         ScaledBorderAndShadow: yes\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, \
         PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, \
         StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, \
         MarginL, MarginR, MarginV, Encoding\n\
         Style: Default,{FAMILY},32,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,\
         100,0,0,1,2,2,2,20,20,20,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, \
         MarginL, MarginR, MarginV, Effect, Text\n{events}"
    )
}
