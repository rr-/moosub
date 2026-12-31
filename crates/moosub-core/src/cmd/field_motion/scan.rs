//! Character classes and where the word motions land, as byte offsets of
//! the buffer: the helpers the motions use (`char_class`, `move_word_*`,
//! `move_blank_word_*`).
//!
//! Each function reads the buffer from an offset and returns the offset
//! it lands on, so a motion's range and its move share one scan and
//! nothing moves the cursor to find out. Whitespace is
//! [`char::is_whitespace`] and a word character
//! [`char::is_alphanumeric`] or `_`, for Python's `str.isspace` and
//! `str.isalnum`.

/// A word motion's view of a character (`char_class`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Blank,
    Word,
    Punctuation,
}

/// The class of `character`; a WORD (`big`) is anything but blanks.
pub(super) fn class(character: char, big: bool) -> Class {
    if character.is_whitespace() {
        Class::Blank
    } else if big || character.is_alphanumeric() || character == '_' {
        Class::Word
    } else {
        Class::Punctuation
    }
}

/// The first offset from `at` whose character fails `keep`; the end of
/// `text` when all do.
pub(super) fn skip_forward(text: &str, at: usize, keep: impl Fn(char) -> bool) -> usize {
    text[at..]
        .char_indices()
        .find(|&(_, character)| !keep(character))
        .map_or(text.len(), |(offset, _)| at + offset)
}

/// The start of the run of characters before `at` that pass `keep`; `at`
/// when the one just before it fails.
pub(super) fn skip_back(text: &str, at: usize, keep: impl Fn(char) -> bool) -> usize {
    text[..at]
        .char_indices()
        .rev()
        .take_while(|&(_, character)| keep(character))
        .last()
        .map_or(at, |(offset, _)| offset)
}

/// The class of the character at `at`, if there is one.
fn class_at(text: &str, at: usize, big: bool) -> Option<Class> {
    text[at..]
        .chars()
        .next()
        .map(|character| class(character, big))
}

/// `b`: back over blanks, then to the start of the word before them.
pub(super) fn word_left(text: &str, from: usize, big: bool) -> usize {
    let at = skip_back(text, from, char::is_whitespace);
    match text[..at].chars().next_back() {
        Some(character) => {
            let word = class(character, big);
            skip_back(text, at, |next| class(next, big) == word)
        }
        None => 0,
    }
}

/// `w`: past the word at `from`, then past the blanks after it; from a
/// blank, just past the blanks. Stays at the end of the text.
pub(super) fn word_right(text: &str, from: usize, big: bool) -> usize {
    let Some(word) = class_at(text, from, big) else {
        return text.len();
    };
    let after = if word == Class::Blank {
        from
    } else {
        skip_forward(text, from, |next| class(next, big) == word)
    };
    skip_forward(text, after, char::is_whitespace)
}

/// `cw`: like `w` without the blanks after the word, and from a blank
/// only to the end of the next word.
pub(super) fn change_word_right(text: &str, from: usize, big: bool) -> usize {
    let at = skip_forward(text, from, char::is_whitespace);
    let Some(word) = class_at(text, at, big) else {
        return text.len();
    };
    skip_forward(text, at, |next| class(next, big) == word)
}

/// `e`: the last character of the next word, one past the character at
/// `from`; the end of the text when no word is left.
pub(super) fn word_end_right(text: &str, from: usize, big: bool) -> usize {
    let Some(first) = text[from..].chars().next() else {
        return from;
    };
    let at = skip_forward(text, from + first.len_utf8(), char::is_whitespace);
    let Some(word) = class_at(text, at, big) else {
        return text.len();
    };
    let after = skip_forward(text, at, |next| class(next, big) == word);
    text[..after]
        .char_indices()
        .next_back()
        .map_or(at, |(offset, _)| offset)
}

/// `ge`: the last character before `from` that is no blank (Python's
/// `move_word_end_left`, which treats words and WORDs alike); the start
/// when there is none.
pub(super) fn word_end_left(text: &str, from: usize) -> usize {
    text[..from]
        .char_indices()
        .rev()
        .find(|&(_, character)| !character.is_whitespace())
        .map_or(0, |(offset, _)| offset)
}

/// Insert mode's `<a-b>`: back over blanks, then over what is not blank.
pub(super) fn blank_word_left(text: &str, from: usize) -> usize {
    let at = skip_back(text, from, char::is_whitespace);
    skip_back(text, at, |character| !character.is_whitespace())
}

/// Insert mode's `<a-f>`: over blanks, then over what is not blank.
pub(super) fn blank_word_right(text: &str, from: usize) -> usize {
    let at = skip_forward(text, from, char::is_whitespace);
    skip_forward(text, at, |character| !character.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_split_words_punctuation_and_blanks() {
        assert_eq!(class('a', false), Class::Word);
        assert_eq!(class('_', false), Class::Word);
        assert_eq!(class('ä', false), Class::Word);
        assert_eq!(class(',', false), Class::Punctuation);
        assert_eq!(class(',', true), Class::Word);
        assert_eq!(class('\n', true), Class::Blank);
    }

    #[test]
    fn words_stop_at_punctuation_and_big_words_do_not() {
        let text = "foo bar,baz qux";
        assert_eq!(word_right(text, 4, false), 7);
        assert_eq!(word_right(text, 4, true), 12);
        assert_eq!(word_left(text, 12, false), 8);
        assert_eq!(word_left(text, 12, true), 4);
        assert_eq!(word_right(text, 12, false), text.len());
        assert_eq!(word_left(text, 0, false), 0);
    }

    #[test]
    fn word_ends_land_on_the_last_character() {
        let text = "abc  def";
        assert_eq!(word_end_right(text, 0, false), 2);
        assert_eq!(word_end_right(text, 2, false), 7);
        assert_eq!(word_end_right(text, 7, false), text.len());
        assert_eq!(word_end_left(text, 5), 2);
        assert_eq!(word_end_left(text, 0), 0);
    }

    #[test]
    fn offsets_are_bytes_of_multibyte_text() {
        let text = "żółw ćma";
        let ma = text.find("ćma").unwrap();
        assert_eq!(word_right(text, 0, false), ma);
        assert_eq!(word_end_right(text, 0, false), text.find('w').unwrap());
        assert_eq!(word_left(text, text.len(), false), ma);
        assert_eq!(change_word_right(text, 0, false), text.find(' ').unwrap());
    }

    #[test]
    fn blank_words_cross_punctuation() {
        let text = "a,b  c";
        assert_eq!(blank_word_right(text, 0), 3);
        assert_eq!(blank_word_left(text, 5), 0);
    }
}
