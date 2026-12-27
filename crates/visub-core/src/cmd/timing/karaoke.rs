//! Port of `bubblesub2/commands/karaoke_commands.py`: splitting lines on
//! their `\k` tags and merging lines into one, and timing mode's `s<key>`
//! grammar, which works on a syllable boundary of the current line.
//!
//! Differences from Python: the picked boundary
//! ([`Editor::karaoke_boundary`]) names its line by id, not by document
//! and index. The commands read the playhead from a [`Media`] view of a
//! snapshot of the media services, and seek, play and preview through
//! the services themselves.

use std::fmt::Write as _;
use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::cmd::ArgError;
use crate::cmd::timing::Media;
use crate::cmd::util::{failed, play_range, preview_around};
use crate::cmd::{Argv, CommandError, CommandResult, Cx, Edit, ParseArgs, Registry, no_args};
use crate::document::languages::{arrange_keeping_text, merged_contents, tail_fields};
use crate::document::{SubsNamespace, SubtitleLine};
use crate::editor::Editor;
use crate::karaoke::{
    Syllable, boundaries_ms, join_syllable, move_boundary, parse_syllables, split_syllable,
};

/// Adds this module's commands to `registry`.
pub(super) fn register(registry: &mut Registry) -> Result<(), CommandError> {
    registry.add::<SplitKaraoke>()?;
    registry.add::<MergeKaraoke>()?;
    registry.add::<PickBoundary<false>>()?;
    registry.add::<PickBoundary<true>>()?;
    registry.add::<SetBoundary>()?;
    registry.add::<ShiftBoundary>()?;
    registry.add::<PlaySyllable>()?;
    registry.add::<PlayBoundary>()?;
    registry.add::<SplitSyllable>()?;
    registry.add::<JoinSyllable>()?;
    Ok(())
}

/// The active document's lines and the editor, or why there are none.
fn subs_and_editor<'c>(
    cx: &'c mut Cx<'_>,
) -> Result<(&'c mut SubsNamespace, &'c mut Editor), CommandError> {
    let (document, editor, _) = cx.parts();
    let document = document.ok_or(CommandError::NoDocument)?;
    Ok((&mut document.subs, editor))
}

no_args!(SplitKaraoke);
no_args!(MergeKaraoke);
no_args!(SplitSyllable);
no_args!(JoinSyllable);

static BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([^}]*)\}").expect("a regex"));
static TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\[^\\{}()]+(?:\([^)]*\))?").expect("a regex"));
static KARAOKE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\\[kK][of]?(\d+)$").expect("a regex"));
static HAS_KARAOKE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\\[kK][of]?\d").expect("a regex"));

/// `text` split on its `\k`/`\kf`/`\ko` tags, as (duration in ms, text)
/// pairs; `None` without karaoke tags. Each tag's duration times the
/// syllable that follows it; other override tags sharing its block stay
/// with that syllable. The chunk before the first tag is dropped when it
/// has neither tags nor text, as bubblesub1's `sub-split-karaoke` had it.
fn split_karaoke(text: &str) -> Option<Vec<(i64, String)>> {
    if !HAS_KARAOKE_TAG.is_match(text) {
        return None;
    }
    let mut chunks = Vec::new();
    let mut tags = String::new();
    let mut plain = String::new();
    let mut duration_ms = 0;
    let emit = |chunks: &mut Vec<(i64, String)>, tags: &str, plain: &str, duration_ms| {
        let mut chunk = String::with_capacity(tags.len() + 2 + plain.len());
        if !tags.is_empty() {
            let _ = write!(chunk, "{{{tags}}}");
        }
        chunk.push_str(plain);
        chunks.push((duration_ms, chunk));
    };
    let mut pos = 0;
    for block in BLOCK.captures_iter(text) {
        let whole = block.get(0).expect("a whole match");
        plain.push_str(&text[pos..whole.start()]);
        pos = whole.end();
        for tag in TAG.find_iter(&block[1]) {
            let Some(karaoke) = KARAOKE_TAG.captures(tag.as_str()) else {
                tags.push_str(tag.as_str());
                continue;
            };
            emit(&mut chunks, &tags, &plain, duration_ms);
            duration_ms = karaoke[1].parse::<i64>().map_or(0, |cs| cs * 10);
            tags.clear();
            plain.clear();
        }
    }
    plain.push_str(&text[pos..]);
    emit(&mut chunks, &tags, &plain, duration_ms);
    if chunks
        .first()
        .is_some_and(|(ms, text)| *ms == 0 && text.is_empty())
    {
        chunks.remove(0);
    }
    Some(chunks)
}

/// `ms` in centiseconds, rounding half to even as Python's `round` does.
fn centiseconds(ms: i64) -> i64 {
    let (quotient, remainder) = (ms.div_euclid(10), ms.rem_euclid(10));
    match remainder {
        0..5 => quotient,
        5 if quotient % 2 == 0 => quotient,
        _ => quotient + 1,
    }
}

#[derive(Default)]
struct SplitKaraoke;

command!(
    SplitKaraoke,
    AsEdit,
    "sub_split_karaoke",
    "split the selected subtitles on their karaoke (\\k) tags"
);

