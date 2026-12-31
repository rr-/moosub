//! Spell-checking.
//!
//! The usual choice is `enchant` (libenchant, which wraps hunspell and
//! friends). That is a C library, which `moosub-core` keeps out of its
//! tree; the pure-Rust equivalent is the `spellbook` crate, a Hunspell
//! reimplementation that reads the same `.aff`/`.dic` pairs the system
//! ships (`/usr/share/hunspell`, `/usr/share/myspell`, `$DICPATH`,
//! `~/.local/share/hunspell`). So the dictionaries a user has installed for
//! enchant's hunspell provider work here unchanged; ones only aspell or
//! nuspell-specific providers have do not.
//!
//! Per word, the first that has a say wins: project wrong, project good,
//! global wrong, global good, the system dictionary. While the
//! dictionary loads (on a background thread, as in Python) or when there
//! is none for the language, the word lists still apply and nothing else
//! is flagged.
//!
//! Differences from Python: spans are byte offsets (the text is Rust
//! strings); words are cached one by one, not text by text, so a line
//! being typed costs only its new words; the caller passes the global
//! word list's path instead of the module reading its own config.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use spellbook::Dictionary;

use crate::changes::Topic;
use crate::document::Document;

/// Words remembered as known or not, before starting over.
const KNOWN_CACHE_LIMIT: usize = 20_000;

/// The usual dictionary for a language a file names without a region.
const DEFAULT_REGIONS: [(&str, &str); 11] = [
    ("de", "de_DE"),
    ("en", "en_US"),
    ("es", "es_ES"),
    ("fr", "fr_FR"),
    ("it", "it_IT"),
    ("ja", "ja_JP"),
    ("nl", "nl_NL"),
    ("pl", "pl_PL"),
    ("pt", "pt_BR"),
    ("ro", "ro_RO"),
    ("ru", "ru_RU"),
];

/// The spell-check dictionary for a language as files name it (`pl`,
/// `pl_PL`, `en-US`); English when there's none.
pub fn dictionary_tag(language: &str) -> String {
    let tag = language.trim().replace('-', "_");
    if tag.is_empty() {
        return "en_US".to_owned();
    }
    if let Some((base, region)) = tag.split_once('_') {
        format!("{}_{}", base.to_lowercase(), region.to_uppercase())
    } else {
        let base = tag.to_lowercase();
        DEFAULT_REGIONS
            .iter()
            .find(|(code, _)| *code == base)
            .map_or(base, |(_, full)| (*full).to_owned())
    }
}

/// The project word list for a document's file (`dict-pl.txt` next to
/// it), `None` for a document that was never saved.
pub fn project_words_path(source_path: Option<&Path>, lang: &str) -> Option<PathBuf> {
    let source = source_path.filter(|path| !path.as_os_str().is_empty())?;
    Some(source.parent()?.join(format!("dict-{lang}.txt")))
}

/// Where hunspell dictionaries live, in the order they are tried:
/// `$DICPATH`, the user's (on Windows enchant's `%LOCALAPPDATA%\enchant\
/// hunspell` and a `dictionaries` folder beside the exe), the system's.
pub fn dictionary_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = env::var_os("DICPATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .collect();
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".local/share/hunspell"));
    }
    #[cfg(windows)]
    {
        // where enchant's hunspell provider looks (Python's only source
        // there), then a folder beside the exe for a bundled set
        if let Some(local) = env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            dirs.push(local.join("enchant").join("hunspell"));
        }
        dirs.extend(
            env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("dictionaries"))),
        );
    }
    dirs.extend(
        [
            "/usr/share/hunspell",
            "/usr/share/myspell",
            "/usr/local/share/hunspell",
        ]
        .map(PathBuf::from),
    );
    dirs
}

