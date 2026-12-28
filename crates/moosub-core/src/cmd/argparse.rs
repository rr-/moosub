//! Python's `argparse`, as moosub's commands configure it (no abbreviated
//! options, no `-h`): a command declares its arguments and gets them back
//! typed, refused with argparse's own words and its usage line. Lua
//! commands declare theirs in `moosub.command{args = ...}`.
//!
//! What it covers is what the commands use: `--flags` (`store_true`),
//! options with a value (`--name value` or `--name=value`), positionals
//! with `nargs` `?`, `*`, `+` or `...` (argparse's `REMAINDER`), the
//! types int, float, time and string, `choices`, `default`, `required`,
//! `metavar`, `dest`, and mutually exclusive groups. `golden.json`
//! (written by `scripts/argparse_golden.py` from Python's argparse) holds
//! what it must agree with.
//!
//! Differences: the usage line is never wrapped; a positional's words
//! are read once all the options are, so of two errors in one line the
//! option's is told first; `...` may only follow plain positionals.

use std::fmt::{self, Write};
use std::rc::Rc;

use moosub_text::numbers::{parse_float, parse_int};
use moosub_text::quote::quoted;
use moosub_text::timeparse::{TimeArg, parse_time_arg};

use crate::cmd::ArgError;

/// What an argument's words are read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArgType {
    #[default]
    Str,
    Int,
    Float,
    /// A time as the timing commands take it (see `parse_time_arg`).
    Time,
}

/// How many words a positional takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Nargs {
    /// Exactly one.
    #[default]
    One,
    /// `?`: one if there is one.
    Optional,
    /// `*`: any number.
    ZeroOrMore,
    /// `+`: at least one.
    OneOrMore,
    /// `...`: every word left, options included.
    Remainder,
}

/// A parsed argument's value.
#[derive(Debug, Clone, PartialEq)]
pub enum ArgValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Time(TimeArg),
    List(Vec<Self>),
}

impl fmt::Display for ArgValue {
    /// As Python's `str()`, which is how choices are listed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(true) => f.write_str("True"),
            Self::Bool(false) => f.write_str("False"),
            Self::Int(n) => write!(f, "{n}"),
            Self::Float(x) => write!(f, "{x:?}"),
            Self::Str(text) => f.write_str(text),
            Self::Time(time) => write!(f, "{time:?}"),
            Self::List(values) => {
                f.write_char('[')?;
                for (at, value) in values.iter().enumerate() {
                    if at > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{value}")?;
                }
                f.write_char(']')
            }
        }
    }
}

/// What a parse has taken so far, per argument.
struct Taken {
    values: Vec<Option<ArgValue>>,
    seen: Vec<bool>,
    /// The member of each group given, and where.
    group_seen: Vec<Option<(usize, usize)>>,
    /// (where, word) of the unknown options.
    extras: Vec<(usize, String)>,
}

/// One argument: a positional, or an option with its spellings.
#[derive(Debug, Clone)]
pub struct Argument {
    /// `--name` spellings; empty for a positional.
    flags: Vec<String>,
    dest: String,
    store_true: bool,
    nargs: Nargs,
    ty: ArgType,
    choices: Vec<ArgValue>,
    default: Option<ArgValue>,
    required: bool,
    metavar: Option<String>,
    group: Option<usize>,
    /// Its own `type`, in place of `ty`'s.
    custom: Option<Converter>,
}

/// An argument's own conversion of its word, as a `type=` function is in
/// argparse: its `Err` is the message (`unknown color 'x'`).
#[derive(Clone)]
pub struct Converter(Rc<ConvertFn>);

type ConvertFn = dyn Fn(&str) -> Result<ArgValue, String>;

impl fmt::Debug for Converter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Converter")
    }
}

