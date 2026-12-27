//! `moosub.furigana`: the readings of Japanese text, for scripts that lay
//! ruby out (port of `bubblesub2/furigana.py`; the dictionary is core's
//! `furigana_dict`).

use mlua::Value;
use moosub_core::furigana::{self, Morphology};
use moosub_core::furigana_dict::{self, SharedMorphology};

use crate::api::{Class, Group, Scope, lua_api, lua_fields};

/// The furigana function, in `moosub` for scripts and plugins alike.
pub(crate) const FURIGANA: Group = Group {
    title: "Furigana",
    module: "moosub",
    doc: "Readings for the kanji of Japanese text, to lay ruby out above it. \
          They come from the same dictionary and algorithm the grid's \
          furigana strip uses (UniDic, through a MeCab-compatible \
          analyzer), so a script's ruby reads as the editor's. The \
          dictionary is downloaded by turning the `furigana` setting on; \
          until it is there, and in a build without furigana, \
          `moosub.furigana` returns nil.",
    aliases: &[],
    fields: &[],
    classes: &[Class {
        name: "moosub.Ruby",
        scope: Scope::Both,
        since: 3,
        doc: "A reading over a stretch of text: `reading` goes above \
              `text:sub(start, last)`.",
        fields: lua_fields![scope Both since 3;
            /// The first byte of the stretch, 1-based.
            start: "integer",
            /// The last byte of the stretch, inclusive.
            last: "integer",
            /// The reading, in hiragana.
            reading: "string",
        ],
        methods: &[],
    }],
    functions: lua_api! {
        /// The readings of a text's kanji, in order.
        ///
        /// One entry per word that has a reading, without its okurigana:
        /// 食べる gives `た` over 食 alone. `start` and `last` are byte
        /// positions of `text`, 1-based and inclusive, as `string.sub`
        /// takes them. Words the dictionary does not know get none, and a
        /// text without kanji gives an empty table.
        fn "moosub.furigana"(
            /// The text to read, such as a line's text without its tags.
            text: "string",
        ) -> (
            /// The readings in hiragana; nil when the dictionary is not
            /// available.
            rubies: "moosub.Ruby[]?",
        )
        errors "When `text` is neither a string nor a number."
        example r#"local rubies = moosub.furigana("食べる")
-- rubies[1] == { start = 1, last = 3, reading = "た" }
if rubies then
  for _, ruby in ipairs(rubies) do
    print(("食べる"):sub(ruby.start, ruby.last), ruby.reading)
  end
end"#
        scope Both since 3
        = |lua, _| {
            let read = lua.create_function(|lua, text: mlua::String| {
                if !SharedMorphology.available() && !furigana_dict::load_present() {
                    return Ok(Value::Nil);
                }
                let text = text.to_str()?;
                let rubies = lua.create_table()?;
                for ruby in furigana::read(&SharedMorphology, &text) {
                    let entry = lua.create_table_with_capacity(0, 3)?;
                    entry.set("start", ruby.start + 1)?;
                    entry.set("last", ruby.end)?;
                    entry.set("reading", ruby.reading)?;
                    rubies.push(entry)?;
                }
                Ok(Value::Table(rubies))
            })?;
            Ok(Value::Function(read))
        };
    },
};

#[cfg(test)]
mod tests {
    use mlua::{Lua, Value};

    use crate::api::{InstallCx, moosub_table};

    #[test]
    fn without_a_dictionary_there_are_no_readings() {
        let lua = Lua::new();
        let moosub = moosub_table(&lua, &InstallCx::SCRIPT).expect("the moosub table");
        let furigana: mlua::Function = moosub.get("furigana").expect("declared");
        let rubies: Value = furigana.call("食べる").expect("calls");
        assert!(rubies.is_nil());
    }
}
