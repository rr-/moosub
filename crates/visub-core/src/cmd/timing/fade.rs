//! Port of `bubblesub2/commands/fade_commands.py`: `:fade in|out|both MS
//! [--color black|white|RRGGBB]` fades the selected (or ranged) lines from
//! or into a colour with a `\t` animation of the primary, outline and
//! shadow colours, back to / from the colours of each line's own style.
//! Without `--color` the fade is to or from black (`101010`, as the old
//! plugin had it). A line whose style is missing fades from or to white
//! text with black outline and shadow.
//!
//! Differences from Python: the styles in effect are read through an
//! include cache of the command's own, since a command has no shared one.

use std::fmt::Write as _;

use crate::ass::ass_color_to_rgb_hex;
use crate::cmd::ArgError;
use crate::cmd::util::failed;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::includes::IncludeCache;
use crate::state::VimMode;

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<Fade>()?;
    Ok(())
}

const BLACK: &str = "101010";

/// The colours a line without its style fades from or to.
const FALLBACK: Colors<'static> = Colors {
    primary: "FFFFFF",
    outline: "000000",
    back: "000000",
};

/// `black`, `white`, `RRGGBB` or `#RRGGBB` as upper-case `RRGGBB`.
fn parse_fade_color(text: &str) -> Result<String, ArgError> {
    match text.to_lowercase().as_str() {
        "black" => return Ok(BLACK.to_owned()),
        "white" => return Ok("FFFFFF".to_owned()),
        _ => {}
    }
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ArgError::Invalid(format!("unknown color '{text}'")));
    }
    Ok(digits.to_uppercase())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FadeMode {
    In,
    Out,
    Both,
}

/// A line's primary, outline and shadow colours, as `RRGGBB`.
#[derive(Debug, Clone, Copy)]
struct Colors<'a> {
    primary: &'a str,
    outline: &'a str,
    back: &'a str,
}

impl Colors<'_> {
    /// `\1c&HBBGGRR&\3c...\4c...`.
    fn write_tags(self, out: &mut String) {
        for (number, rgb) in [(1, self.primary), (3, self.outline), (4, self.back)] {
            let (red, green, blue) = (&rgb[0..2], &rgb[2..4], &rgb[4..6]);
            let _ = write!(out, r"\{number}c&H{blue}{green}{red}&");
        }
    }
}

/// The override blocks to put in front of a line's text.
fn fade_prefix(
    own: Colors<'_>,
    mode: FadeMode,
    color: &str,
    duration_ms: i64,
    line_ms: i64,
) -> String {
    let flat = Colors {
        primary: color,
        outline: color,
        back: color,
    };
    let mut prefix = String::new();
    if mode != FadeMode::Out {
        prefix.push('{');
        flat.write_tags(&mut prefix);
        let _ = write!(prefix, r"\t(0,{duration_ms},");
        own.write_tags(&mut prefix);
        prefix.push_str(")}");
    }
    if mode != FadeMode::In {
        let start = (line_ms - duration_ms).max(0);
        let _ = write!(prefix, r"{{\t({start},{line_ms},");
        flat.write_tags(&mut prefix);
        prefix.push_str(")}");
    }
    prefix
}

#[derive(Debug)]
struct FadeArgs {
    mode: FadeMode,
    duration_ms: i64,
    color: String,
}

#[derive(Default)]
struct Fade;

command!(
    Fade,
    AsEdit,
    "fade",
    "fade the subtitles in or out of black or white (:fade in 300)",
    takes_range
);

impl ParseArgs for Fade {
    type Args<'a> = FadeArgs;

    fn parse(&self, argv: Argv<'_>) -> Result<FadeArgs, ArgError> {
        let mut color = None;
        let mut positional = Vec::with_capacity(2);
        let mut words = argv.iter();
        while let Some(word) = words.next() {
            match word {
                "-c" | "--color" => {
                    let value = words.next().ok_or_else(|| {
                        ArgError::Invalid("argument --color: expected one argument".to_owned())
                    })?;
                    color = Some(parse_fade_color(value)?);
                }
                _ => match word.strip_prefix("--color=") {
                    Some(value) => color = Some(parse_fade_color(value)?),
                    None => positional.push(word),
                },
            }
        }
        let [mode, duration] = positional[..] else {
            return Err(ArgError::Invalid(
                "expected a mode (in, out or both) and a duration in ms".to_owned(),
            ));
        };
        let mode = match mode {
            "in" => FadeMode::In,
            "out" => FadeMode::Out,
            "both" => FadeMode::Both,
            _ => {
                return Err(ArgError::Invalid(format!(
                    "invalid mode '{mode}' (choose from in, out, both)"
                )));
            }
        };
        let duration_ms = duration
            .parse()
            .map_err(|_| ArgError::Invalid(format!("invalid duration '{duration}'")))?;
        Ok(FadeArgs {
            mode,
            duration_ms,
            color: color.unwrap_or_else(|| BLACK.to_owned()),
        })
    }
}