impl Edit for SplitKaraoke {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (subs, editor) = subs_and_editor(cx)?;
        let Some((start, end)) = subs.effective_range() else {
            return Ok(());
        };
        let mut split_any = false;
        // from the end, so the pieces put in don't move the lines to come
        for index in (start..=end).rev() {
            let line = subs.line(index);
            let Some(syllables) = split_karaoke(&line.text) else {
                continue;
            };
            split_any = true;
            let mut time_ms = line.start_time_ms;
            let mut first = None;
            let mut rest = Vec::with_capacity(syllables.len().saturating_sub(1));
            for (number, (duration_ms, text)) in syllables.into_iter().enumerate() {
                let end_ms = line.end_time_ms.min(time_ms + duration_ms);
                if number == 0 {
                    first = Some((time_ms, end_ms, text));
                } else {
                    let mut piece = line.duplicate();
                    piece.start_time_ms = time_ms;
                    piece.end_time_ms = end_ms;
                    piece.text = text;
                    piece.note.clear();
                    if let Some(tail) = tail_fields(line) {
                        tail.apply_to(&mut piece);
                    }
                    rest.push(Arc::new(piece));
                }
                time_ms = end_ms;
            }
            if let Some((start_ms, end_ms, text)) = first {
                let line = subs.line_mut(index);
                line.start_time_ms = start_ms;
                line.end_time_ms = end_ms;
                line.text = text;
            }
            subs.splice((index + 1)..=index, rest);
        }
        if !split_any {
            return Err(failed("No karaoke tags to split"));
        }
        subs.selection = None;
        subs.set_current(Some(start));
        editor.clear_flash();
        Ok(())
    }
}

#[derive(Default)]
struct MergeKaraoke;

command!(
    MergeKaraoke,
    AsEdit,
    "sub_merge_karaoke",
    "merge the selected subtitles, adding karaoke tags between them",
    takes_range
);

impl Edit for MergeKaraoke {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (subs, editor) = subs_and_editor(cx)?;
        if subs.is_empty() {
            return Ok(());
        }
        let Some(selection) = &subs.selection else {
            return Err(failed("No visual selection"));
        };
        let (start, end) = match selection.ordered_indices() {
            [] | [_] => return Err(failed("Only 1 row selected, nothing to merge")),
            [first, .., last] => (*first, *last),
        };
        let segment = || (start..=end).map(|index| subs.line(index));
        let mut text = String::new();
        for line in segment() {
            let centiseconds = centiseconds(line.end_time_ms - line.start_time_ms);
            let _ = write!(text, "{{\\k{centiseconds}}}{}", line.text);
        }
        let note: String = segment().map(|line| line.note.as_str()).collect();
        let contents = merged_contents(segment(), |parts: &[&str]| parts.concat());
        let end_ms = subs.line(end).end_time_ms;
        subs.splice(start + 1..=end, std::iter::empty());
        let merged = subs.line_mut(start);
        merged.end_time_ms = end_ms;
        merged.text = text;
        merged.note = note;
        arrange_keeping_text(merged, contents);
        subs.selection = None;
        subs.set_current(Some(start));
        editor.clear_flash();
        Ok(())
    }
}

/// The current line's karaoke.
struct Current {
    index: usize,
    start_ms: i64,
    syllables: Vec<Syllable>,
}

impl Current {
    /// The current line and its syllables; `none` says why when it has
    /// no syllables.
    fn read(subs: &SubsNamespace, none: &str) -> Result<Self, CommandError> {
        let index = subs
            .current_sub()
            .filter(|_| !subs.is_empty())
            .ok_or_else(|| failed("No subtitles"))?;
        let line = subs.line(index);
        let syllables = parse_syllables(&line.text);
        if syllables.is_empty() {
            return Err(failed(none));
        }
        Ok(Self {
            index,
            start_ms: line.start_time_ms,
            syllables,
        })
    }

    /// The current line and its syllables, or why there are none.
    fn syllables(subs: &SubsNamespace) -> Result<Self, CommandError> {
        Self::read(subs, "No karaoke syllables")
    }

    /// The current line and its syllables, or why it has no boundary to
    /// work on.
    fn boundaries(subs: &SubsNamespace) -> Result<Self, CommandError> {
        let current = Self::read(subs, "No karaoke tags on this line")?;
        if current.syllables.len() < 2 {
            return Err(failed("No karaoke boundary on this line"));
        }
        Ok(current)
    }

    fn line<'s>(&self, subs: &'s SubsNamespace) -> &'s SubtitleLine {
        subs.line(self.index)
    }

    fn pick(&self, editor: &mut Editor, subs: &SubsNamespace, boundary: usize) {
        editor.karaoke_boundary = Some((self.line(subs).id, boundary));
    }

    /// Where boundary `boundary` is, in ms from the video's start.
    fn boundary_ms(&self, boundary: usize) -> i64 {
        self.start_ms + boundaries_ms(&self.syllables)[boundary]
    }

    /// The boundary picked on the line, else the one nearest the
    /// playhead, which gets picked so that the next keys go on with it.
    fn picked_or_nearest(
        &self,
        editor: &mut Editor,
        subs: &SubsNamespace,
        media: Media<'_>,
    ) -> Result<usize, CommandError> {
        if let Some(boundary) = selected_boundary(editor, subs) {
            return Ok(boundary);
        }
        let pts_ms = media
            .pts_ms
            .ok_or_else(|| failed("No karaoke boundary picked"))?;
        let boundary = boundaries_ms(&self.syllables)
            .iter()
            .enumerate()
            .min_by_key(|(_, offset)| (self.start_ms + **offset - pts_ms).abs())
            .map_or(0, |(boundary, _)| boundary);
        self.pick(editor, subs, boundary);
        Ok(boundary)
    }

    /// The syllable under the playhead.
    fn at_playhead(&self, media: Media<'_>) -> Result<usize, CommandError> {
        media
            .pts_ms
            .and_then(|pts_ms| {
                let offset_ms = pts_ms - self.start_ms;
                self.syllables
                    .iter()
                    .position(|s| s.start_ms <= offset_ms && offset_ms < s.end_ms)
            })
            .ok_or_else(|| failed("No karaoke syllable at the playhead"))
    }

    /// Moves `boundary` to `target_ms` and picks it.
    fn move_to(
        &self,
        editor: &mut Editor,
        subs: &mut SubsNamespace,
        boundary: usize,
        target_ms: i64,
    ) {
        let line = subs.line(self.index);
        let text = move_boundary(
            &line.text,
            boundary,
            target_ms - line.start_time_ms,
            line.end_time_ms - line.start_time_ms,
        );
        subs.line_mut(self.index).text = text;
        self.pick(editor, subs, boundary);
        editor.clear_flash();
    }
}

