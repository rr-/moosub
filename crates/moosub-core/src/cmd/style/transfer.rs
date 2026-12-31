//! `:lang_copy`, `:lang_move` and `:lang_swap`: text from one language
//! of a multilingual document to another (or to and from the notes), on
//! the selected lines or the current one, or an ex range.
//!
//! A line without text in the language copied or moved from is left as
//! it is, so `:%lang_copy ja en` fills nothing in with blanks.

use std::borrow::Cow;

use crate::cmd::util::failed;
use crate::cmd::{ArgError, Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry};
use crate::document::Document;
use crate::document::languages::{NOTE, arrange};
use crate::editor::Editor;

const NOT_MULTILINGUAL: &str = "the document has a single language: :language adds one";

pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<LangCopy>()?;
    registry.add::<LangMove>()?;
    registry.add::<LangSwap>()?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transfer {
    Copy,
    Move,
    Swap,
}

impl Transfer {
    const fn done(self) -> &'static str {
        match self {
            Self::Copy => "copied",
            Self::Move => "moved",
            Self::Swap => "swapped",
        }
    }
}

/// `from` and `to`, each a language of the document or `note`.
fn parse_pair(argv: Argv<'_>) -> Result<(&str, &str), ArgError> {
    match (argv.get(0), argv.get(1), argv.get(2)) {
        (Some(from), Some(to), None) if from != to => Ok((from, to)),
        _ => Err(ArgError::Missing(
            "two different languages (or note)".to_owned(),
        )),
    }
}

/// What `:ref` offers too: the editor knows no document's languages here.
fn language_candidates() -> Vec<Cow<'static, str>> {
    ["ja", "pl", "en", NOTE]
        .into_iter()
        .map(Cow::Borrowed)
        .collect()
}

/// Does `transfer` from `from` to `to` on the target lines; how many
/// lines changed.
fn run_transfer(
    document: &mut Document,
    transfer: Transfer,
    from: &str,
    to: &str,
) -> Result<usize, CommandError> {
    let Some(view) = document.view.clone() else {
        return Err(failed(NOT_MULTILINGUAL));
    };
    for code in [from, to] {
        if code != NOTE && !document.languages.iter().any(|have| have == code) {
            let languages = document.languages.join(" ");
            return Err(failed(format!(
                "no language {code} (languages: {languages}; :language {code} adds it)"
            )));
        }
    }
    let Some((first, last)) = document.subs.effective_range() else {
        return Err(failed("no lines"));
    };
    let mut changed = 0;
    for index in first..=last {
        let line = document.subs.line(index);
        let source = line.text_in(from).to_owned();
        let target = line.text_in(to).to_owned();
        let (new_from, new_to) = match transfer {
            Transfer::Copy => (source.clone(), source.clone()),
            Transfer::Move => (String::new(), source.clone()),
            Transfer::Swap => (target.clone(), source.clone()),
        };
        let unchanged = new_from == source && new_to == target;
        if unchanged || transfer != Transfer::Swap && source.is_empty() {
            continue;
        }
        let mut contents = line.contents();
        contents.insert(from.to_owned(), new_from);
        contents.insert(to.to_owned(), new_to);
        contents.retain(|_, text| !text.is_empty());
        arrange(document.subs.line_mut(index), &view, contents);
        changed += 1;
    }
    Ok(changed)
}

fn run(cx: &mut Cx<'_>, transfer: Transfer, (from, to): (&str, &str)) -> CommandResult {
    let document = cx.document()?;
    let changed = run_transfer(document, transfer, from, to)?;
    let lines = if changed == 1 { "line" } else { "lines" };
    let (_, editor, _) = cx.parts();
    editor.flash(format!(
        "{} {from} to {to} on {changed} {lines}",
        transfer.done()
    ));
    Ok(())
}

