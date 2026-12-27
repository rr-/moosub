//! Port of `bubblesub2/furigana.py`: the readings of the kanji in
//! Japanese text, for showing above it (the `furigana` setting).
//!
//! Python gets the readings from `MeCab`'s analysis of the whole text
//! (fugashi with UniDic-lite), so a kanji is read in its context; words
//! the dictionary doesn't know (names, mostly) get none. Here the
//! analyzer is a [`Morphology`], which a frontend backs with a
//! dictionary, and which tests fake: moosub-core carries no dictionary.
//! With none, [`Furigana::readings`] has nothing to say.
//!
//! Differences from Python: a [`Ruby`] counts bytes of the text, not
//! characters, so `&text[ruby.start..ruby.end]` is what it goes above;
//! the cache of recent texts is a plain map that starts over when full.

use std::collections::HashMap;
use std::rc::Rc;

/// How many texts' readings are kept (Python's `lru_cache` size).
const CACHE_SIZE: usize = 4096;

/// 一 and 二 counting something with a native (wago) word are read the
/// native way, which `MeCab` misses when it splits them: 一粒 ひとつぶ, not
/// いちつぶ; 二切れ ふたきれ (一回 いちかい stays: 回 is Sino-Japanese).
const NATIVE_NUMERALS: [(char, &str); 2] = [('一', "ひと"), ('二', "ふた")];

/// `reading` goes above `text[start..end]` (byte offsets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ruby {
    pub start: usize,
    pub end: usize,
    pub reading: String,
}

/// One word of an analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word<'t> {
    /// The word as the text spells it.
    pub surface: &'t str,
    /// The dictionary's reading in katakana; `None` when it has none.
    pub kana: Option<String>,
    /// Whether it is a native (wago) word.
    pub native: bool,
}

/// What reads text: Python's fugashi tagger.
pub trait Morphology {
    /// Whether there is a dictionary to read with.
    fn available(&self) -> bool;

    /// The words of `text`, in order, written over `out`. The surfaces
    /// are slices of `text`.
    fn analyze<'t>(&self, text: &'t str, out: &mut Vec<Word<'t>>);
}

/// Kanji, and the marks that stand in for them (々 repeats the one
/// before).
pub fn is_kanji(character: char) -> bool {
    matches!(character,
        '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '々' | '〆' | 'ヵ' | 'ヶ')
}

fn has_kanji(text: &str) -> bool {
    text.chars().any(is_kanji)
}

/// Katakana to hiragana: the same letters, 0x60 code points apart.
fn hiragana_char(character: char) -> char {
    match character {
        '\u{30A1}'..='\u{30F6}' => char::from_u32(u32::from(character) - 0x60).unwrap_or(character),
        other => other,
    }
}

pub fn hiragana(text: &str) -> String {
    text.chars().map(hiragana_char).collect()
}

/// Reads kanji with a [`Morphology`], remembering what it read.
pub struct Furigana<M> {
    morphology: M,
    cache: HashMap<Box<str>, Rc<[Ruby]>>,
    /// What a text with no readings gets, shared.
    none: Rc<[Ruby]>,
}

impl<M: Morphology> Furigana<M> {
    pub fn new(morphology: M) -> Self {
        Self {
            morphology,
            cache: HashMap::new(),
            none: Rc::from([]),
        }
    }

    /// Whether there are readings to be had at all.
    pub fn available(&self) -> bool {
        self.morphology.available()
    }

    /// The readings of `text`'s kanji, one per word that has any,
    /// without its kana (食べる gets た over 食); none without a
    /// dictionary.
    pub fn readings(&mut self, text: &str) -> Rc<[Ruby]> {
        if !has_kanji(text) || !self.morphology.available() {
            return Rc::clone(&self.none);
        }
        if let Some(kept) = self.cache.get(text) {
            return Rc::clone(kept);
        }
        let rubies: Rc<[Ruby]> = read(&self.morphology, text).into();
        if self.cache.len() >= CACHE_SIZE {
            self.cache.clear();
        }
        self.cache.insert(text.into(), Rc::clone(&rubies));
        rubies
    }
}

impl<M> std::fmt::Debug for Furigana<M> {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Furigana")
            .field("cached", &self.cache.len())
            .finish_non_exhaustive()
    }
}

/// The readings of `text`, as [`Furigana::readings`] works them out
/// (for a caller that keeps its own cache or none).
pub fn read(morphology: &impl Morphology, text: &str) -> Vec<Ruby> {
    let mut words = Vec::new();
    morphology.analyze(text, &mut words);
    let mut rubies = Vec::new();
    let mut position = 0;
    for (index, word) in words.iter().enumerate() {
        let Some(offset) = text[position..].find(word.surface) else {
            continue;
        };
        let start = position + offset;
        position = start + word.surface.len();
        if !has_kanji(word.surface) {
            continue;
        }
        let Some(kana) = word.kana.as_deref().filter(|kana| *kana != "*") else {
            continue;
        };
        let mut reading = hiragana(kana);
        if let Some(following) = words.get(index + 1)
            && let Some(native) = native_numeral(word.surface)
            && following.native
            && text[position..].starts_with(following.surface)
        {
            native.clone_into(&mut reading);
        }
        if let Some((head, tail, core)) = without_okurigana(word.surface, &reading) {
            let surface = word.surface;
            let head_bytes: usize = surface.chars().take(head).map(char::len_utf8).sum();
            let tail_bytes: usize = surface.chars().rev().take(tail).map(char::len_utf8).sum();
            rubies.push(Ruby {
                start: start + head_bytes,
                end: start + surface.len() - tail_bytes,
                reading: core,
            });
        }
    }
    rubies
}