/// The karaoke boundary picked on the current line, if it still has it.
fn selected_boundary(editor: &Editor, subs: &SubsNamespace) -> Option<usize> {
    let (id, boundary) = editor.karaoke_boundary?;
    let line = subs.get(subs.current_sub()?)?;
    (line.id == id && boundary + 1 < parse_syllables(&line.text).len()).then_some(boundary)
}

/// `karaoke_next_boundary` and `karaoke_previous_boundary`.
#[derive(Default)]
struct PickBoundary<const BACK: bool>;

command!(
    PickBoundary<false>,
    AsEdit,
    "karaoke_next_boundary",
    "pick the current subtitle's next karaoke syllable boundary"
);
command!(
    PickBoundary<true>,
    AsEdit,
    "karaoke_previous_boundary",
    "pick the current subtitle's previous karaoke syllable boundary"
);

impl<const BACK: bool> ParseArgs for PickBoundary<BACK> {
    type Args<'a> = ();

    fn parse(&self, argv: Argv<'_>) -> Result<(), ArgError> {
        no_args(argv)
    }
}

impl<const BACK: bool> PickBoundary<BACK> {
    const STEP: i64 = if BACK { -1 } else { 1 };
}

impl<const BACK: bool> Edit for PickBoundary<BACK> {
    fn run(&self, cx: &mut Cx<'_>, count: Option<u32>, (): ()) -> CommandResult {
        let (subs, editor) = subs_and_editor(cx)?;
        let current = Current::boundaries(subs)?;
        let last = current.syllables.len() - 2;
        let boundary = match selected_boundary(editor, subs) {
            None if Self::STEP > 0 => 0,
            None => last,
            Some(picked) => {
                let moved = i64::try_from(picked).unwrap_or(i64::MAX)
                    + Self::STEP * i64::from(count.unwrap_or(1));
                usize::try_from(moved.max(0)).map_or(last, |moved| moved.min(last))
            }
        };
        current.pick(editor, subs, boundary);
        editor.clear_flash();
        editor
            .services
            .media
            .seek(current.boundary_ms(boundary), true);
        Ok(())
    }
}

#[derive(Debug, Default)]
struct SetBoundaryArgs {
    /// 1 is between the first two syllables.
    boundary: Option<i64>,
    pts_ms: Option<i64>,
}

/// An option's integer value, from `--name=value` or the next word.
fn int_value<'a>(
    name: &str,
    inline: Option<&'a str>,
    words: &mut impl Iterator<Item = &'a str>,
) -> Result<i64, ArgError> {
    let value = inline
        .or_else(|| words.next())
        .ok_or_else(|| ArgError::Invalid(format!("argument {name}: expected one argument")))?;
    value
        .parse()
        .map_err(|_| ArgError::Invalid(format!("argument {name}: invalid int value: '{value}'")))
}

#[derive(Default)]
struct SetBoundary;

command!(
    SetBoundary,
    AsEdit,
    "karaoke_set_boundary",
    "move a karaoke syllable boundary of the current subtitle to the current pts"
);

impl ParseArgs for SetBoundary {
    type Args<'a> = SetBoundaryArgs;

    fn parse(&self, argv: Argv<'_>) -> Result<SetBoundaryArgs, ArgError> {
        let mut args = SetBoundaryArgs::default();
        let mut words = argv.iter();
        while let Some(word) = words.next() {
            let (name, inline) = word
                .split_once('=')
                .map_or((word, None), |(name, value)| (name, Some(value)));
            match name {
                "--boundary" => args.boundary = Some(int_value(name, inline, &mut words)?),
                "--pts" => args.pts_ms = Some(int_value(name, inline, &mut words)?),
                _ => return Err(ArgError::Unrecognized(word.to_owned())),
            }
        }
        Ok(args)
    }
}

impl Edit for SetBoundary {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, args: SetBoundaryArgs) -> CommandResult {
        let (subs, editor) = subs_and_editor(cx)?;
        let snapshot = editor.services.media.snapshot();
        set_boundary(subs, editor, &args, snapshot.view())
    }
}

fn set_boundary(
    subs: &mut SubsNamespace,
    editor: &mut Editor,
    args: &SetBoundaryArgs,
    media: Media<'_>,
) -> CommandResult {
    let current = Current::boundaries(subs)?;
    let boundary = match args.boundary {
        Some(number) => usize::try_from(number)
            .ok()
            .filter(|&number| 1 <= number && number < current.syllables.len())
            .map(|number| number - 1)
            .ok_or_else(|| failed(format!("No karaoke boundary {number}")))?,
        None => current.picked_or_nearest(editor, subs, media)?,
    };
    let Some(target_ms) = args.pts_ms.or(media.pts_ms) else {
        return Ok(());
    };
    current.move_to(editor, subs, boundary, target_ms);
    Ok(())
}