impl Argument {
    /// A positional named `name`, or an option spelled `names` (each
    /// starting with `-`); its `dest` is the first long spelling (else the
    /// first) without its dashes, `-` read as `_`.
    pub fn new(names: &[&str]) -> Result<Self, String> {
        let first = *names.first().ok_or("an argument needs a name")?;
        let option = first.starts_with('-');
        if names.iter().any(|name| name.starts_with('-') != option) {
            return Err(format!("{first}: mixes positional and option names"));
        }
        if !option && names.len() > 1 {
            return Err(format!("{first}: a positional has one name"));
        }
        let dest = if option {
            let long = names.iter().find(|name| name.starts_with("--"));
            long.unwrap_or(&first)
                .trim_start_matches('-')
                .replace('-', "_")
        } else {
            first.to_owned()
        };
        if dest.is_empty() {
            return Err(format!("{first}: not a name"));
        }
        Ok(Self {
            flags: if option {
                names.iter().map(|&name| name.to_owned()).collect()
            } else {
                Vec::new()
            },
            dest,
            store_true: false,
            nargs: Nargs::One,
            ty: ArgType::Str,
            choices: Vec::new(),
            default: None,
            required: false,
            metavar: None,
            group: None,
            custom: None,
        })
    }

    /// `action="store_true"`: a flag, false unless given.
    #[must_use]
    pub fn store_true(mut self) -> Self {
        self.store_true = true;
        self
    }

    #[must_use]
    pub const fn ty(mut self, ty: ArgType) -> Self {
        self.ty = ty;
        self
    }

    #[must_use]
    pub const fn nargs(mut self, nargs: Nargs) -> Self {
        self.nargs = nargs;
        self
    }

    #[must_use]
    pub fn choices(mut self, choices: Vec<ArgValue>) -> Self {
        self.choices = choices;
        self
    }

    #[must_use]
    pub fn default(mut self, default: ArgValue) -> Self {
        self.default = Some(default);
        self
    }

    /// `required=True`, for an option.
    #[must_use]
    pub const fn required(mut self) -> Self {
        self.required = true;
        self
    }

    #[must_use]
    pub fn metavar(mut self, metavar: &str) -> Self {
        self.metavar = Some(metavar.to_owned());
        self
    }

    /// Converts its word with `convert` in place of a type, as a `type=`
    /// function does in argparse.
    #[must_use]
    pub fn convert_with(
        mut self,
        convert: impl Fn(&str) -> Result<ArgValue, String> + 'static,
    ) -> Self {
        self.custom = Some(Converter(Rc::new(convert)));
        self
    }

    #[must_use]
    pub fn dest(mut self, dest: &str) -> Self {
        dest.clone_into(&mut self.dest);
        self
    }

    /// Its name in argparse's messages: its spellings, or its metavar or
    /// dest for a positional.
    fn name(&self) -> String {
        if self.flags.is_empty() {
            self.metavar.clone().unwrap_or_else(|| self.dest.clone())
        } else {
            self.flags.join("/")
        }
    }

    const fn is_positional(&self) -> bool {
        self.flags.is_empty()
    }

    /// Whether leaving it out is an error.
    const fn is_required(&self) -> bool {
        if self.is_positional() {
            matches!(self.nargs, Nargs::One | Nargs::OneOrMore)
        } else {
            self.required
        }
    }

    /// What stands for its value in the usage line.
    fn value_name(&self) -> String {
        if let Some(metavar) = &self.metavar {
            return metavar.clone();
        }
        if !self.choices.is_empty() {
            let choices: Vec<String> = self.choices.iter().map(ToString::to_string).collect();
            return format!("{{{}}}", choices.join(","));
        }
        if self.is_positional() {
            self.dest.clone()
        } else {
            self.dest.to_uppercase()
        }
    }

    /// Its part of the usage line, without the brackets an optional
    /// option gets.
    fn usage(&self) -> String {
        let value = self.value_name();
        if !self.is_positional() {
            return if self.store_true {
                self.flags[0].clone()
            } else {
                format!("{} {value}", self.flags[0])
            };
        }
        match self.nargs {
            Nargs::One => value,
            Nargs::Optional => format!("[{value}]"),
            Nargs::ZeroOrMore => format!("[{value} ...]"),
            Nargs::OneOrMore => format!("{value} [{value} ...]"),
            Nargs::Remainder => "...".to_owned(),
        }
    }