/// Reads the `.aff`/`.dic` pair for `tag` (`en_US`), or for its base
/// language (`en`) failing that, from the first of `dirs` that has one.
fn load_dictionary(tag: &str, dirs: &[PathBuf]) -> Option<Dictionary> {
    let base = tag.split('_').next().unwrap_or(tag);
    let hyphenated = tag.replace('_', "-");
    for name in [tag, hyphenated.as_str(), base] {
        for dir in dirs {
            let (Ok(aff), Ok(dic)) = (
                fs::read_to_string(dir.join(format!("{name}.aff"))),
                fs::read_to_string(dir.join(format!("{name}.dic"))),
            ) else {
                continue;
            };
            // a broken dictionary is skipped for the next one
            if let Ok(dictionary) = Dictionary::new(&aff, &dic) {
                return Some(dictionary);
            }
        }
    }
    None
}

/// Which word list a change goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Project,
    Global,
    /// Kept in memory until the editor quits (vim's `zG`).
    Session,
}

impl Scope {
    /// The word as the flash messages say it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Global => "global",
            Self::Session => "this session",
        }
    }
}

/// Blanks what is never a word with spaces of the same byte length, so
/// spans in the result are spans in `text`: ASS override tags (`{\i1}`)
/// and line-break escapes (`\N`, `\n`, `\h`, a real newline).
fn clean_for_spellcheck(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let blank = if first == '{' {
            // `\{.*?\}`: the nearest `}` on the same line
            rest.find('}')
                .filter(|&end| !rest[..end].contains('\n'))
                .map(|end| end + 1)
        } else if first == '\\' {
            rest[1..].starts_with(['N', 'n', 'h']).then_some(2)
        } else {
            (first == '\n').then_some(1)
        };
        if let Some(len) = blank {
            cleaned.extend(std::iter::repeat_n(' ', len));
            rest = &rest[len..];
        } else {
            cleaned.push(first);
            rest = &rest[first.len_utf8()..];
        }
    }
    cleaned
}

/// Byte spans of the words in `text`: runs of letters, joined by an
/// apostrophe (`don't`, `l’eau`) when letters follow it.
fn words(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, first)) = chars.next() {
        if !first.is_alphabetic() {
            continue;
        }
        let mut end = start + first.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if next.is_alphabetic() {
                end = at + next.len_utf8();
                chars.next();
            } else if (next == '\'' || next == '’')
                && text[at + next.len_utf8()..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphabetic)
            {
                chars.next();
            } else {
                break;
            }
        }
        spans.push((start, end));
    }
    spans
}

/// One word list file: a word per line, `!word` for one that is always
/// wrong, blank lines ignored. Loaded whole and rewritten whole; the
/// order of the lines is kept and new words go at the end.
#[derive(Debug)]
pub struct WordList {
    path: Option<PathBuf>,
    /// `(word, wrong)`, in file order.
    entries: Vec<(String, bool)>,
    good: HashSet<String>,
    wrong: HashSet<String>,
}

impl WordList {
    pub fn new(path: Option<PathBuf>) -> Self {
        let entries = path.as_deref().map_or_else(Vec::new, Self::read);
        let mut list = Self {
            path,
            entries,
            good: HashSet::new(),
            wrong: HashSet::new(),
        };
        list.index();
        list
    }

