//! The `:` prompt's buffer, and completing the word under its cursor.
//!
//! Differences from Python: the cursor is a byte offset kept on a char
//! boundary (Python's is a code point index), so edits splice the buffer
//! in place instead of rebuilding it; [`CommandLineState::render_cursor_col`]
//! counts chars. Completion takes its candidates from a closure, so it
//! does not depend on the registry, and it remembers the completed word
//! as a range of the buffer instead of copies of the text around it
//! (Python's `before`, `prefix` and `after`).

use std::borrow::Cow;

/// A completion being cycled: which match is in the buffer, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionState {
    /// Where the completed word starts; the buffer before it is as typed.
    start: usize,
    /// How many bytes at the end of the buffer, after the word, are as
    /// typed.
    after_len: usize,
    /// Never empty: [`build_completion`] makes none for no match.
    matches: Vec<Cow<'static, str>>,
    /// Below `matches.len()`.
    index: usize,
}

impl CompletionState {
    /// Every word the completion cycles through, in order.
    pub fn matches(&self) -> &[Cow<'static, str>] {
        &self.matches
    }

    /// Which of [`matches`](Self::matches) is in the buffer.
    pub const fn index(&self) -> usize {
        self.index
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLineState {
    pub prompt: &'static str,
    /// The count typed before `/` or `?` (`3/foo`): the match to go to.
    pub count: Option<u32>,
    buffer: String,
    /// A byte offset on a char boundary of `buffer`.
    cursor: usize,
    pub history_index: Option<usize>,
    pub history_saved_buffer: String,
    /// Private: its ranges are into `buffer`, which only this type keeps
    /// in step.
    completion: Option<CompletionState>,
}

impl Default for CommandLineState {
    fn default() -> Self {
        Self::new(":")
    }
}

/// What `<c-r><c-w>` hands `cmdline_register` for the word under the cursor.
pub const CURSOR_WORD: &str = "\u{17}";

/// The prompts of `/` and `?`: what is typed is a search, not an ex
/// command.
pub const SEARCH_PROMPTS: [&str; 2] = ["/", "?"];

impl CommandLineState {
    /// Whether what is typed is a search (`/` or `?`).
    pub fn is_search(&self) -> bool {
        SEARCH_PROMPTS.contains(&self.prompt)
    }

    pub const fn new(prompt: &'static str) -> Self {
        Self {
            prompt,
            count: None,
            buffer: String::new(),
            cursor: 0,
            history_index: None,
            history_saved_buffer: String::new(),
            completion: None,
        }
    }

    fn prev_boundary(&self, at: usize) -> usize {
        self.buffer[..at]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, at: usize) -> usize {
        self.buffer[at..]
            .chars()
            .next()
            .map_or(at, |c| at + c.len_utf8())
    }

    pub fn buffer(&self) -> &str {
        &self.buffer
    }

    /// What was typed, closing the prompt.
    pub fn into_buffer(self) -> String {
        self.buffer
    }

    /// A byte offset on a char boundary of the buffer.
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Puts the cursor at byte `at`, clamped to the buffer and moved back
    /// to a char boundary.
    pub fn set_cursor(&mut self, at: usize) {
        let mut at = at.min(self.buffer.len());
        while !self.buffer.is_char_boundary(at) {
            at -= 1;
        }
        self.cursor = at;
    }

    /// Keeps what is typed now, to come back to after stepping through
    /// the history.
    pub fn save_for_history(&mut self) {
        self.history_saved_buffer.clone_from(&self.buffer);
    }

    pub fn insert_text(&mut self, text: &str) {
        self.buffer.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.reset_completion();
    }

    pub fn move_left(&mut self) {
        self.cursor = self.prev_boundary(self.cursor);
    }

    pub fn move_right(&mut self) {
        self.cursor = self.next_boundary(self.cursor);
    }

    pub const fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub const fn move_end(&mut self) {
        self.cursor = self.buffer.len();
    }

    pub fn delete_backward(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = self.prev_boundary(self.cursor);
        self.buffer.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.reset_completion();
    }

    pub fn delete_forward(&mut self) {
        if self.cursor >= self.buffer.len() {
            return;
        }
        let end = self.next_boundary(self.cursor);
        self.buffer.replace_range(self.cursor..end, "");
        self.reset_completion();
    }

    fn word_left_of(&self, cursor: usize) -> usize {
        let before = &self.buffer[..cursor];
        let trimmed = before.trim_end();
        trimmed
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8())
    }

    pub fn move_word_left(&mut self) {
        self.cursor = self.word_left_of(self.cursor);
    }

    pub fn move_word_right(&mut self) {
        let rest = &self.buffer[self.cursor..];
        let skipped = rest.len() - rest.trim_start().len();
        let word = rest[skipped..]
            .find(char::is_whitespace)
            .unwrap_or(rest.len() - skipped);
        self.cursor += skipped + word;
    }

    pub fn delete_previous_word(&mut self) {
        let start = self.word_left_of(self.cursor);
        self.buffer.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.reset_completion();
    }

    pub fn delete_to_start(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.buffer.replace_range(..self.cursor, "");
        self.cursor = 0;
        self.reset_completion();
    }

    pub fn set_buffer(&mut self, value: &str) {
        value.clone_into(&mut self.buffer);
        self.cursor = self.buffer.len();
        self.reset_completion();
    }

    pub fn render(&self) -> String {
        format!("{}{}", self.prompt, self.buffer)
    }

    pub fn render_cursor_col(&self) -> usize {
        self.prompt.chars().count() + self.buffer[..self.cursor].chars().count()
    }

    /// The completion being cycled, if any.
    pub const fn completion(&self) -> Option<&CompletionState> {
        self.completion.as_ref()
    }

    pub fn reset_completion(&mut self) {
        self.completion = None;
    }

    /// Port of `Editor.complete_command_line`: the first call puts the
    /// first match for the word at the cursor in its place (see
    /// [`build_completion`]), each next one the next match, round. The
    /// search prompts complete nothing.
    pub fn complete(
        &mut self,
        backward: bool,
        candidates: impl FnOnce(Option<&str>, &str) -> Vec<Cow<'static, str>>,
    ) {
        if matches!(self.prompt, "/" | "?") {
            return;
        }
        match self.completion.as_mut() {
            Some(completion) => {
                let count = completion.matches.len();
                completion.index =
                    (completion.index + if backward { count - 1 } else { 1 }) % count;
            }
            None => match build_completion(&self.buffer, self.cursor, candidates) {
                Some(mut completion) => {
                    // the first backward step wraps to the last match
                    if backward {
                        completion.index = completion.matches.len() - 1;
                    }
                    self.completion = Some(completion);
                }
                None => return,
            },
        }
        let Some(completion) = &self.completion else {
            return;
        };
        let word = &completion.matches[completion.index];
        let end = self.buffer.len() - completion.after_len;
        self.buffer.replace_range(completion.start..end, word);
        self.cursor = completion.start + word.len();
    }
}

/// The byte offsets of the whitespace in `text` that separates words: a
/// space escaped with a backslash (`my\ file.ass`, as a completed path
/// is written) belongs to its word.
fn separators(text: &str) -> impl Iterator<Item = (usize, char)> {
    let mut escaped = false;
    text.char_indices().filter(move |&(_, c)| {
        let separates = !escaped && c.is_whitespace();
        escaped = !escaped && c == '\\';
        separates
    })
}

/// Completes the whitespace-delimited word that ends at `cursor`: command
/// names for the first word, else what `candidates` offers for the
/// command named first. `candidates` also gets the word as typed so far,
/// for lists that depend on it (a directory's files). `None` when
/// nothing matches.
pub fn build_completion(
    buffer: &str,
    cursor: usize,
    candidates: impl FnOnce(Option<&str>, &str) -> Vec<Cow<'static, str>>,
) -> Option<CompletionState> {
    if cursor > buffer.len() || !buffer.is_char_boundary(cursor) {
        return None;
    }
    let token_start = separators(&buffer[..cursor])
        .last()
        .map_or(0, |(i, c)| i + c.len_utf8());
    let token_end = separators(buffer)
        .map(|(i, _)| i)
        .find(|&i| i >= cursor)
        .unwrap_or(buffer.len());
    let prefix = &buffer[token_start..cursor];
    let command = (token_start > 0)
        .then(|| buffer[..token_start].split_whitespace().next())
        .flatten();
    let command = if token_start == 0 {
        None
    } else {
        Some(command.unwrap_or(""))
    };
    let mut matches = candidates(command, prefix);
    matches.retain(|candidate| candidate.starts_with(prefix));
    if matches.is_empty() {
        return None;
    }
    Some(CompletionState {
        start: token_start,
        after_len: buffer.len() - token_end,
        matches,
        index: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> CommandLineState {
        let mut line = CommandLineState::default();
        line.insert_text(text);
        line
    }

    #[test]
    fn editing_keys_work() {
        let mut line = typed("abc");
        line.move_left();
        line.insert_text("X");
        assert_eq!(line.buffer, "abXc");
        line.move_home();
        line.delete_forward();
        line.move_end();
        line.delete_backward();
        assert_eq!(line.buffer, "bX");
        assert_eq!(line.render(), ":bX");
        assert_eq!(line.render_cursor_col(), 3);
    }

    #[test]
    fn ctrl_u_clears_to_start_and_words_move() {
        let mut line = typed("set  foo bar");
        line.move_word_left();
        assert_eq!(&line.buffer[line.cursor..], "bar");
        line.delete_previous_word();
        assert_eq!(line.buffer, "set  bar");
        line.move_home();
        line.move_word_right();
        assert_eq!(line.cursor, 3);
        line.move_end();
        line.move_left();
        line.delete_to_start();
        assert_eq!((line.buffer.as_str(), line.cursor), ("r", 0));
    }

    #[test]
    fn the_cursor_steps_over_whole_chars() {
        let mut line = typed("aé");
        line.move_left();
        assert_eq!(line.render_cursor_col(), 2);
        line.delete_backward();
        assert_eq!(line.buffer, "é");
        // a cursor set inside a char or past the end lands on a boundary
        line.set_cursor(1);
        assert_eq!(line.cursor(), 0);
        line.set_cursor(9);
        assert_eq!(line.cursor(), "é".len());
        line.insert_text("!");
        assert_eq!(line.buffer(), "é!");
    }

    fn names(argument_of: Option<&str>, _: &str) -> Vec<Cow<'static, str>> {
        match argument_of {
            None => vec![
                "set".into(),
                "sub_delete".into(),
                "undo".into(),
                "unset".into(),
            ],
            Some("set") => vec!["all".into(), "scrolloff".into()],
            Some(_) => Vec::new(),
        }
    }

    #[test]
    fn completion_completes_command_names_and_arguments() {
        let first = build_completion("un", 2, names).expect("matches");
        assert_eq!(first.matches, ["undo", "unset"]);
        assert_eq!((first.start, first.after_len), (0, 0));
        let argument = build_completion("set sc x", 6, names).expect("matches");
        assert_eq!(argument.matches, ["scrolloff"]);
        assert_eq!((argument.start, argument.after_len), (4, 2));
        assert_eq!(build_completion("zz", 2, names), None);
    }

    #[test]
    fn an_escaped_space_stays_in_its_word() {
        let mut seen = None;
        let files = |_: Option<&str>, prefix: &str| {
            seen = Some(prefix.to_owned());
            vec![Cow::Borrowed("my\\ file.ass")]
        };
        let completion = build_completion("e my\\ f x", 7, files).expect("matches");
        assert_eq!(seen.as_deref(), Some("my\\ f"));
        assert_eq!((completion.start, completion.after_len), (2, 2));
    }

    #[test]
    fn completing_cycles_the_matches_in_place() {
        let mut line = typed("un x");
        line.set_cursor(2);
        let mut seen = Vec::new();
        for _ in 0..3 {
            line.complete(false, names);
            seen.push((line.buffer().to_owned(), line.cursor()));
        }
        let expected = [("undo x", 4), ("unset x", 5), ("undo x", 4)];
        assert_eq!(seen, expected.map(|(text, at)| (text.to_owned(), at)));
        // an edit ends the cycle: the next one starts over from the word
        line.delete_backward();
        line.delete_backward();
        line.complete(false, names);
        assert_eq!(line.buffer(), "undo x");
        line.set_buffer("zz");
        line.complete(false, names);
        assert_eq!((line.buffer(), line.completion.is_none()), ("zz", true));
        // backward: the last match first, then the one before
        line.set_buffer("un x");
        line.set_cursor(2);
        let mut seen = Vec::new();
        for _ in 0..3 {
            line.complete(true, names);
            seen.push(line.buffer().to_owned());
        }
        assert_eq!(seen, ["unset x", "undo x", "unset x"]);
        let mut search = CommandLineState::new("/");
        search.insert_text("un");
        search.complete(false, names);
        assert_eq!(search.buffer(), "un");
    }
}