    /// `word` read as its type and checked against its choices.
    fn convert(&self, word: &str) -> Result<ArgValue, String> {
        let invalid = |what: &str| format!("invalid {what} value: {}", quoted(word));
        let value = match (&self.custom, self.ty) {
            (Some(Converter(convert)), _) => convert(word)?,
            (None, ty) => match ty {
                ArgType::Str => ArgValue::Str(word.to_owned()),
                ArgType::Int => ArgValue::Int(parse_int(word).ok_or_else(|| invalid("int"))?),
                ArgType::Float => {
                    ArgValue::Float(parse_float(word).ok_or_else(|| invalid("float"))?)
                }
                ArgType::Time => ArgValue::Time(parse_time_arg(word).map_err(|e| e.to_string())?),
            },
        };
        if !self.choices.is_empty() && !self.choices.contains(&value) {
            let choices: Vec<String> = self.choices.iter().map(ToString::to_string).collect();
            return Err(format!(
                "invalid choice: {} (choose from {})",
                quoted(word),
                choices.join(", ")
            ));
        }
        Ok(value)
    }

    /// Its value when not given.
    fn absent(&self) -> Option<ArgValue> {
        match (&self.default, self.store_true, self.nargs) {
            (Some(default), _, _) => Some(default.clone()),
            (None, true, _) => Some(ArgValue::Bool(false)),
            (None, false, Nargs::ZeroOrMore | Nargs::Remainder) if self.is_positional() => {
                Some(ArgValue::List(Vec::new()))
            }
            _ => None,
        }
    }
}

/// A mutually exclusive group: at most one of its members, and with
/// `required` exactly one.
#[derive(Debug, Clone)]
struct Group {
    members: Vec<usize>,
    required: bool,
}

/// A command's arguments.
#[derive(Debug, Clone)]
pub struct Parser {
    prog: String,
    args: Vec<Argument>,
    groups: Vec<Group>,
    positional_only: bool,
}

impl Parser {
    /// A parser for the command `prog`, which its messages name.
    pub fn new(prog: &str) -> Self {
        Self {
            prog: prog.to_owned(),
            args: Vec::new(),
            groups: Vec::new(),
            positional_only: false,
        }
    }

    /// Reads every word as a positional, even one starting with `-`
    /// (`-1.2s`), as the time commands do by parsing `--` and
    /// the words.
    #[must_use]
    pub const fn positional_only(mut self) -> Self {
        self.positional_only = true;
        self
    }

    /// Adds `arg`.
    pub fn add(&mut self, arg: Argument) -> Result<&mut Self, String> {
        self.check(&arg)?;
        self.args.push(arg);
        Ok(self)
    }

    /// Adds `members` as a mutually exclusive group.
    pub fn add_group(
        &mut self,
        members: Vec<Argument>,
        required: bool,
    ) -> Result<&mut Self, String> {
        let group = self.groups.len();
        let mut indices = Vec::with_capacity(members.len());
        for mut member in members {
            let optional = if member.is_positional() {
                matches!(member.nargs, Nargs::Optional | Nargs::ZeroOrMore)
            } else {
                !member.required
            };
            if !optional {
                return Err(format!(
                    "{}: a group takes only arguments that may be left out",
                    member.dest
                ));
            }
            self.check(&member)?;
            member.group = Some(group);
            indices.push(self.args.len());
            self.args.push(member);
        }
        self.groups.push(Group {
            members: indices,
            required,
        });
        Ok(self)
    }

    fn check(&self, arg: &Argument) -> Result<(), String> {
        let name = arg.name();
        if arg.is_positional() && (arg.store_true || arg.required) {
            return Err(format!(
                "{name}: a positional can't be store_true or required"
            ));
        }
        if !arg.is_positional() && arg.nargs != Nargs::One {
            return Err(format!("{name}: only a positional takes nargs"));
        }
        if arg.custom.is_some() && arg.ty != ArgType::Str {
            return Err(format!("{name}: takes a type or a conversion, not both"));
        }
        if arg.store_true
            && (arg.ty != ArgType::Str || !arg.choices.is_empty() || arg.custom.is_some())
        {
            return Err(format!(
                "{name}: a store_true flag takes no type or choices"
            ));
        }
        if self.args.iter().any(|old| old.dest == arg.dest) {
            return Err(format!("{name}: {} is already taken", arg.dest));
        }
        for flag in &arg.flags {
            if self.args.iter().any(|old| old.flags.contains(flag)) {
                return Err(format!("{flag}: given twice"));
            }
        }
        if arg.is_positional() {
            let after_remainder = self.positionals().any(|old| old.nargs == Nargs::Remainder);
            let not_plain = self.positionals().any(|old| old.nargs != Nargs::One);
            if after_remainder || (arg.nargs == Nargs::Remainder && not_plain) {
                return Err(format!("{name}: ... may only follow plain positionals"));
            }
        }
        Ok(())
    }