macro_rules! transfer_command {
    ($type:ident, $transfer:expr, $name:literal, $usage:literal, $description:literal) => {
        #[derive(Default)]
        struct $type;

        command!(
            $type,
            AsEdit,
            $name,
            $description,
            usage($usage),
            takes_range
        );

        impl ParseArgs for $type {
            type Args<'a> = (&'a str, &'a str);

            fn parse<'a>(&self, argv: Argv<'a>) -> Result<(&'a str, &'a str), ArgError> {
                parse_pair(argv)
            }

            fn arg_candidates(&self, _: &Editor) -> Vec<Cow<'static, str>> {
                language_candidates()
            }
        }

        impl Edit for $type {
            fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: (&str, &str)) -> CommandResult {
                run(cx, $transfer, args)
            }
        }
    };
}

transfer_command!(
    LangCopy,
    Transfer::Copy,
    "lang_copy",
    "lang_copy FROM TO",
    "copy the selected lines' text in one language (or the note) to another"
);
transfer_command!(
    LangMove,
    Transfer::Move,
    "lang_move",
    "lang_move FROM TO",
    "move the selected lines' text in one language (or the note) to another, leaving the first empty"
);
transfer_command!(
    LangSwap,
    Transfer::Swap,
    "lang_swap",
    "lang_swap A B",
    "swap the selected lines' texts in two languages (or a language and the note)"
);

#[cfg(test)]
mod tests {
    use crate::bsub_format::parse_bsub;
    use crate::cmd::testing::{ex, setup};
    use crate::session::Core;

    const DOCUMENT: &str = "\
[Script Info]
Languages: ja, en
Editing: en
Side Column: note

[Events]

0:00:00.000 0:00:02.000 Default
  ja: おはよう。
  note: morning

0:00:02.000 0:00:04.000 Default
  ja: いいえ。
  en: No.

0:00:04.000 0:00:06.000 Default
  en: Only English.
";

    fn open() -> (Core, crate::cmd::Registry) {
        let (mut core, registry) = setup(1);
        core.documents.active_mut().unwrap().document = parse_bsub(DOCUMENT, None).unwrap();
        (core, registry)
    }

    fn texts(core: &Core, language: &str) -> Vec<String> {
        let subs = &core.documents.active().unwrap().document.subs;
        subs.iter()
            .map(|line| line.text_in(language).to_owned())
            .collect()
    }

    fn flash(core: &Core) -> &str {
        core.editor.flash.as_deref().unwrap_or_default()
    }

    #[test]
    fn copy_fills_the_range_and_skips_lines_without_the_source() {
        let (mut core, registry) = open();
        ex(&mut core, &registry, "%lang_copy ja en");
        assert_eq!(flash(&core), "copied ja to en on 2 lines");
        assert_eq!(
            texts(&core, "en"),
            ["おはよう。", "いいえ。", "Only English."]
        );
        assert_eq!(texts(&core, "ja"), ["おはよう。", "いいえ。", ""]);
    }

    #[test]
    fn move_and_swap_take_the_note_too() {
        let (mut core, registry) = open();
        ex(&mut core, &registry, "lang_move note en");
        assert_eq!(texts(&core, "en")[0], "morning");
        assert_eq!(texts(&core, "note")[0], "");
        ex(&mut core, &registry, "%lang_swap ja en");
        assert_eq!(texts(&core, "ja"), ["morning", "No.", "Only English."]);
        assert_eq!(texts(&core, "en"), ["おはよう。", "いいえ。", ""]);
    }

    #[test]
    fn a_language_the_document_lacks_is_refused() {
        let (mut core, registry) = open();
        ex(&mut core, &registry, "lang_copy ja pl");
        assert_eq!(
            flash(&core),
            "no language pl (languages: ja en; :language pl adds it)"
        );
        ex(&mut core, &registry, "lang_copy ja ja");
        assert!(
            flash(&core).contains("two different languages"),
            "{}",
            flash(&core)
        );
    }
}
