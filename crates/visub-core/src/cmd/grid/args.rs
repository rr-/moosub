//! A small stand-in for the `argparse` parsers of `grid_commands.py`:
//! `--flags` (some taking a value) and up to two positional words, read
//! without allocating.

use crate::cmd::ArgError;
use crate::cmd::Argv;

/// Most positional words a grid command takes.
const MAX_POSITIONALS: usize = 2;

/// A command's words, split into the flags it knows and its positionals.
#[derive(Debug)]
pub(super) struct Words<'a, const F: usize> {
    names: [&'static str; F],
    /// Per flag: absent, present (`Some("")` for a plain flag) or its value.
    flags: [Option<&'a str>; F],
    positionals: [Option<&'a str>; MAX_POSITIONALS],
}

/// Splits `argv` by `flags`, each `--name`, or `--name=` for one that
/// takes a value (as the next word or after `=`). Anything else starting
/// with `--` is an error; a word like `-5` is a positional, as `argparse`
/// reads negative numbers.
pub(super) fn words<'a, const F: usize>(
    argv: Argv<'a>,
    flags: [&'static str; F],
    max_positionals: usize,
) -> Result<Words<'a, F>, ArgError> {
    let mut parsed = Words {
        names: flags.map(|flag| flag.trim_end_matches('=')),
        flags: [None; F],
        positionals: [None; MAX_POSITIONALS],
    };
    let mut positionals = 0;
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        if !word.starts_with("--") {
            if positionals == max_positionals.min(MAX_POSITIONALS) {
                return Err(ArgError::Unexpected(word.to_owned()));
            }
            parsed.positionals[positionals] = Some(word);
            positionals += 1;
            continue;
        }
        let (name, inline) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (word, None),
        };
        let index = flags
            .iter()
            .position(|flag| flag.trim_end_matches('=') == name)
            .ok_or_else(|| ArgError::UnknownOption(name.to_owned()))?;
        let value = if flags[index].ends_with('=') {
            inline
                .or_else(|| words.next())
                .ok_or_else(|| ArgError::Invalid(format!("{name} needs a value")))?
        } else if inline.is_some() {
            return Err(ArgError::Invalid(format!("{name} takes no value")));
        } else {
            ""
        };
        parsed.flags[index] = Some(value);
    }
    Ok(parsed)
}

impl<'a, const F: usize> Words<'a, F> {
    pub(super) fn has(&self, flag: usize) -> bool {
        self.flags[flag].is_some()
    }

    pub(super) fn value(&self, flag: usize) -> Option<&'a str> {
        self.flags[flag]
    }

    pub(super) fn positional(&self, index: usize) -> Option<&'a str> {
        self.positionals[index]
    }

    /// The positional at `index`, which must be there.
    pub(super) fn required(&self, index: usize, what: &str) -> Result<&'a str, ArgError> {
        self.positional(index)
            .ok_or_else(|| ArgError::Invalid(format!("expected {what}")))
    }

    /// Which of `group`'s flags is given; at most one may be, and one
    /// must be when `required`. `None` when none is and that's allowed.
    pub(super) fn one_of(
        &self,
        group: &[usize],
        required: bool,
    ) -> Result<Option<usize>, ArgError> {
        let mut given = group.iter().copied().filter(|&flag| self.has(flag));
        let first = given.next();
        if let Some(second) = given.next() {
            let first = first.map_or("", |flag| self.names[flag]);
            return Err(ArgError::Invalid(format!(
                "{first} and {} cannot go together",
                self.names[second]
            )));
        }
        if first.is_none() && required {
            let names: Vec<&str> = group.iter().map(|&flag| self.names[flag]).collect();
            return Err(ArgError::Invalid(format!(
                "one of {} is required",
                names.join(", ")
            )));
        }
        Ok(first)
    }
}

/// Parses `word` as a number, saying which word was wrong.
pub(super) fn number<T: std::str::FromStr>(word: &str) -> Result<T, ArgError> {
    word.parse()
        .map_err(|_| ArgError::NotANumber(word.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_values_and_positionals_split_apart() {
        let argv = Argv::Strs(&["-5", "--ms", "--pts", "60", "--at=3"]);
        let parsed = words(argv, ["--ms", "--pts=", "--at=", "--end"], 1).unwrap();
        assert_eq!(parsed.positional(0), Some("-5"));
        assert!(parsed.has(0) && !parsed.has(3));
        assert_eq!((parsed.value(1), parsed.value(2)), (Some("60"), Some("3")));
    }

    #[test]
    fn bad_words_are_errors() {
        let cases: [(&[&str], &str); 4] = [
            (&["--nope"], "unknown option: --nope"),
            (&["a", "b"], "unexpected argument: b"),
            (&["--pts"], "--pts needs a value"),
            (&["--ms=1"], "--ms takes no value"),
        ];
        for (argv, message) in cases {
            let parsed = words(Argv::Strs(argv), ["--ms", "--pts="], 1);
            assert_eq!(parsed.unwrap_err().to_string(), message);
        }
    }

    #[test]
    fn a_group_takes_one_flag() {
        let both = words(Argv::Strs(&["--start", "--end"]), ["--start", "--end"], 0).unwrap();
        assert_eq!(
            both.one_of(&[0, 1], true).unwrap_err().to_string(),
            "--start and --end cannot go together"
        );
        let none = words(Argv::NONE, ["--start", "--end"], 0).unwrap();
        assert_eq!(
            none.one_of(&[0, 1], true).unwrap_err().to_string(),
            "one of --start, --end is required"
        );
        assert_eq!(none.one_of(&[0, 1], false), Ok(None));
    }
}