    fn read(path: &Path) -> Vec<(String, bool)> {
        // a list that can't be read (not there, not UTF-8) is an empty
        // one; the next change writes it anew
        let Ok(text) = fs::read_to_string(path) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|raw| {
                let line = raw.trim();
                match line.strip_prefix('!') {
                    Some(word) => Some((word.trim(), true)),
                    None => Some((line, false)),
                }
                .filter(|(word, _)| !word.is_empty())
                .map(|(word, wrong)| (word.to_owned(), wrong))
            })
            .collect()
    }

    fn index(&mut self) {
        self.good = self
            .entries
            .iter()
            .filter(|e| !e.1)
            .map(|e| e.0.clone())
            .collect();
        self.wrong = self
            .entries
            .iter()
            .filter(|e| e.1)
            .map(|e| e.0.clone())
            .collect();
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn is_good(&self, word: &str) -> bool {
        self.good.contains(word)
    }

    pub fn is_wrong(&self, word: &str) -> bool {
        self.wrong.contains(word)
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut text = String::new();
        for (word, wrong) in &self.entries {
            if *wrong {
                text.push('!');
            }
            text.push_str(word);
            text.push('\n');
        }
        let name = path.file_name().map_or_else(OsString::new, OsString::from);
        let mut temp_name = OsString::from(".");
        temp_name.push(name);
        temp_name.push(".tmp");
        let temp = path.with_file_name(temp_name);
        fs::write(&temp, text)?;
        fs::rename(&temp, path)
    }

    fn set(&mut self, entries: Vec<(String, bool)>) -> io::Result<()> {
        if entries == self.entries {
            return Ok(());
        }
        self.entries = entries;
        self.index();
        match self.path.as_deref() {
            Some(path) => self.write(path),
            None => Ok(()),
        }
    }

    /// Makes `word` good (or wrong), dropping it from the other side.
    fn put(&mut self, word: &str, wrong: bool) -> io::Result<()> {
        if self
            .entries
            .iter()
            .any(|(have, w)| have == word && *w == wrong)
        {
            return Ok(());
        }
        let mut entries: Vec<_> = self
            .entries
            .iter()
            .filter(|e| e.0 != word)
            .cloned()
            .collect();
        entries.push((word.to_owned(), wrong));
        self.set(entries)
    }

    fn discard(&mut self, word: &str) -> io::Result<()> {
        let entries = self
            .entries
            .iter()
            .filter(|e| e.0 != word)
            .cloned()
            .collect();
        self.set(entries)
    }
}

/// What a dictionary load came to: still going (`None`), or done with
/// the dictionary or without one.
type Loaded = Arc<OnceLock<Option<Dictionary>>>;

/// Spell-checks one language: the project and global word lists first,
/// then the system dictionary.
pub struct SpellChecker {
    lang: String,
    base_lang: String,
    loaded: Loaded,
    loader: RefCell<Option<JoinHandle<()>>>,
    global: WordList,
    project: WordList,
    /// The words accepted until the editor quits; no file.
    session: WordList,
    /// Words already looked up, cleared when a list changes.
    known: RefCell<HashMap<Box<str>, bool>>,
    /// Bumped by everything that changes an answer.
    generation: Cell<u64>,
}

impl fmt::Debug for SpellChecker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpellChecker")
            .field("lang", &self.lang)
            .field("loaded", &self.loaded.get().map(Option::is_some))
            .finish_non_exhaustive()
    }
}