    fn positionals(&self) -> impl Iterator<Item = &Argument> {
        self.args.iter().filter(|arg| arg.is_positional())
    }

    /// The spellings of its options and the choices of its words, for
    /// completion.
    pub fn candidates(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for arg in &self.args {
            out.extend(arg.flags.iter().cloned());
            if arg.ty == ArgType::Str {
                out.extend(arg.choices.iter().map(ToString::to_string));
            }
        }
        out
    }

    /// The usage line, as argparse's `format_usage` without its
    /// `usage: `: the options, then the positionals.
    fn has_positional(&self, group: usize) -> bool {
        self.groups[group]
            .members
            .iter()
            .any(|&at| self.args[at].is_positional())
    }

    pub fn usage(&self) -> String {
        let mut out = self.prog.clone();
        let mut done = vec![false; self.groups.len()];
        for arg in self.args.iter().filter(|arg| !arg.is_positional()) {
            out.push(' ');
            // as argparse, a group with a positional in it isn't shown as one
            match arg.group.filter(|&group| !self.has_positional(group)) {
                Some(group) if !done[group] => {
                    done[group] = true;
                    let group = &self.groups[group];
                    let members: Vec<String> = group
                        .members
                        .iter()
                        .map(|&at| self.args[at].usage())
                        .collect();
                    let (open, close) = if group.required {
                        ('(', ')')
                    } else {
                        ('[', ']')
                    };
                    write!(out, "{open}{}{close}", members.join(" | ")).unwrap();
                }
                Some(_) => {
                    out.pop();
                }
                None if arg.required => out.push_str(&arg.usage()),
                None => write!(out, "[{}]", arg.usage()).unwrap(),
            }
        }
        for arg in self.positionals() {
            out.push(' ');
            out.push_str(&arg.usage());
        }
        out
    }

    fn error(&self, message: String) -> ArgError {
        ArgError::Usage {
            message,
            usage: self.usage(),
        }
    }

    fn arg_error(&self, arg: &Argument, message: &str) -> ArgError {
        self.error(format!("argument {}: {message}", arg.name()))
    }

