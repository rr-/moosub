//! Port of `burned_commands.py`: `:burned`, the languages a line's text is
//! already on screen in (see [`crate::burned`]).

use std::fmt::Write as _;

use crate::bsub_format::valid_language;
use crate::burned::{NONE, burned_languages, parse_field};
use crate::cmd::util::failed;
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, Handler, ParseArgs, Registry, Spec};

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.register_all([(
        Spec::new("burned").takes_range().describe(
            "show or set the languages the lines' text is on screen in \
                 (ja, ja en); - for none, auto for the document's Burned In",
        ),
        Handler::edit(Burned),
    )])
}

struct Burned;

impl ParseArgs for Burned {
    type Args<'a> = Argv<'a>;

    fn parse<'a>(&self, argv: Argv<'a>) -> Result<Argv<'a>, String> {
        Ok(argv)
    }
}

/// The language codes in `argv`, split on commas and spaces.
fn codes(argv: Argv<'_>) -> impl Iterator<Item = &str> {
    argv.iter()
        .flat_map(|word| word.split([',', ' ']))
        .filter(|code| !code.is_empty())
}

impl Edit for Burned {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, argv: Argv<'_>) -> CommandResult {
        let (document, editor, _) = cx.parts();
        let document = document.ok_or(CommandError::NoDocument)?;
        let indices = document.subs.target_indices();
        let Some(&first) = indices.first() else {
            return Err(failed("No line"));
        };
        let given = codes(argv).next().is_some();
        if given {
            let burned = match (codes(argv).next(), codes(argv).nth(1)) {
                (Some("auto"), None) => String::new(),
                (Some(NONE), None) => NONE.to_owned(),
                _ => {
                    let mut unique: Vec<&str> = Vec::new();
                    let mut bad = String::new();
                    for code in codes(argv) {
                        if !valid_language(code) {
                            if !bad.is_empty() {
                                bad.push(' ');
                            }
                            bad.push_str(code);
                        } else if !unique.contains(&code) {
                            unique.push(code);
                        }
                    }
                    if !bad.is_empty() {
                        return Err(failed(format!("Not a language: {bad}")));
                    }
                    unique.join(", ")
                }
            };
            for &index in &indices {
                if document.subs.line(index).extras().burned != burned {
                    let line = document.subs.line_mut(index);
                    line.extras_mut().burned.clone_from(&burned);
                }
            }
        }
        let line = document.subs.line(first);
        let languages: Vec<String> = burned_languages(document, line).into_iter().collect();
        let source = if parse_field(&line.extras().burned).is_some() {
            "this line"
        } else {
            "Burned In"
        };
        let mut message = String::new();
        if given && indices.len() > 1 {
            write!(message, "{} lines: ", indices.len()).expect("a String takes writes");
        }
        let shown = if languages.is_empty() {
            "nowhere".to_owned()
        } else {
            languages.join(", ")
        };
        write!(message, "On screen in: {shown} (by {source})").expect("a String takes writes");
        editor.flash(message);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::cmd::media::fixture::Machine;
    use crate::document::Selection;

    fn burned(m: &Machine) -> Vec<String> {
        let subs = &m.core.documents.active().unwrap().document.subs;
        subs.iter()
            .map(|line| line.extras().burned.clone())
            .collect()
    }

    #[test]
    fn it_shows_then_sets_the_current_line() {
        let mut m = Machine::new(6);
        m.ex("burned");
        assert_eq!(m.flash(), "On screen in: nowhere (by Burned In)");
        m.ex("burned ja, en");
        assert_eq!(m.flash(), "On screen in: en, ja (by this line)");
        assert_eq!(burned(&m)[0], "ja, en");
        m.ex("burned -");
        assert_eq!(burned(&m)[0], "-");
        assert_eq!(m.flash(), "On screen in: nowhere (by this line)");
        m.ex("burned auto");
        assert_eq!(burned(&m)[0], "");
        m.ex("burned j!");
        assert_eq!(m.flash(), "Not a language: j!");
        assert_eq!(burned(&m)[0], "", "nothing was set");
    }

    #[test]
    fn codes_are_deduplicated_in_order() {
        let mut m = Machine::new(1);
        m.ex("burned pl,ja pl en,ja");
        assert_eq!(burned(&m)[0], "pl, ja, en");
    }

    #[test]
    fn a_range_and_the_selection_are_set_together() {
        let mut m = Machine::new(4);
        m.ex("2,3burned ja");
        assert_eq!(burned(&m), ["", "ja", "ja", ""]);
        assert_eq!(m.flash(), "2 lines: On screen in: ja (by this line)");
        let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
        subs.selection = Some(Selection::with_indices(0, 3, vec![0, 3]));
        m.ex("burned -");
        assert_eq!(burned(&m), ["-", "ja", "ja", "-"]);
    }

    #[test]
    fn the_headers_decide_for_a_line_without_its_own() {
        let mut m = Machine::new(1);
        let document = &mut m.core.documents.active_mut().unwrap().document;
        document
            .script_info
            .insert("Burned In ja", "Mako".to_owned());
        document.subs.line_mut(0).actor = "Mako".to_owned();
        m.ex("burned");
        assert_eq!(m.flash(), "On screen in: ja (by Burned In)");
    }

    #[test]
    fn no_line_is_said() {
        let mut m = Machine::new(0);
        m.ex("burned ja");
        assert_eq!(m.flash(), "No line");
    }
}