impl SpellChecker {
    /// A checker for `lang` (a [`dictionary_tag`]) that starts loading its
    /// dictionary from `dictionary_dirs` on a background thread;
    /// `on_loaded` runs there once it is usable (so the lines can be
    /// drawn again with their misspellings).
    pub fn new(
        lang: &str,
        global_path: Option<PathBuf>,
        project_path: Option<PathBuf>,
        dictionary_dirs: Vec<PathBuf>,
        on_loaded: Option<Box<dyn FnOnce() + Send>>,
    ) -> Self {
        let loaded = Loaded::default();
        let handle = {
            let (loaded, tag) = (Arc::clone(&loaded), lang.to_owned());
            thread::spawn(move || {
                let dictionary = load_dictionary(&tag, &dictionary_dirs);
                // set once, here: nobody else writes it
                let _ = loaded.set(dictionary);
                if let Some(on_loaded) = on_loaded {
                    on_loaded();
                }
            })
        };
        Self {
            lang: lang.to_owned(),
            base_lang: lang.split('_').next().unwrap_or(lang).to_owned(),
            loaded,
            loader: RefCell::new(Some(handle)),
            global: WordList::new(global_path),
            project: WordList::new(project_path),
            session: WordList::new(None),
            known: RefCell::default(),
            generation: Cell::new(0),
        }
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    pub fn base_lang(&self) -> &str {
        &self.base_lang
    }

    /// Blocks until the background load finishes. Only for tests that
    /// assert on [`Self::find_misspellings`]; the app never needs it.
    pub fn wait_ready(&self) {
        if let Some(handle) = self.loader.borrow_mut().take() {
            let _ = handle.join();
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.get().is_some()
    }

    /// Whether a system dictionary is in use.
    pub fn available(&self) -> bool {
        matches!(self.loaded.get(), Some(Some(_)))
    }

    /// True once it's known there is no system dictionary for the
    /// language (still loading counts as not missing).
    pub fn missing(&self) -> bool {
        matches!(self.loaded.get(), Some(None))
    }

    /// What to flash when a search finds no misspelled word.
    pub fn nothing_found_message(&self) -> String {
        if self.missing() {
            format!(
                "No misspelled words (no {} dictionary installed)",
                self.lang
            )
        } else {
            "No misspelled words".to_owned()
        }
    }

    /// Changes whenever [`Self::find_misspellings`] may answer differently
    /// for a text it answered before.
    pub fn version(&self) -> u64 {
        self.generation.get() + u64::from(self.is_loaded())
    }

    pub fn project_path(&self) -> Option<&Path> {
        self.project.path()
    }

    /// Uses the project word list at `path` (`None`: there is none).
    pub fn set_project_path(&mut self, path: Option<PathBuf>) {
        if path.as_deref() == self.project.path() {
            return;
        }
        self.project = WordList::new(path);
        self.forget();
    }

    fn forget(&self) {
        self.known.borrow_mut().clear();
        self.generation.set(self.generation.get() + 2);
    }

    /// The byte spans of `text`'s misspelled words. Nothing is flagged
    /// before the dictionary has loaded.
    pub fn find_misspellings(&self, text: &str) -> Vec<(usize, usize)> {
        if !self.is_loaded() {
            return Vec::new();
        }
        let cleaned = clean_for_spellcheck(text);
        words(&cleaned)
            .into_iter()
            .filter(|&(start, end)| !self.is_known(&cleaned[start..end]))
            .collect()
    }

    fn is_known(&self, word: &str) -> bool {
        if let Some(&known) = self.known.borrow().get(word) {
            return known;
        }
        let known = self.lookup(word);
        let mut cache = self.known.borrow_mut();
        if cache.len() >= KNOWN_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(word.into(), known);
        known
    }

    fn lookup(&self, word: &str) -> bool {
        for list in [&self.session, &self.project, &self.global] {
            if list.is_wrong(word) {
                return false;
            }
            if list.is_good(word) {
                return true;
            }
        }
        match self.loaded.get() {
            Some(Some(dictionary)) => dictionary.check(word),
            _ => true,
        }
    }

    /// The dictionary's suggestions for `word`, best first; none before it
    /// has loaded.
    pub fn suggest(&self, word: &str) -> Vec<String> {
        let mut suggestions = Vec::new();
        if let Some(Some(dictionary)) = self.loaded.get() {
            dictionary.suggest(word, &mut suggestions);
        }
        suggestions
    }

    fn list_mut(&mut self, scope: Scope) -> Option<&mut WordList> {
        let list = match scope {
            Scope::Project => &mut self.project,
            Scope::Global => &mut self.global,
            Scope::Session => return Some(&mut self.session),
        };
        list.path.is_some().then_some(list)
    }

    /// Always accepts `word`; `Ok(false)` if the scope has no file (a
    /// project word list of a document that was never saved). The list
    /// is changed in memory even when writing it fails.
    pub fn add_word(&mut self, word: &str, scope: Scope) -> io::Result<bool> {
        self.change(scope, |list| list.put(word, false))
    }

    /// Always flags `word`; as for [`Self::add_word`].
    pub fn mark_wrong(&mut self, word: &str, scope: Scope) -> io::Result<bool> {
        self.change(scope, |list| list.put(word, true))
    }

    /// Forgets `word` in the scope, good or wrong, so the next level down
    /// decides; as for [`Self::add_word`].
    pub fn remove_word(&mut self, word: &str, scope: Scope) -> io::Result<bool> {
        self.change(scope, |list| list.discard(word))
    }

    fn change(
        &mut self,
        scope: Scope,
        action: impl FnOnce(&mut WordList) -> io::Result<()>,
    ) -> io::Result<bool> {
        let Some(list) = self.list_mut(scope) else {
            return Ok(false);
        };
        let written = action(list);
        self.forget();
        written.map(|()| true)
    }
}

/// The language a document is edited in, as a [`dictionary_tag`]: the one
/// its view shows, else its Script Info's.
pub fn document_language(document: &Document) -> String {
    match &document.view {
        Some(view) => dictionary_tag(&view.0),
        None => dictionary_tag(
            document
                .script_info
                .get("Language")
                .map_or("", String::as_str),
        ),
    }
}

/// The checker an editor uses, rebuilt when the language changes and
/// pointed at each document's project list.
#[derive(Default)]
pub struct SpellState {
    /// Where the global word lists live (`<config>/spelling`); none in
    /// tests and headless runs without a config dir.
    pub global_dir: Option<PathBuf>,
    /// Where to look for dictionaries; empty means [`dictionary_dirs`].
    pub dictionary_dirs: Vec<PathBuf>,
    /// Told [`Topic::DOCUMENT`] from the load thread once a dictionary is
    /// usable, so the lines are drawn again with their misspellings.
    pub notify: Option<Sender<Topic>>,
    checker: Option<SpellChecker>,
}

impl fmt::Debug for SpellState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpellState")
            .field("checker", &self.checker)
            .finish_non_exhaustive()
    }
}