    /// Reads `argv` as argparse's `parse_args` would.
    pub fn parse<'a>(
        &self,
        argv: impl IntoIterator<Item = &'a str>,
    ) -> Result<Namespace, ArgError> {
        let words: Vec<&str> = argv.into_iter().collect();
        let mut taken = Taken {
            values: vec![None; self.args.len()],
            seen: vec![false; self.args.len()],
            group_seen: vec![None; self.groups.len()],
            extras: Vec::new(),
        };
        // (where, word) of words no option took
        let mut positional: Vec<(usize, &str)> = Vec::new();
        let remainder_after = self
            .positionals()
            .position(|arg| arg.nargs == Nargs::Remainder);
        let mut remainder: Vec<&str> = Vec::new();
        let mut only_positionals = self.positional_only;
        let mut at = 0;
        while at < words.len() {
            let word = words[at];
            at += 1;
            // once the words before `...` are in, it takes all the rest; with
            // none before it, from the first that isn't an option
            let reached = remainder_after == Some(positional.len());
            if reached && (!positional.is_empty() || only_positionals || !is_option(word)) {
                let rest = &words[at - 1..];
                let rest = if !only_positionals && rest.first() == Some(&"--") {
                    &rest[1..]
                } else {
                    rest
                };
                remainder.extend_from_slice(rest);
                break;
            }
            if only_positionals || !is_option(word) {
                positional.push((at - 1, word));
                continue;
            }
            if word == "--" {
                only_positionals = true;
                continue;
            }
            self.consume_option(&words, &mut at, &mut taken)?;
        }
        let Taken {
            mut values,
            mut seen,
            mut group_seen,
            mut extras,
        } = taken;
        self.assign(
            &mut positional,
            remainder,
            &mut values,
            &mut seen,
            &mut group_seen,
        )?;
        self.check_given(&seen, &group_seen)?;
        extras.extend(
            positional
                .into_iter()
                .map(|(at, word)| (at, word.to_owned())),
        );
        if !extras.is_empty() {
            extras.sort_by_key(|(at, _)| *at);
            let words: Vec<&str> = extras.iter().map(|(_, word)| word.as_str()).collect();
            return Err(self.error(format!("unrecognized arguments: {}", words.join(" "))));
        }
        let values = (self.args.iter().zip(values))
            .map(|(arg, value)| (arg.dest.clone(), value.or_else(|| arg.absent())))
            .collect();
        Ok(Namespace { values })
    }

    /// The argument spelled `flag` exactly.
    fn flag_index(&self, flag: &str) -> Option<usize> {
        self.args
            .iter()
            .position(|arg| arg.flags.iter().any(|f| f == flag))
    }

    /// The option `word` names, as argparse finds it: spelled exactly,
    /// `--name=value` or `-n=value`, or a short `-n` with `value` (or more
    /// short flags) run on; with how it was spelled, the value run on, and
    /// whether an `=` set that value off.
    fn find_option<'w>(&self, word: &'w str) -> Option<(usize, &'w str, Option<&'w str>, bool)> {
        if let Some(index) = self.flag_index(word) {
            return Some((index, word, None, false));
        }
        if let Some((name, value)) = word.split_once('=')
            && let Some(index) = self.flag_index(name)
        {
            return Some((index, name, Some(value), true));
        }
        if word.starts_with("--") {
            return None;
        }
        let split = word.char_indices().nth(2)?.0;
        let (name, value) = word.split_at(split);
        self.flag_index(name)
            .map(|index| (index, name, Some(value), false))
    }

    /// Takes the option at `words[*at - 1]` and its value, moving `at`
    /// past what it took, as argparse's `consume_optional` does: a run of
    /// short flags (`-ab`) takes each; one that isn't an option leaves
    /// `-` and the rest unrecognized.
    fn consume_option(
        &self,
        words: &[&str],
        at: &mut usize,
        taken: &mut Taken,
    ) -> Result<(), ArgError> {
        let word = words[*at - 1];
        let Some((mut index, spelled, mut inline, mut sep)) = self.find_option(word) else {
            taken.extras.push((*at - 1, word.to_owned()));
            return Ok(());
        };
        let mut short = !spelled.starts_with("--");
        loop {
            let arg = &self.args[index];
            if let Some(group) = arg.group {
                match taken.group_seen[group] {
                    Some((other, _)) if other != index => {
                        let other = self.args[other].name();
                        return Err(
                            self.arg_error(arg, &format!("not allowed with argument {other}"))
                        );
                    }
                    _ => taken.group_seen[group] = Some((index, *at - 1)),
                }
            }
            taken.seen[index] = true;
            if !arg.store_true {
                let value = match inline {
                    Some(value) => value,
                    None => match words.get(*at) {
                        Some(&next) if !is_option(next) => {
                            *at += 1;
                            next
                        }
                        _ => return Err(self.arg_error(arg, "expected one argument")),
                    },
                };
                taken.values[index] =
                    Some(arg.convert(value).map_err(|e| self.arg_error(arg, &e))?);
                return Ok(());
            }
            taken.values[index] = Some(ArgValue::Bool(true));
            let Some(value) = inline else {
                return Ok(());
            };
            if !short || value.is_empty() || sep || value.starts_with('-') {
                let message = format!("ignored explicit argument {}", quoted(value));
                return Err(self.arg_error(arg, &message));
            }
            let split = value.char_indices().nth(1).map_or(value.len(), |(i, _)| i);
            let flag = format!("-{}", &value[..split]);
            let Some(next) = self.flag_index(&flag) else {
                taken.extras.push((*at - 1, format!("-{value}")));
                return Ok(());
            };
            let rest = &value[split..];
            index = next;
            short = true;
            inline = (!rest.is_empty()).then_some(rest);
            sep = false;
        }
    }

    /// Refuses a parse that left out a required argument or group.
    fn check_given(
        &self,
        seen: &[bool],
        group_seen: &[Option<(usize, usize)>],
    ) -> Result<(), ArgError> {
        let missing: Vec<String> = (self.args.iter().zip(seen))
            .filter(|(arg, seen)| arg.is_required() && !**seen)
            .map(|(arg, _)| arg.name())
            .collect();
        if !missing.is_empty() {
            let message = format!(
                "the following arguments are required: {}",
                missing.join(", ")
            );
            return Err(self.error(message));
        }
        for (group, seen) in self.groups.iter().zip(group_seen) {
            if group.required && seen.is_none() {
                let names: Vec<String> = group
                    .members
                    .iter()
                    .map(|&at| self.args[at].name())
                    .collect();
                let message = format!("one of the arguments {} is required", names.join(" "));
                return Err(self.error(message));
            }
        }
        Ok(())
    }

    /// Hands the positional words out, front to back, each positional
    /// taking as many as it may while leaving the later ones theirs;
    /// what's left stays in `words`.
    fn assign(
        &self,
        words: &mut Vec<(usize, &str)>,
        remainder: Vec<&str>,
        values: &mut [Option<ArgValue>],
        seen: &mut [bool],
        group_seen: &mut [Option<(usize, usize)>],
    ) -> Result<(), ArgError> {
        let indices: Vec<usize> = (0..self.args.len())
            .filter(|&at| self.args[at].is_positional())
            .collect();
        let needs = |nargs: Nargs| usize::from(matches!(nargs, Nargs::One | Nargs::OneOrMore));
        // as argparse, the longest run of positionals the words can fill;
        // the ones after it are left unseen
        let mut indices = indices;
        while indices
            .iter()
            .map(|&at| needs(self.args[at].nargs))
            .sum::<usize>()
            > words.len()
        {
            indices.pop();
        }
        let mut queue = std::mem::take(words);
        queue.reverse();
        let mut remainder = Some(remainder);
        for (k, &index) in indices.iter().enumerate() {
            let arg = &self.args[index];
            let later: usize = indices[k + 1..]
                .iter()
                .map(|&at| needs(self.args[at].nargs))
                .sum();
            let free = queue.len().saturating_sub(later);
            let take = match arg.nargs {
                Nargs::One | Nargs::Optional => free.min(1),
                Nargs::ZeroOrMore | Nargs::OneOrMore => free,
                Nargs::Remainder => {
                    let rest = remainder.take().unwrap_or_default();
                    let rest = rest.into_iter().map(|word| ArgValue::Str(word.to_owned()));
                    values[index] = Some(ArgValue::List(rest.collect()));
                    seen[index] = true;
                    continue;
                }
            };
            if take == 0 {
                continue;
            }
            let taken: Vec<(usize, &str)> = (0..take).filter_map(|_| queue.pop()).collect();
            if let Some(group) = arg.group {
                let first = taken[0].0;
                match group_seen[group] {
                    // as argparse, which takes words in order: the later one
                    Some((other, at)) if at < first => {
                        let other = self.args[other].name();
                        return Err(
                            self.arg_error(arg, &format!("not allowed with argument {other}"))
                        );
                    }
                    Some((other, _)) => {
                        let message = format!("not allowed with argument {}", arg.name());
                        return Err(self.arg_error(&self.args[other], &message));
                    }
                    None => group_seen[group] = Some((index, first)),
                }
            }
            let taken: Vec<&str> = taken.into_iter().map(|(_, w)| w).collect();
            let converted = taken.iter().map(|word| arg.convert(word));
            let converted: Vec<ArgValue> = converted
                .collect::<Result<_, _>>()
                .map_err(|e| self.arg_error(arg, &e))?;
            values[index] = Some(match arg.nargs {
                Nargs::One | Nargs::Optional => converted.into_iter().next().unwrap(),
                _ => ArgValue::List(converted),
            });
            seen[index] = true;
        }
        queue.reverse();
        *words = queue;
        Ok(())
    }
}