/// What 一 or 二 alone is read before a native word.
fn native_numeral(surface: &str) -> Option<&'static str> {
    let mut characters = surface.chars();
    let (first, rest) = (characters.next()?, characters.next());
    if rest.is_some() {
        return None;
    }
    NATIVE_NUMERALS
        .iter()
        .find(|(numeral, _)| *numeral == first)
        .map(|(_, reading)| *reading)
}

/// Trims the kana `surface` and `reading` share at either end: (kana
/// before, kana after, the reading of what's left), counted in
/// characters; `None` when the reading doesn't fit around them.
fn without_okurigana(surface: &str, reading: &str) -> Option<(usize, usize, String)> {
    let plain: Vec<char> = surface.chars().map(hiragana_char).collect();
    let reading: Vec<char> = reading.chars().collect();
    let shared = |from_plain: usize, from_reading: usize| {
        plain[from_plain] == reading[from_reading] && !is_kanji(plain[from_plain])
    };
    let mut head = 0;
    while head + 1 < plain.len() && head < reading.len() && shared(head, head) {
        head += 1;
    }
    let mut tail = 0;
    while tail + head + 1 < plain.len()
        && tail + head < reading.len()
        && shared(plain.len() - 1 - tail, reading.len() - 1 - tail)
    {
        tail += 1;
    }
    let core: String = reading[head..reading.len() - tail].iter().collect();
    (!core.is_empty()).then_some((head, tail, core))
}

#[cfg(test)]
mod tests {
    use super::*;

    // test_furigana.py. A dictionary of the few words the cases use
    // stands in for `MeCab`: (surface, katakana reading, native).
    const LEXICON: &[(&str, &str, bool)] = &[
        ("魔法", "マホウ", false),
        ("国", "クニ", true),
        ("食べる", "タベル", true),
        ("今度", "コンド", false),
        ("見つから", "ミツカラ", true),
        ("城", "シロ", true),
        ("帰り", "カエリ", true),
        ("一", "イチ", false),
        ("二", "ニ", false),
        ("粒", "ツブ", true),
        ("涙", "ナミダ", true),
        ("切れ", "キレ", true),
        ("回", "カイ", false),
    ];

    /// Longest dictionary word at each place; any other character alone
    /// and unread.
    struct Lexicon {
        available: bool,
    }

    impl Morphology for Lexicon {
        fn available(&self) -> bool {
            self.available
        }

        fn analyze<'t>(&self, text: &'t str, out: &mut Vec<Word<'t>>) {
            let mut at = 0;
            while at < text.len() {
                let rest = &text[at..];
                let known = LEXICON
                    .iter()
                    .filter(|(surface, ..)| rest.starts_with(surface))
                    .max_by_key(|(surface, ..)| surface.len());
                let (surface, kana, native) = match known {
                    Some(&(surface, kana, native)) => (&rest[..surface.len()], Some(kana), native),
                    None => (
                        &rest[..rest.chars().next().unwrap().len_utf8()],
                        None,
                        false,
                    ),
                };
                at += surface.len();
                out.push(Word {
                    surface,
                    kana: kana.map(str::to_owned),
                    native,
                });
            }
        }
    }

    fn shown(text: &str) -> Vec<(String, String)> {
        let mut furigana = Furigana::new(Lexicon { available: true });
        furigana
            .readings(text)
            .iter()
            .map(|ruby| (text[ruby.start..ruby.end].to_owned(), ruby.reading.clone()))
            .collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected
            .iter()
            .map(|&(text, reading)| (text.to_owned(), reading.to_owned()))
            .collect()
    }

    #[test]
    fn each_kanji_word_is_read() {
        let cases: &[(&str, &[(&str, &str)])] = &[
            ("魔法の国", &[("魔法", "まほう"), ("国", "くに")]),
            ("食べる", &[("食", "た")]), // okurigana stays bare
            (
                "今度は見つからないように。",
                &[("今度", "こんど"), ("見", "み")],
            ),
            ("お城を帰りなさい", &[("城", "しろ"), ("帰", "かえ")]),
            ("マーコ、どうしたの", &[]), // no kanji, nothing to read
            // 一 and 二 before a native word read the native way
            (
                "一粒涙がこぼれちゃうのよ",
                &[("一", "ひと"), ("粒", "つぶ"), ("涙", "なみだ")],
            ),
            ("二切れ", &[("二", "ふた"), ("切", "き")]),
            ("一回", &[("一", "いち"), ("回", "かい")]),
        ];
        for (text, expected) in cases {
            assert_eq!(shown(text), pairs(expected), "{text}");
        }
    }

    #[test]
    fn positions_are_in_the_original_text() {
        let mut furigana = Furigana::new(Lexicon { available: true });
        let found = furigana.readings("あの国");
        // 3 bytes a character
        assert_eq!(
            *found,
            [Ruby {
                start: 6,
                end: 9,
                reading: "くに".to_owned()
            }]
        );
    }

    #[test]
    fn no_readings_without_a_dictionary() {
        let mut furigana = Furigana::new(Lexicon { available: false });
        assert!(!furigana.available());
        assert!(furigana.readings("魔法使い").is_empty());
    }

    #[test]
    fn a_text_read_twice_is_read_once() {
        let mut furigana = Furigana::new(Lexicon { available: true });
        let first = furigana.readings("魔法の国");
        let second = furigana.readings("魔法の国");
        assert!(Rc::ptr_eq(&first, &second));
    }

    #[test]
    fn katakana_becomes_hiragana() {
        assert_eq!(hiragana("コンドハ、ー"), "こんどは、ー");
    }
}