impl SpellState {
    pub const fn get(&self) -> Option<&SpellChecker> {
        self.checker.as_ref()
    }

    /// The checker for `language` (a [`dictionary_tag`]) with the project
    /// list at `project_path`, made on first use and again when the
    /// language is another.
    pub fn ensure(&mut self, language: &str, project_path: Option<PathBuf>) -> &mut SpellChecker {
        match &mut self.checker {
            Some(checker) if checker.lang == language => checker.set_project_path(project_path),
            _ => {
                let base = language.split('_').next().unwrap_or(language);
                let dirs = if self.dictionary_dirs.is_empty() {
                    dictionary_dirs()
                } else {
                    self.dictionary_dirs.clone()
                };
                let notify = self.notify.clone();
                let on_loaded: Option<Box<dyn FnOnce() + Send>> = notify.map(|sender| {
                    Box::new(move || {
                        // the owner is gone: nobody to tell
                        let _ = sender.send(Topic::DOCUMENT);
                    }) as Box<dyn FnOnce() + Send>
                });
                self.checker = Some(SpellChecker::new(
                    language,
                    self.global_dir
                        .as_ref()
                        .map(|dir| dir.join(format!("{base}.txt"))),
                    project_path,
                    dirs,
                    on_loaded,
                ));
            }
        }
        self.checker.as_mut().expect("just made")
    }