/// What `karaoke_shift_boundary`'s delta counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Frames,
    Ms,
}

#[derive(Default)]
struct ShiftBoundary;

command!(
    ShiftBoundary,
    AsEdit,
    "karaoke_shift_boundary",
    "move the picked karaoke syllable boundary, or the one nearest the playhead, \
     by frames or time"
);

impl ParseArgs for ShiftBoundary {
    type Args<'a> = (i64, Unit);

    fn parse(&self, argv: Argv<'_>) -> Result<(i64, Unit), ArgError> {
        let mut delta = None;
        let mut unit = None;
        for word in argv.iter() {
            let this = match word {
                "--frames" => Unit::Frames,
                "--ms" => Unit::Ms,
                _ if delta.is_none() => {
                    let value = word.parse().map_err(|_| {
                        ArgError::Invalid(format!("argument delta: invalid int value: '{word}'"))
                    })?;
                    delta = Some(value);
                    continue;
                }
                _ => return Err(ArgError::Unrecognized(word.to_owned())),
            };
            if unit.is_some_and(|unit| unit != this) {
                return Err(ArgError::Invalid(
                    "argument --ms: not allowed with argument --frames".to_owned(),
                ));
            }
            unit = Some(this);
        }
        let delta = delta.ok_or_else(|| {
            ArgError::Invalid("the following arguments are required: delta".to_owned())
        })?;
        let unit = unit.ok_or_else(|| {
            ArgError::Invalid("one of the arguments --frames --ms is required".to_owned())
        })?;
        Ok((delta, unit))
    }
}

impl Edit for ShiftBoundary {
    fn run(
        &self,
        cx: &mut Cx<'_>,
        count: Option<u32>,
        (delta, unit): (i64, Unit),
    ) -> CommandResult {
        let (subs, editor) = subs_and_editor(cx)?;
        let delta = delta * i64::from(count.unwrap_or(1));
        let snapshot = editor.services.media.snapshot();
        shift_boundary(subs, editor, delta, unit, snapshot.view())
    }
}

fn shift_boundary(
    subs: &mut SubsNamespace,
    editor: &mut Editor,
    delta: i64,
    unit: Unit,
    media: Media<'_>,
) -> CommandResult {
    let current = Current::boundaries(subs)?;
    let boundary = current.picked_or_nearest(editor, subs, media)?;
    if delta == 0 {
        return Ok(());
    }
    let current_ms = current.boundary_ms(boundary);
    let target_ms = match unit {
        Unit::Ms => current_ms + delta,
        Unit::Frames => {
            let mut target_ms = current_ms;
            for _ in 0..delta.unsigned_abs() {
                let step = if delta > 0 {
                    media.next_frame_ms(target_ms + 1)
                } else {
                    media.previous_frame_ms(target_ms - 1)
                };
                let Some(step) = step else { break };
                target_ms = step;
            }
            // the tags count centiseconds: a step that rounds back to
            // where it was goes on to the next one
            if centiseconds(target_ms - current.start_ms)
                == centiseconds(current_ms - current.start_ms)
            {
                target_ms = current_ms + if delta > 0 { 10 } else { -10 };
            }
            target_ms
        }
    };
    current.move_to(editor, subs, boundary, target_ms);
    let moved = parse_syllables(&current.line(subs).text);
    preview_around(editor, current.start_ms + boundaries_ms(&moved)[boundary]);
    Ok(())
}

#[derive(Default)]
struct SplitSyllable;

command!(
    SplitSyllable,
    AsEdit,
    "karaoke_split_syllable",
    "split the current subtitle's karaoke syllable under the playhead at the playhead"
);

impl Edit for SplitSyllable {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (subs, editor) = subs_and_editor(cx)?;
        let snapshot = editor.services.media.snapshot();
        split_at_playhead(subs, editor, snapshot.view())
    }
}

fn split_at_playhead(
    subs: &mut SubsNamespace,
    editor: &mut Editor,
    media: Media<'_>,
) -> CommandResult {
    let current = Current::syllables(subs)?;
    current.at_playhead(media)?;
    let pts_ms = media.pts_ms.expect("a syllable is under the playhead");
    let line = current.line(subs);
    let (text, boundary) = split_syllable(&line.text, pts_ms - line.start_time_ms)
        .ok_or_else(|| failed("The playhead is on a syllable's edge"))?;
    subs.line_mut(current.index).text = text;
    current.pick(editor, subs, boundary);
    editor.clear_flash();
    Ok(())
}

#[derive(Default)]
struct JoinSyllable;

command!(
    JoinSyllable,
    AsEdit,
    "karaoke_join_syllable",
    "join a karaoke syllable of the current subtitle with the next one: the one \
     after the picked boundary, or the one under the playhead"
);

impl Edit for JoinSyllable {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (subs, editor) = subs_and_editor(cx)?;
        let snapshot = editor.services.media.snapshot();
        join_next(subs, editor, snapshot.view())
    }
}

fn join_next(subs: &mut SubsNamespace, editor: &mut Editor, media: Media<'_>) -> CommandResult {
    let current = Current::syllables(subs)?;
    let index = match selected_boundary(editor, subs) {
        Some(boundary) => boundary + 1,
        None => current.at_playhead(media)?,
    };
    let joined = join_syllable(&current.line(subs).text, index)
        .ok_or_else(|| failed("No karaoke syllable after it to join"))?;
    subs.line_mut(current.index).text = joined;
    editor.clear_flash();
    Ok(())
}

/// `karaoke_play_syllable [N]`: plays syllable N (1 being the first) of
/// the current line, or the one after the picked boundary, or the first.
#[derive(Default)]
struct PlaySyllable;