impl Edit for Fade {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: FadeArgs) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        if document.subs.is_empty() {
            return Ok(());
        }
        if args.duration_ms <= 0 {
            return Err(failed("fade duration must be positive"));
        }
        let indices = document.subs.target_indices();
        if indices.is_empty() {
            return Ok(());
        }
        let styles: Vec<(String, [String; 3])> = IncludeCache::new()
            .styles_in_effect(document)
            .into_iter()
            .map(|style| {
                let colors = [
                    &style.primary_colour,
                    &style.outline_colour,
                    &style.back_colour,
                ]
                .map(|value| ass_color_to_rgb_hex(value));
                (style.name, colors)
            })
            .collect();
        let subs = &mut document.subs;
        for &index in &indices {
            let line = subs.line(index);
            let own = styles
                .iter()
                .find(|(name, _)| **name == *line.style)
                .map_or(FALLBACK, |(_, [primary, outline, back])| Colors {
                    primary,
                    outline,
                    back,
                });
            let prefix = fade_prefix(
                own,
                args.mode,
                &args.color,
                args.duration_ms,
                line.end_time_ms - line.start_time_ms,
            );
            subs.line_mut(index).text.insert_str(0, &prefix);
        }
        editor.set_mode(VimMode::Normal);
        editor.flash(format!("faded {} lines", indices.len()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::cmd::testing::{ex, setup, texts};
    use crate::document::AssStyle;
    use crate::session::Core;

    const OWN: &str = r"\1c&H0000FF&\3c&HFFFFFF&\4c&H000000&";

    /// Lines `line 0`.. running 0-5000, 10000-15000..., in `style`; the
    /// document has style `Red`: red text, white outline, black shadow.
    fn machine(style: &str) -> (Core, Registry) {
        let (mut core, registry) = setup(3);
        let document = &mut core.documents.active_mut().unwrap().document;
        document.styles.push(AssStyle {
            name: "Red".to_owned(),
            primary_colour: "&H000000FF".to_owned(),
            outline_colour: "&H00FFFFFF".to_owned(),
            back_colour: "&H00000000".to_owned(),
            ..AssStyle::default()
        });
        let style: Arc<str> = style.into();
        for (index, start) in (0..3).zip((0..).step_by(10_000)) {
            let line = document.subs.line_mut(index);
            line.text = format!("line {index}");
            line.style = Arc::clone(&style);
            line.start_time_ms = start;
            line.end_time_ms = start + 5000;
        }
        (core, registry)
    }

    #[test]
    fn fade_writes_animation_from_the_lines_style() {
        let flat = r"\1c&H101010&\3c&H101010&\4c&H101010&";
        let cases = [
            ("fade in 300", format!(r"{{{flat}\t(0,300,{OWN})}}line 0")),
            ("fade out 300", format!(r"{{\t(4700,5000,{flat})}}line 0")),
            (
                "fade in 300 --color white",
                format!(r"{{\1c&HFFFFFF&\3c&HFFFFFF&\4c&HFFFFFF&\t(0,300,{OWN})}}line 0"),
            ),
            (
                "fade out 9000 -c #ff8000",
                r"{\t(0,5000,\1c&H0080FF&\3c&H0080FF&\4c&H0080FF&)}line 0".to_owned(),
            ),
            (
                "fade both 100",
                format!(r"{{{flat}\t(0,100,{OWN})}}{{\t(4900,5000,{flat})}}line 0"),
            ),
        ];
        for (command, expected) in cases {
            let (mut core, registry) = machine("Red");
            ex(&mut core, &registry, command);
            assert_eq!(
                texts(&core)[..2],
                [expected, "line 1".to_owned()],
                "{command}"
            );
        }
    }

    #[test]
    fn missing_style_falls_back_to_white_on_black() {
        let (mut core, registry) = machine("Nope");
        ex(&mut core, &registry, "fade in 200");
        assert!(
            texts(&core)[0].ends_with(r"\t(0,200,\1c&HFFFFFF&\3c&H000000&\4c&H000000&)}line 0")
        );
    }

    #[test]
    fn range_fades_every_line_in_it_in_one_undo_step() {
        let (mut core, registry) = machine("Red");
        ex(&mut core, &registry, "%fade in 300");
        assert!(texts(&core).iter().all(|text| text.starts_with('{')));
        assert_eq!(core.editor.flash.as_deref(), Some("faded 3 lines"));
        ex(&mut core, &registry, "undo");
        assert_eq!(texts(&core), ["line 0", "line 1", "line 2"]);
    }

    #[test]
    fn bad_arguments_change_nothing() {
        for command in ["fade in 0", "fade in 100 -c nope", "fade up 5", "fade in"] {
            let (mut core, registry) = machine("Red");
            ex(&mut core, &registry, command);
            assert_eq!(texts(&core)[0], "line 0", "{command}");
            assert!(core.editor.flash.is_some(), "{command}");
        }
    }
}