    /// The checker for `document`: its language, its project list.
    pub fn for_document(&mut self, document: &Document) -> &mut SpellChecker {
        let language = document_language(document);
        let base = language.split('_').next().unwrap_or(&language);
        let project = project_words_path(document.source_path.as_deref(), base);
        self.ensure(&language, project)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    const WORD: &str = "wrooong";

    /// A dictionary of `hello` and `world`, as `en_US` in `dir/dicts`.
    fn dictionary_in(dir: &Path) -> Vec<PathBuf> {
        let dicts = dir.join("dicts");
        fs::create_dir_all(&dicts).unwrap();
        fs::write(dicts.join("en_US.aff"), "SET UTF-8\n").unwrap();
        fs::write(dicts.join("en_US.dic"), "2\nhello\nworld\n").unwrap();
        vec![dicts]
    }

    fn checker_in(dir: &TempDir, dictionaries: Vec<PathBuf>) -> SpellChecker {
        let checker = SpellChecker::new(
            "en_US",
            Some(dir.path().join("spelling/en.txt")),
            Some(dir.path().join("dict-en.txt")),
            dictionaries,
            None,
        );
        checker.wait_ready();
        checker
    }

    fn with_dictionary(dir: &TempDir) -> SpellChecker {
        checker_in(dir, dictionary_in(dir.path()))
    }

    fn without_dictionary(dir: &TempDir) -> SpellChecker {
        checker_in(dir, Vec::new())
    }

    #[test]
    fn a_dictionary_tag_is_the_usual_region_of_a_bare_language() {
        for (language, tag) in [
            ("", "en_US"),
            ("  ", "en_US"),
            ("pl", "pl_PL"),
            ("PL", "pl_PL"),
            ("pt", "pt_BR"),
            ("en-gb", "en_GB"),
            ("pl_pl", "pl_PL"),
            ("xx", "xx"),
        ] {
            assert_eq!(dictionary_tag(language), tag, "{language:?}");
        }
    }

    #[test]
    fn the_project_list_sits_next_to_the_file() {
        assert_eq!(project_words_path(None, "pl"), None);
        assert_eq!(project_words_path(Some(Path::new("")), "pl"), None);
        assert_eq!(
            project_words_path(Some(Path::new("/a/b/01.bsub")), "pl"),
            Some(PathBuf::from("/a/b/dict-pl.txt"))
        );
    }

    #[test]
    fn markup_is_blanked_without_moving_a_word() {
        for (text, cleaned) in [
            ("{\\i1}hello{\\i0} world", "     hello      world"),
            (r"hello\Nworld", "hello  world"),
            (r"hello\hworld", "hello  world"),
            ("hello\nworld", "hello world"),
            ("{\\an8", "{\\an8"),
            ("{é}a", "    a"),
        ] {
            assert_eq!(clean_for_spellcheck(text), cleaned, "{text:?}");
            assert_eq!(clean_for_spellcheck(text).len(), text.len());
        }
    }

    #[test]
    fn words_are_letters_joined_by_an_apostrophe() {
        let text = "don't l’eau 'quoted' a1b _x_ it's' zażółć";
        let found: Vec<&str> = words(text).into_iter().map(|(s, e)| &text[s..e]).collect();
        assert_eq!(
            found,
            ["don't", "l’eau", "quoted", "a", "b", "x", "it's", "zażółć"]
        );
    }

    #[test]
    fn unknown_words_are_flagged_and_known_ones_not() {
        let dir = TempDir::new();
        let checker = with_dictionary(&dir);
        assert!(checker.available());
        assert_eq!(checker.find_misspellings("hello wrooong"), [(6, 13)]);
        assert_eq!(checker.find_misspellings("{\\i1}hello{\\i0} world"), []);
    }

    #[test]
    fn nothing_is_flagged_before_the_dictionary_is_loaded() {
        let dir = TempDir::new();
        let mut checker = SpellChecker::new("en_US", None, None, dictionary_in(dir.path()), None);
        checker.wait_ready();
        assert_eq!(checker.find_misspellings(WORD), [(0, 7)]);
        // as the load thread leaves it until it has finished
        checker.loaded = Loaded::default();
        assert!(!checker.is_loaded());
        assert!(!checker.missing());
        assert_eq!(checker.find_misspellings(WORD), []);
        assert_eq!(checker.nothing_found_message(), "No misspelled words");
    }

    #[test]
    fn a_missing_dictionary_still_lets_the_word_lists_decide() {
        let dir = TempDir::new();
        let mut checker = without_dictionary(&dir);
        assert!(checker.missing());
        assert!(!checker.available());
        assert_eq!(
            checker.nothing_found_message(),
            "No misspelled words (no en_US dictionary installed)"
        );
        assert_eq!(checker.find_misspellings(WORD), []);
        checker.mark_wrong(WORD, Scope::Global).unwrap();
        assert_eq!(checker.find_misspellings(WORD), [(0, 7)]);
    }

    #[test]
    fn the_base_language_dictionary_stands_in() {
        let dir = TempDir::new();
        let dicts = dir.path().join("d");
        fs::create_dir_all(&dicts).unwrap();
        fs::write(dicts.join("pl.aff"), "SET UTF-8\n").unwrap();
        fs::write(dicts.join("pl.dic"), "1\nzażółć\n").unwrap();
        let checker = SpellChecker::new("pl_PL", None, None, vec![dicts], None);
        checker.wait_ready();
        assert_eq!(checker.find_misspellings("zażółć kot"), [(11, 14)]);
    }

    #[test]
    fn global_and_project_good_words_are_accepted() {
        let dir = TempDir::new();
        let mut checker = without_dictionary(&dir);
        checker.mark_wrong(WORD, Scope::Global).unwrap();
        assert_eq!(checker.find_misspellings(WORD), [(0, 7)]);

        checker.remove_word(WORD, Scope::Global).unwrap();
        checker.add_word(WORD, Scope::Global).unwrap();
        assert_eq!(checker.find_misspellings(WORD), []);
        let global = fs::read_to_string(dir.path().join("spelling/en.txt")).unwrap();
        assert_eq!(global, format!("{WORD}\n"));

        checker.remove_word(WORD, Scope::Global).unwrap();
        checker.add_word(WORD, Scope::Project).unwrap();
        let project = fs::read_to_string(dir.path().join("dict-en.txt")).unwrap();
        assert_eq!(project, format!("{WORD}\n"));
    }

    #[test]
    fn priority_is_project_wrong_good_then_global_wrong_good_then_system() {
        for (project, global, flagged) in [
            ("!w\nw\n", "w\n", true),
            ("w\n", "!w\n", false),
            ("", "!w\nw\n", true),
            ("", "w\n", false),
            ("", "", true),
        ] {
            let dir = TempDir::new();
            fs::write(dir.path().join("dict-en.txt"), project.replace('w', WORD)).unwrap();
            fs::create_dir_all(dir.path().join("spelling")).unwrap();
            fs::write(
                dir.path().join("spelling/en.txt"),
                global.replace('w', WORD),
            )
            .unwrap();
            let checker = with_dictionary(&dir);
            assert_eq!(
                !checker.find_misspellings(WORD).is_empty(),
                flagged,
                "{project:?} {global:?}"
            );
        }
    }

    #[test]
    fn a_wrong_word_beats_the_system_dictionary() {
        let dir = TempDir::new();
        fs::write(dir.path().join("dict-en.txt"), "!hello\n\n  \n").unwrap();
        let checker = with_dictionary(&dir);
        assert_eq!(checker.find_misspellings("hello"), [(0, 5)]);
    }

    #[test]
    fn removing_a_word_falls_back_to_the_next_level_down() {
        let dir = TempDir::new();
        let mut checker = with_dictionary(&dir);
        checker.add_word(WORD, Scope::Global).unwrap();
        checker.mark_wrong(WORD, Scope::Project).unwrap();
        assert_eq!(checker.find_misspellings(WORD), [(0, 7)]);

        checker.remove_word(WORD, Scope::Project).unwrap();
        assert_eq!(checker.find_misspellings(WORD), []);
        assert_eq!(
            fs::read_to_string(dir.path().join("dict-en.txt")).unwrap(),
            ""
        );

        checker.remove_word(WORD, Scope::Global).unwrap();
        assert_eq!(checker.find_misspellings(WORD), [(0, 7)]);

        checker.add_word("hello", Scope::Project).unwrap();
        checker.mark_wrong("hello", Scope::Project).unwrap();
        assert_eq!(checker.find_misspellings("hello"), [(0, 5)]);
        checker.remove_word("hello", Scope::Project).unwrap();
        assert_eq!(checker.find_misspellings("hello"), []);
    }

    #[test]
    fn project_good_beats_global_wrong() {
        let dir = TempDir::new();
        let mut checker = without_dictionary(&dir);
        checker.mark_wrong(WORD, Scope::Global).unwrap();
        checker.add_word(WORD, Scope::Project).unwrap();
        assert_eq!(checker.find_misspellings(WORD), []);
    }

    #[test]
    fn a_wrong_word_replaces_the_good_one_in_the_file() {
        let dir = TempDir::new();
        let mut checker = without_dictionary(&dir);
        checker.add_word(WORD, Scope::Global).unwrap();
        checker.mark_wrong(WORD, Scope::Global).unwrap();
        let global = fs::read_to_string(dir.path().join("spelling/en.txt")).unwrap();
        assert_eq!(global, format!("!{WORD}\n"));
        assert_eq!(checker.find_misspellings(WORD), [(0, 7)]);
    }

    #[test]
    fn lines_keep_their_order_and_new_words_go_last() {
        let dir = TempDir::new();
        let path = dir.path().join("dict-en.txt");
        fs::write(&path, "zeta\n!alpha\n\nmid\n").unwrap();
        let mut checker = without_dictionary(&dir);
        checker.add_word("new", Scope::Project).unwrap();
        checker.remove_word("alpha", Scope::Project).unwrap();
        checker.add_word("zeta", Scope::Project).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "zeta\nmid\nnew\n");
    }