command!(
    PlaySyllable,
    AsEdit,
    "karaoke_play_syllable",
    "play one karaoke syllable of the current subtitle: the one after the picked \
     boundary, or the first"
);

impl ParseArgs for PlaySyllable {
    type Args<'a> = Option<i64>;

    fn parse(&self, argv: Argv<'_>) -> Result<Option<i64>, ArgError> {
        if let Some(extra) = argv.get(1) {
            return Err(ArgError::Unexpected(extra.to_owned()));
        }
        argv.get(0)
            .map(|word| {
                word.parse()
                    .map_err(|_| ArgError::NotANumber(word.to_owned()))
            })
            .transpose()
    }
}

impl Edit for PlaySyllable {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, number: Option<i64>) -> CommandResult {
        let (subs, editor) = subs_and_editor(cx)?;
        let current = Current::syllables(subs)?;
        let index = match number {
            None => selected_boundary(editor, subs).map_or(0, |boundary| boundary + 1),
            Some(number) => usize::try_from(number)
                .ok()
                .filter(|&number| 1 <= number && number <= current.syllables.len())
                .map(|number| number - 1)
                .ok_or_else(|| failed(format!("No karaoke syllable {number}")))?,
        };
        let syllable = &current.syllables[index];
        let (start_ms, end_ms) = (
            current.start_ms + syllable.start_ms,
            current.start_ms + syllable.end_ms,
        );
        play_range(editor, start_ms, Some(end_ms), None)
    }
}

/// `karaoke_play_boundary`: plays half a second either side of the
/// picked boundary, or the one nearest the playhead.
#[derive(Default)]
struct PlayBoundary;

command!(
    PlayBoundary,
    AsEdit,
    "karaoke_play_boundary",
    "play half a second either side of the picked karaoke boundary, or the one \
     nearest the playhead"
);
no_args!(PlayBoundary);