/// Whether argparse reads `word` as an option: it starts with `-` and
/// isn't a negative number (`-5`, `-.5`) or a lone `-`.
fn is_option(word: &str) -> bool {
    let Some(rest) = word.strip_prefix('-') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let number = match rest.split_once('.') {
        Some((whole, fraction)) => {
            whole.bytes().all(|b| b.is_ascii_digit())
                && !fraction.is_empty()
                && fraction.bytes().all(|b| b.is_ascii_digit())
        }
        None => rest.bytes().all(|b| b.is_ascii_digit()),
    };
    !number
}

/// What [`Parser::parse`] read: each argument's value by its dest, in the
/// order they were declared; None for one not given and without a default.
#[derive(Debug, Clone, PartialEq)]
pub struct Namespace {
    values: Vec<(String, Option<ArgValue>)>,
}

impl Namespace {
    pub fn get(&self, dest: &str) -> Option<&ArgValue> {
        let found = self.values.iter().find(|(name, _)| name == dest);
        found.and_then(|(_, value)| value.as_ref())
    }

    /// A `store_true` flag's value.
    pub fn flag(&self, dest: &str) -> bool {
        matches!(self.get(dest), Some(ArgValue::Bool(true)))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, Option<&ArgValue>)> {
        self.values
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value as Json;

    use super::*;

    const GOLDEN: &str = include_str!("argparse/golden.json");

    fn value(json: &Json) -> ArgValue {
        match json {
            Json::Bool(on) => ArgValue::Bool(*on),
            Json::Number(n) if n.is_i64() => ArgValue::Int(n.as_i64().unwrap()),
            Json::Number(n) => ArgValue::Float(n.as_f64().unwrap()),
            Json::String(text) => ArgValue::Str(text.clone()),
            Json::Array(items) => ArgValue::List(items.iter().map(value).collect()),
            other => panic!("no value: {other}"),
        }
    }

    fn argument(spec: &Json) -> Argument {
        let names: Vec<&str> = spec["names"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect();
        let mut arg = Argument::new(&names).unwrap();
        for (key, setting) in spec.as_object().unwrap() {
            arg = match key.as_str() {
                "names" => arg,
                "action" => arg.store_true(),
                "type" => match setting.as_str().unwrap() {
                    "int" => arg.ty(ArgType::Int),
                    "float" => arg.ty(ArgType::Float),
                    "time" => arg.ty(ArgType::Time),
                    "color" => arg.convert_with(color),
                    other => panic!("type {other}"),
                },
                "nargs" => arg.nargs(match setting.as_str().unwrap() {
                    "?" => Nargs::Optional,
                    "*" => Nargs::ZeroOrMore,
                    "+" => Nargs::OneOrMore,
                    "..." => Nargs::Remainder,
                    other => panic!("nargs {other}"),
                }),
                "choices" => arg.choices(setting.as_array().unwrap().iter().map(value).collect()),
                "default" => arg.default(value(setting)),
                "required" => arg.required(),
                "metavar" => arg.metavar(setting.as_str().unwrap()),
                "dest" => arg.dest(setting.as_str().unwrap()),
                other => panic!("key {other}"),
            };
        }
        arg
    }

    /// The golden script's `color_type`, as a command's own conversion.
    fn color(text: &str) -> Result<ArgValue, String> {
        match text.to_lowercase().as_str() {
            "black" => return Ok(ArgValue::Str("101010".into())),
            "white" => return Ok(ArgValue::Str("FFFFFF".into())),
            _ => {}
        }
        let digits = text.strip_prefix('#').unwrap_or(text);
        if digits.len() != 6 || u32::from_str_radix(digits, 16).is_err() {
            return Err(format!("unknown color {}", quoted(text)));
        }
        Ok(ArgValue::Str(digits.to_uppercase()))
    }

    fn parser(prog: &str, specs: &Json) -> Parser {
        let mut parser = Parser::new(prog);
        for spec in specs.as_array().unwrap() {
            if let Some(members) = spec.get("group") {
                let members = members.as_array().unwrap().iter().map(argument).collect();
                parser
                    .add_group(members, spec["required"].as_bool().unwrap())
                    .unwrap();
            } else {
                parser.add(argument(spec)).unwrap();
            }
        }
        parser
    }

    /// The test stand-in for time words keeps them as text; ours parse.
    fn shown(value: Option<&ArgValue>) -> Json {
        match value {
            None => Json::Null,
            Some(ArgValue::Bool(on)) => Json::from(*on),
            Some(ArgValue::Int(n)) => Json::from(*n),
            Some(ArgValue::Float(x)) => Json::from(*x),
            Some(ArgValue::Str(text)) => Json::from(text.as_str()),
            Some(ArgValue::Time(time)) => Json::from(format!("{}s", time.ms / 1000)),
            Some(ArgValue::List(items)) => items.iter().map(|item| shown(Some(item))).collect(),
        }
    }

    #[test]
    fn it_agrees_with_pythons_argparse() {
        let golden: Json = serde_json::from_str(GOLDEN).unwrap();
        let parsers = golden["parsers"].as_object().unwrap();
        for case in golden["cases"].as_array().unwrap() {
            let prog = case["parser"].as_str().unwrap();
            let parser = parser(prog, &parsers[prog]);
            let argv: Vec<&str> = case["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| w.as_str().unwrap())
                .collect();
            let line = format!("{prog} {}", argv.join(" "));
            let usage = case["usage"].as_str().unwrap();
            assert_eq!(parser.usage(), usage, "{line}");
            match (parser.parse(argv.iter().copied()), case.get("error")) {
                (Ok(parsed), None) => {
                    let got: serde_json::Map<String, Json> = parsed
                        .iter()
                        .map(|(dest, value)| (dest.to_owned(), shown(value)))
                        .collect();
                    assert_eq!(Json::Object(got), case["ok"], "{line}");
                }
                (Err(error), Some(message)) => {
                    let expected = format!("{} (usage: {usage})", message.as_str().unwrap());
                    assert_eq!(error.to_string(), expected, "{line}");
                }
                (got, _) => panic!("{line}: got {got:?}, expected {case}"),
            }
        }
    }

    #[test]
    fn bad_declarations_are_refused() {
        let mut parser = Parser::new("p");
        parser
            .add(Argument::new(&["rest"]).unwrap().nargs(Nargs::Remainder))
            .unwrap();
        let after = parser.add(Argument::new(&["more"]).unwrap());
        assert!(after.is_err());
        assert!(Argument::new(&["--a", "b"]).is_err());
        assert!(Argument::new(&[]).is_err());
        let mut parser = Parser::new("p");
        parser.add(Argument::new(&["--a"]).unwrap()).unwrap();
        assert!(parser.add(Argument::new(&["--a"]).unwrap()).is_err());
        assert!(
            parser
                .add(Argument::new(&["--b"]).unwrap().nargs(Nargs::Optional))
                .is_err()
        );
        assert!(
            parser
                .add(
                    Argument::new(&["--c"])
                        .unwrap()
                        .store_true()
                        .ty(ArgType::Int)
                )
                .is_err()
        );
    }

    #[test]
    fn positional_only_takes_dashed_words() {
        let mut parser = Parser::new("shift").positional_only();
        parser
            .add(Argument::new(&["delta"]).unwrap().ty(ArgType::Time))
            .unwrap();
        let parsed = parser.parse(["-1.2s"]).unwrap();
        assert_eq!(
            parsed.get("delta"),
            Some(&ArgValue::Time(parse_time_arg("-1.2s").unwrap()))
        );
        let error = parser.parse(["--", "1s"]).unwrap_err().to_string();
        assert_eq!(
            error,
            "argument delta: invalid time '--' (usage: shift delta)"
        );
    }

    #[test]
    fn times_parse_as_the_timing_commands_take_them() {
        let mut parser = Parser::new("p");
        parser
            .add(Argument::new(&["at"]).unwrap().ty(ArgType::Time))
            .unwrap();
        let parsed = parser.parse(["+300ms"]).unwrap();
        assert_eq!(
            parsed.get("at"),
            Some(&ArgValue::Time(parse_time_arg("+300ms").unwrap()))
        );
    }
}