    #[test]
    fn an_unsaved_project_changes_nothing() {
        let dir = TempDir::new();
        let mut checker = SpellChecker::new("en_US", None, None, Vec::new(), None);
        checker.wait_ready();
        assert!(!checker.add_word(WORD, Scope::Project).unwrap());
        assert!(!checker.mark_wrong(WORD, Scope::Project).unwrap());
        assert!(!checker.remove_word(WORD, Scope::Project).unwrap());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_new_project_list_is_picked_up_and_the_answers_follow() {
        let dir = TempDir::new();
        let mut checker = without_dictionary(&dir);
        checker.mark_wrong(WORD, Scope::Global).unwrap();
        let before = checker.version();
        let other = dir.path().join("two/dict-en.txt");
        fs::create_dir_all(other.parent().unwrap()).unwrap();
        fs::write(&other, format!("{WORD}\n")).unwrap();
        checker.set_project_path(Some(other.clone()));
        assert_ne!(checker.version(), before);
        assert_eq!(checker.project_path(), Some(other.as_path()));
        assert_eq!(checker.find_misspellings(WORD), []);
        checker.set_project_path(None);
        assert_eq!(checker.project_path(), None);
        assert_eq!(checker.find_misspellings(WORD), [(0, 7)]);
    }

    #[test]
    fn several_checkers_can_load_at_once() {
        let dir = TempDir::new();
        let dicts = dictionary_in(dir.path());
        let checkers: Vec<_> = (0..8)
            .map(|_| SpellChecker::new("en_US", None, None, dicts.clone(), None))
            .collect();
        for checker in &checkers {
            checker.wait_ready();
            assert!(checker.available());
        }
    }

    #[test]
    fn the_state_makes_one_checker_per_language() {
        let dir = TempDir::new();
        let mut state = SpellState {
            global_dir: Some(dir.path().to_path_buf()),
            dictionary_dirs: dictionary_in(dir.path()),
            ..SpellState::default()
        };
        assert!(state.get().is_none());
        state.ensure("en_US", None).wait_ready();
        state
            .ensure("en_US", None)
            .add_word(WORD, Scope::Global)
            .unwrap();
        assert!(dir.path().join("en.txt").is_file());
        assert_eq!(state.ensure("pl_PL", None).lang(), "pl_PL");
        assert_eq!(state.get().map(SpellChecker::base_lang), Some("pl"));
    }

    #[test]
    fn a_document_is_checked_in_its_view_or_script_info_language() {
        let mut document = Document::default();
        assert_eq!(document_language(&document), "en_US");
        document.script_info.insert("Language", "pl".to_owned());
        assert_eq!(document_language(&document), "pl_PL");
        document.view = Some(Arc::new(("pt".to_owned(), "note".to_owned())));
        assert_eq!(document_language(&document), "pt_BR");

        let dir = TempDir::new();
        document.source_path = Some(dir.path().join("01.bsub"));
        let mut state = SpellState::default();
        let checker = state.for_document(&document);
        assert_eq!(checker.lang(), "pt_BR");
        assert_eq!(
            checker.project_path(),
            Some(dir.path().join("dict-pt.txt").as_path())
        );
    }
}