impl Edit for PlayBoundary {
    fn run(&self, cx: &mut Cx<'_>, _: Option<u32>, (): ()) -> CommandResult {
        let (subs, editor) = subs_and_editor(cx)?;
        let current = Current::boundaries(subs)?;
        let snapshot = editor.services.media.snapshot();
        let boundary = current.picked_or_nearest(editor, subs, snapshot.view())?;
        let boundary_ms = current.boundary_ms(boundary);
        play_range(
            editor,
            (boundary_ms - 500).max(0),
            Some(boundary_ms + 500),
            None,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::cmd::builtin;
    use crate::cmd::testing::texts;
    use crate::document::{Document, Selection};
    use crate::input::dispatch_key;
    use crate::keymap::{BUNDLED_BINDINGS, Keymap, parse_binding_fields};
    use crate::session::Core;

    fn timed(start_time_ms: i64, end_time_ms: i64, text: &str) -> SubtitleLine {
        SubtitleLine {
            start_time_ms,
            end_time_ms,
            ..SubtitleLine::with_text(text)
        }
    }

    /// A core on `lines`, the first current, with every built-in command
    /// and the bundled bindings.
    struct Machine {
        core: Core,
        registry: Registry,
    }

    impl Machine {
        fn new(lines: Vec<SubtitleLine>) -> Self {
            let mut registry = Registry::new();
            builtin::register(&mut registry).unwrap();
            let mut keymap = Keymap::new();
            for line in BUNDLED_BINDINGS.lines() {
                let words: Vec<&str> = line.split_whitespace().collect();
                if let [mode, keys, rest @ ..] = words.as_slice()
                    && !mode.starts_with('#')
                    && let Ok(binding) = parse_binding_fields(&registry, mode, keys, rest)
                {
                    keymap.add(binding);
                }
            }
            let mut document = Document::new();
            document.subs = SubsNamespace::new(lines);
            let mut core = Core::default();
            core.editor.keymap = Arc::new(keymap);
            core.open(document);
            Self { core, registry }
        }

        fn song() -> Self {
            Self::new(vec![
                timed(10000, 10750, SONG),
                timed(12000, 13000, "plain"),
            ])
        }

        /// Types `keys`, one token per space-separated word.
        fn press(&mut self, keys: &str) {
            for key in keys.split(' ') {
                let result = dispatch_key(&mut self.core, &self.registry, key);
                if let Err(error) = result {
                    self.core.editor.flash(error.to_string());
                }
            }
        }

        fn ex(&mut self, line: &str) {
            crate::cmd::testing::ex(&mut self.core, &self.registry, line);
        }

        fn parts(&mut self) -> (&mut SubsNamespace, &mut Editor) {
            let open = self.core.documents.active_mut().unwrap();
            (&mut open.document.subs, &mut self.core.editor)
        }

        fn subs(&self) -> &SubsNamespace {
            &self.core.documents.active().unwrap().document.subs
        }

        fn text(&self, index: usize) -> &str {
            &self.subs().line(index).text
        }

        fn times(&self) -> Vec<(i64, i64)> {
            self.subs()
                .iter()
                .map(|line| (line.start_time_ms, line.end_time_ms))
                .collect()
        }

        fn picked(&self) -> Option<usize> {
            selected_boundary(&self.core.editor, self.subs())
        }

        fn flash(&self) -> Option<&str> {
            self.core.editor.flash.as_deref()
        }

        fn select(&mut self, anchor: usize, active: usize) {
            self.parts().0.selection = Some(Selection::range(anchor, active));
        }
    }

    // --- splitting and merging ---

    #[test]
    fn split_karaoke_splits_on_k_tags() {
        let mut m = Machine::new(vec![timed(0, 1000, r"{\k30}Hel{\k20}lo{\k50}!")]);
        m.ex("sub_split_karaoke");
        assert_eq!(texts(&m.core), ["Hel", "lo", "!"]);
        assert_eq!(m.times(), [(0, 300), (300, 500), (500, 1000)]);
    }

    #[test]
    fn split_karaoke_keeps_other_tags_and_clamps_to_the_end() {
        let mut m = Machine::new(vec![timed(0, 1000, r"{\k30\b1}Hel{\k20}lo")]);
        m.ex("sub_split_karaoke");
        assert_eq!(texts(&m.core), [r"{\b1}Hel", "lo"]);

        let mut m = Machine::new(vec![timed(0, 100, r"{\k30}Hel{\k20}lo{\k50}!")]);
        m.ex("sub_split_karaoke");
        assert_eq!(m.times().last(), Some(&(100, 100)));
    }

    #[test]
    fn split_karaoke_keeps_the_note_on_the_first_syllable_only() {
        let mut line = timed(0, 1000, r"{\k30}Hel{\k20}lo");
        line.note = "translator note".to_owned();
        let mut m = Machine::new(vec![line]);
        m.ex("sub_split_karaoke");
        let notes: Vec<&str> = m.subs().iter().map(|line| line.note.as_str()).collect();
        assert_eq!(notes, ["translator note", ""]);
        // the pieces are new lines
        assert_ne!(m.subs().line(0).id, m.subs().line(1).id);
    }

    #[test]
    fn split_karaoke_only_touches_lines_with_k_tags() {
        let mut m = Machine::new(vec![
            timed(0, 1000, r"{\k50}Hi{\k50}!"),
            timed(1000, 2000, "plain line"),
            timed(2000, 3000, r"{\k50}Yo{\k50}!"),
        ]);
        m.select(0, 2);
        m.ex("sub_split_karaoke");
        assert_eq!(texts(&m.core), ["Hi", "!", "plain line", "Yo", "!"]);
        assert_eq!(m.subs().selection, None);
        assert_eq!(m.subs().current_sub(), Some(0));
        m.ex("undo");
        assert_eq!(m.subs().count(), 3);
    }

    #[test]
    fn split_karaoke_says_when_there_are_no_k_tags() {
        let mut m = Machine::new(vec![timed(0, 1000, "line")]);
        m.ex("sub_split_karaoke");
        assert_eq!(m.flash(), Some("No karaoke tags to split"));
    }

    #[test]
    fn merge_karaoke_adds_k_tags_between_lines() {
        let mut first = timed(0, 300, "Hel");
        first.note = "a".to_owned();
        let mut second = timed(300, 500, "lo");
        second.note = "b".to_owned();
        let mut m = Machine::new(vec![first, second, timed(500, 1000, "!")]);
        m.select(0, 2);
        m.ex("sub_merge_karaoke");
        assert_eq!(texts(&m.core), [r"{\k30}Hel{\k20}lo{\k50}!"]);
        assert_eq!(m.times(), [(0, 1000)]);
        assert_eq!(m.subs().line(0).note, "ab");
    }

    #[test]
    fn merge_karaoke_needs_two_selected_lines() {
        let mut m = Machine::new(vec![timed(0, 300, "a"), timed(300, 500, "b")]);
        m.ex("sub_merge_karaoke");
        assert_eq!(m.flash(), Some("No visual selection"));
        m.select(1, 1);
        m.ex("sub_merge_karaoke");
        assert_eq!(m.flash(), Some("Only 1 row selected, nothing to merge"));
        assert_eq!(m.subs().count(), 2);
    }

    // --- syllable boundaries in timing mode: the s<key> grammar ---

    const SONG: &str = r"{\k20}ど{\b1\k15}こ{\kf18}か{\K22}ら";

    /// Frames every 40 ms.
    fn frames() -> Vec<i64> {
        (0..20_000).step_by(40).collect()
    }

    fn at(pts_ms: i64, frame_times: &[i64]) -> Media<'_> {
        Media {
            pts_ms: Some(pts_ms),
            frame_times,
        }
    }

    #[test]
    fn sl_and_sh_pick_boundaries() {
        let mut m = Machine::song();
        m.press("T s l");
        assert_eq!(m.picked(), Some(0));
        m.press("2 s l");
        assert_eq!(m.picked(), Some(2));
        m.press("s l"); // no further: stays on the last
        assert_eq!(m.picked(), Some(2));
        m.press("s h");
        assert_eq!(m.picked(), Some(1));
        assert_eq!(m.text(0), SONG);
    }

    #[test]
    fn sh_with_nothing_picked_picks_the_last() {
        let mut m = Machine::song();
        m.press("T s h");
        assert_eq!(m.picked(), Some(2));
    }

    #[test]
    fn the_pick_belongs_to_its_line() {
        let mut m = Machine::song();
        m.press("T s l");
        m.parts().0.set_current(Some(1));
        assert_eq!(m.picked(), None);
        m.parts().0.set_current(Some(0));
        assert_eq!(m.picked(), Some(0));
    }

    #[test]
    fn nudging_the_picked_boundary() {
        let cases = [
            ("s L", r"{\k21}ど{\b1\k14}こ{\kf18}か{\K22}ら"),
            ("s H", r"{\k19}ど{\b1\k16}こ{\kf18}か{\K22}ら"),
            ("3 s L", r"{\k23}ど{\b1\k12}こ{\kf18}か{\K22}ら"),
            // no video: a frame is a centisecond
            ("s f", r"{\k21}ど{\b1\k14}こ{\kf18}か{\K22}ら"),
            ("s ,", r"{\k19}ど{\b1\k16}こ{\kf18}か{\K22}ら"),
        ];
        for (keys, expected) in cases {
            let mut m = Machine::song();
            m.press("T s l");
            m.press(keys);
            assert_eq!(m.text(0), expected, "{keys}");
        }
    }

    #[test]
    fn nudging_by_frames() {
        // a frame on from 10200 is 10240
        let frames = frames();
        let cases = [
            (1, r"{\k24}ど{\b1\k11}こ{\kf18}か{\K22}ら"),
            (-1, r"{\k16}ど{\b1\k19}こ{\kf18}か{\K22}ら"),
        ];
        for (delta, expected) in cases {
            let mut m = Machine::song();
            m.press("T s l");
            let (subs, editor) = m.parts();
            shift_boundary(subs, editor, delta, Unit::Frames, at(0, &frames)).unwrap();
            assert_eq!(m.text(0), expected, "{delta}");
        }
    }

    #[test]
    fn a_nudge_is_one_undo_step() {
        let mut m = Machine::song();
        m.press("T s l s L s L");
        assert!(m.text(0).starts_with(r"{\k22}"));
        m.press("u");
        assert!(m.text(0).starts_with(r"{\k21}"));
        m.press("u");
        assert_eq!(m.text(0), SONG);
    }

    #[test]
    fn set_boundary_moves_the_picked_boundary_to_the_playhead() {
        let mut m = Machine::song();
        m.press("T s l s l");
        let (subs, editor) = m.parts();
        set_boundary(subs, editor, &SetBoundaryArgs::default(), at(10400, &[])).unwrap();
        assert_eq!(m.text(0), r"{\k20}ど{\b1\k20}こ{\kf13}か{\K22}ら");
    }

    #[test]
    fn playing_a_syllable_needs_one_and_a_video() {
        let mut m = Machine::song();
        m.ex("karaoke_play_syllable 5");
        assert_eq!(m.flash(), Some("No karaoke syllable 5"));
        m.ex("karaoke_play_syllable 2");
        assert_eq!(m.flash(), Some("No active video"));
    }

    #[test]
    fn set_boundary_takes_a_boundary_and_pts() {
        let mut m = Machine::song();
        m.press("T");
        m.ex("karaoke_set_boundary --boundary 3 --pts 10700");
        assert_eq!(m.text(0), r"{\k20}ど{\b1\k15}こ{\kf35}か{\K5}ら");
        assert_eq!(m.picked(), Some(2));
        m.ex("karaoke_set_boundary --boundary=4 --pts 10700");
        assert_eq!(m.flash(), Some("No karaoke boundary 4"));
    }

    #[test]
    fn nudging_with_nothing_picked_takes_the_nearest_boundary() {
        // boundaries at 10200, 10350 and 10530
        let cases = [
            (9000, 0, r"{\k21}ど{\b1\k14}こ{\kf18}か{\K22}ら"),
            (10300, 1, r"{\k20}ど{\b1\k16}こ{\kf17}か{\K22}ら"),
            (10600, 2, r"{\k20}ど{\b1\k15}こ{\kf19}か{\K21}ら"),
        ];
        for (pts_ms, boundary, expected) in cases {
            let mut m = Machine::song();
            let (subs, editor) = m.parts();
            shift_boundary(subs, editor, 10, Unit::Ms, at(pts_ms, &[])).unwrap();
            assert_eq!(m.text(0), expected, "{pts_ms}");
            assert_eq!(m.picked(), Some(boundary), "{pts_ms}");
        }
    }

    #[test]
    fn the_nearest_boundary_stays_picked() {
        let mut m = Machine::song();
        let (subs, editor) = m.parts();
        shift_boundary(subs, editor, 10, Unit::Ms, at(10300, &[])).unwrap();
        // nearer boundary 0 now
        shift_boundary(subs, editor, 10, Unit::Ms, at(10000, &[])).unwrap();
        assert_eq!(m.text(0), r"{\k20}ど{\b1\k17}こ{\kf16}か{\K22}ら");
        assert_eq!(m.picked(), Some(1));
    }

    #[test]
    fn a_pick_on_another_line_gives_way_to_the_nearest() {
        let mut m = Machine::song();
        m.parts().0.push(timed(10000, 10750, SONG));
        m.press("T s l"); // boundary 0 of line 0
        let (subs, editor) = m.parts();
        subs.set_current(Some(2));
        set_boundary(subs, editor, &SetBoundaryArgs::default(), at(10600, &[])).unwrap();
        assert_eq!(m.picked(), Some(2));
    }

    #[test]
    fn set_boundary_with_nothing_picked_moves_the_nearest_boundary() {
        let mut m = Machine::song();
        let (subs, editor) = m.parts();
        set_boundary(subs, editor, &SetBoundaryArgs::default(), at(10400, &[])).unwrap();
        assert_eq!(m.text(0), r"{\k20}ど{\b1\k20}こ{\kf13}か{\K22}ら");
        assert_eq!(m.picked(), Some(1));
    }

    #[test]
    fn what_the_boundary_keys_say_when_they_cannot_work() {
        // (line made current, its text, keys, message)
        let cases = [
            (0, SONG, "s L", "No karaoke boundary picked"),
            (1, "plain", "s L", "No karaoke tags on this line"),
            (1, r"{\k100}ら", "s s", "No karaoke boundary on this line"),
            (0, SONG, "s x", "No karaoke syllable at the playhead"),
        ];
        for (index, text, keys, message) in cases {
            let mut m = Machine::song();
            let subs = m.parts().0;
            subs.line_mut(index).text = text.to_owned();
            subs.set_current(Some(index));
            m.press("T");
            m.press(keys);
            assert_eq!(m.text(index), text, "{keys}");
            assert_eq!(m.flash(), Some(message), "{keys}");
        }
    }

    #[test]
    fn sx_splits_the_syllable_at_the_playhead() {
        let mut m = Machine::song();
        let (subs, editor) = m.parts();
        split_at_playhead(subs, editor, at(10400, &[])).unwrap();
        assert_eq!(m.text(0), r"{\k20}ど{\b1\k15}こ{\kf5}か{\kf13}{\K22}ら");
        assert_eq!(m.picked(), Some(2));
    }

    #[test]
    fn sx_off_a_syllable_changes_nothing() {
        for pts_ms in [9000, 10200, 10800] {
            let mut m = Machine::song();
            let (subs, editor) = m.parts();
            assert!(split_at_playhead(subs, editor, at(pts_ms, &[])).is_err());
            assert_eq!(m.text(0), SONG, "{pts_ms}");
        }
    }

    #[test]
    fn sj_joins_the_syllable_after_the_picked_boundary() {
        let mut m = Machine::song();
        m.press("T s l s j");
        assert_eq!(m.text(0), r"{\k20}ど{\b1\k33}こか{\K22}ら");
        assert_eq!(m.picked(), Some(0));
        m.press("u");
        assert_eq!(m.text(0), SONG);
    }

    #[test]
    fn sj_without_a_pick_joins_the_syllable_at_the_playhead() {
        let mut m = Machine::song();
        let (subs, editor) = m.parts();
        join_next(subs, editor, at(10100, &[])).unwrap();
        assert_eq!(m.text(0), r"{\k35}ど{\b1}こ{\kf18}か{\K22}ら");

        let mut m = Machine::song();
        let (subs, editor) = m.parts();
        let result = join_next(subs, editor, at(10600, &[]));
        assert_eq!(result, Err(failed("No karaoke syllable after it to join")));
        assert_eq!(m.text(0), SONG);
    }

    #[test]
    fn a_neutral_line_is_timed_in_its_neutral_text() {
        let document = crate::bsub_format::parse_bsub(NEUTRAL_BSUB, None).unwrap();
        let mut m = Machine::song();
        m.core.documents.close(0).unwrap();
        m.core.open(document);
        let (subs, editor) = m.parts();
        shift_boundary(subs, editor, 10, Unit::Ms, at(10300, &[])).unwrap();
        let romaji = m.subs().line(0);
        assert_eq!(
            crate::document::languages::text_of(romaji, crate::document::languages::NEUTRAL),
            r"{\k20}ど{\b1\k16}こ{\kf17}か{\K22}ら"
        );
        assert_eq!(
            crate::document::languages::text_of(romaji, "en"),
            "Where from"
        );
    }

    const NEUTRAL_BSUB: &str = "[Script Info]
Languages: ja, en
Editing: ja

[Events]

0:00:10.000 0:00:10.750 Karaoke | [karaoke]
  all: {\\k20}ど{\\b1\\k15}こ{\\kf18}か{\\K22}ら
  en: Where from
";

    #[test]
    fn shift_boundary_needs_one_unit() {
        let parse = |words: &[&str]| ShiftBoundary.parse(Argv::Strs(words));
        assert_eq!(parse(&["-1", "--frames"]), Ok((-1, Unit::Frames)));
        assert_eq!(parse(&["--ms", "10"]), Ok((10, Unit::Ms)));
        assert!(parse(&["10"]).is_err());
        assert!(parse(&["10", "--ms", "--frames"]).is_err());
        assert!(parse(&["x", "--ms"]).is_err());
    }

    /// The fake backend's video, with the song on line 0, paused at `pts`.
    mod playback {
        use super::SONG;
        use crate::cmd::media::fixture::Machine;
        use crate::document::SubtitleLine;

        fn song(pts: i64) -> Machine {
            let mut m = Machine::new(0);
            let subs = &mut m.core.documents.active_mut().unwrap().document.subs;
            subs.set_lines([SubtitleLine {
                start_time_ms: 10000,
                end_time_ms: 10750,
                text: SONG.to_owned(),
                ..SubtitleLine::default()
            }]);
            subs.set_current(Some(0));
            assert!(m.core.editor.services.media.seek(pts, true));
            m
        }

        fn picked(m: &Machine) -> Option<usize> {
            m.core.editor.karaoke_boundary.map(|(_, boundary)| boundary)
        }

        #[test]
        fn picking_a_boundary_seeks_to_it_paused() {
            let mut m = song(0);
            m.ex("karaoke_next_boundary");
            m.ex("karaoke_next_boundary");
            let media = &m.core.editor.services.media;
            assert_eq!(media.position_ms(), Some(10350));
            assert!(media.playback.paused());
        }

        #[test]
        fn play_boundary_plays_around_the_nearest_boundary() {
            let mut m = song(10500);
            m.ex("karaoke_play_boundary");
            assert_eq!(picked(&m), Some(2));
            let playback = &m.core.editor.services.media.playback;
            assert_eq!(playback.active_range_end_ms(), Some(11030));
            assert!(!playback.paused());
        }

        #[test]
        fn a_nudge_previews_the_moved_boundary() {
            let mut m = song(0);
            m.ex("karaoke_next_boundary");
            m.ex("karaoke_shift_boundary 30 --ms");
            let playback = &m.core.editor.services.media.playback;
            assert_eq!(playback.active_range_end_ms(), Some(10730));
            assert_eq!(playback.restore_ms(), Some(10200));
        }
    }
}
