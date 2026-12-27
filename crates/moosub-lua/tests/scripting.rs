//! Port of `tests/bubblesub2/test_scripting.py` (the engine's part) and of
//! the `lint` hook in `test_problems.py`, with the scripts in Lua.

use std::time::{Duration, Instant};

use moosub_core::ass::{DumpOptions, dump_ass};
use moosub_core::bsub_format::{export_ass, parse_bsub};
use moosub_core::document::Document;
use moosub_core::document::subtitle::LineKind;
use moosub_core::includes::IncludeCache;
use moosub_core::jobs::run_posted_within;
use moosub_core::script_cache::{DIR, ScriptCache};
use moosub_core::scripting::{
    TrustStore, runnable_source, scripts_source, set_scripts_source, source_digest,
};
use moosub_core::session::Core;
use moosub_lua::{Background, LintInput, LintProblem, ScriptEvent, ScriptRunner};

const SCRIPTS: &str = r#"-- two copies, one lower
function twice(line, args)
  local dy = args.dy or 10
  return {
    {text = line.text},
    {text = line.language .. ":" .. line.text, layer = line.layer + 1, margin_v = dy},
  }
end

function boom(line)
  error("kaboom")
end

function garbage(line)
  return 42
end"#;

fn bsub() -> String {
    format!(
        "[Script Info]
PlayResX: 640
PlayResY: 480
Languages: ja, pl, en
Editing: pl
Side Column: ja

[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, \
OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, \
ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, \
MarginR, MarginV, Encoding
Style: Sign,Arial,40.0,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,\
100.0,100.0,0.0,0.0,1,2.0,0.0,2,20,20,20,1

[scripts]
{SCRIPTS}

[Events]

0:00:01.000 0:00:02.000 Sign | [title]
  ja: 第一話
  pl: Odcinek 1
  en: Episode 1
  postprocess: twice(dy=7)

0:00:03.000 0:00:04.000 Sign
  all: Mako
  postprocess: twice

0:00:05.000 0:00:06.000 Sign
  pl: Zwykła linia
"
    )
}

fn document() -> Document {
    parse_bsub(&bsub(), None).unwrap()
}

fn trusted(document: &Document) -> TrustStore {
    let mut trust = TrustStore::in_memory();
    let source = runnable_source(document, &mut IncludeCache::new());
    trust.trust(&source_digest(&source)).unwrap();
    trust
}

fn export(
    document: &Document,
    language: &str,
    runner: &mut ScriptRunner,
    trust: &TrustStore,
) -> Vec<String> {
    let mut host = runner.host(trust, false);
    let options = DumpOptions {
        scripts: Some(&mut host),
        ..DumpOptions::default()
    };
    events(&export_ass(document, language, &mut IncludeCache::new(), options).unwrap())
}

fn events(ass: &str) -> Vec<String> {
    ass.lines()
        .filter(|row| row.starts_with("Dialogue:"))
        .map(str::to_owned)
        .collect()
}

fn failures(runner: &mut ScriptRunner) -> Vec<String> {
    runner
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            ScriptEvent::Failed(message) => Some(message),
            ScriptEvent::Untrusted => None,
        })
        .collect()
}

#[test]
fn the_scripts_are_kept_as_written() {
    assert_eq!(scripts_source(&document()), SCRIPTS);
}

#[test]
fn export_emits_each_language_its_own_text() {
    let document = document();
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    for (language, text) in [("pl", "Odcinek 1"), ("en", "Episode 1"), ("ja", "第一話")] {
        let plain = if language == "pl" {
            "Zwykła linia"
        } else {
            ""
        };
        assert_eq!(
            export(&document, language, &mut runner, &trust),
            [
                format!("Dialogue: 0,0:00:01.00,0:00:02.00,Sign,[title],0,0,0,,{text}"),
                format!("Dialogue: 1,0:00:01.00,0:00:02.00,Sign,[title],0,0,7,,{language}:{text}"),
                "Dialogue: 0,0:00:03.00,0:00:04.00,Sign,,0,0,0,,Mako".to_owned(),
                format!("Dialogue: 1,0:00:03.00,0:00:04.00,Sign,,0,0,10,,{language}:Mako"),
                format!("Dialogue: 0,0:00:05.00,0:00:06.00,Sign,,0,0,0,,{plain}"),
            ],
            "{language}"
        );
    }
    assert!(failures(&mut runner).is_empty());
}

#[test]
fn preview_emits_the_language_edited() {
    let document = document();
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    let mut host = runner.host(&trust, false);
    let options = DumpOptions {
        scripts: Some(&mut host),
        ..DumpOptions::default()
    };
    let shown = events(&dump_ass(&document, &mut IncludeCache::new(), options).unwrap());
    // the side column's text rides along as a note
    assert!(shown[1].contains(",pl:Odcinek 1"), "{shown:?}");
    assert!(shown[3].ends_with(",pl:Mako"), "{shown:?}");
}

#[test]
fn export_without_scripts_writes_the_source_lines() {
    let options = DumpOptions::default();
    let ass = export_ass(&document(), "en", &mut IncludeCache::new(), options).unwrap();
    assert_eq!(events(&ass).len(), 3);
}

#[test]
fn script_sees_the_line_style_and_script_info() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        r#"function twice(line, args)
  local text = string.format("(%d, %d) %.1f %s %d-%d", line.play_res.x, line.play_res.y,
    line.style_info.font_size, line.info.PlayResX, line.start_time, line.end_time)
  return {{text = text, end_time = line.end_time + 5}}
end"#,
    );
    let trust = trusted(&document);
    let shown = export(&document, "en", &mut ScriptRunner::default(), &trust);
    assert_eq!(
        shown[0],
        "Dialogue: 0,0:00:01.00,0:00:02.00,Sign,[title],0,0,0,,(640, 480) 40.0 640 1000-2000"
    );
}

#[test]
fn script_sees_the_video_and_its_crop() {
    const SHOW_VIDEO: &str = r#"function twice(line)
  local crop = line.video_crop
  local text = tostring(line.video)
  if crop then
    text = text .. string.format(" %d,%d %dx%d", crop.x, crop.y, crop.width, crop.height)
  end
  return {{text = text}}
end"#;
    let mut document = document();
    set_scripts_source(&mut document, SHOW_VIDEO);
    let shown = |document: &Document| {
        let trust = trusted(document);
        export(document, "en", &mut ScriptRunner::default(), &trust)[0].clone()
    };
    assert!(shown(&document).ends_with(",nil"));
    document
        .script_info
        .insert("Video File", "ep.mkv".to_owned());
    document
        .script_info
        .insert("Video Crop", "640:360:0:60".to_owned());
    document.refresh_video_entries();
    let seen = shown(&document);
    assert!(seen.ends_with(",ep.mkv 0,60 640x360"), "{seen}");
    document.script_info.insert("Video Crop", "wide".to_owned());
    assert!(shown(&document).ends_with(",ep.mkv"));
}

#[test]
fn with_copies_the_line_with_fields_replaced() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        r#"function twice(line)
  local copy = line:with{text = "copy", layer = 3}
  local again = copy:with{actor = "Mako"}
  return {
    {text = string.format("%s %d %s %s", copy.text, copy.layer, copy.language, line.text)},
    {text = string.format("%s %d [%s] %s", again.text, again.layer, again.actor, again.style_info.name)},
  }
end

function boom(line)
  local ok = pcall(line.with, line, {note = "x"})
  local _, err = pcall(line.with, line, {layer = 1.5})
  local said = tostring(err):match("with: layer wants an integer") or tostring(err)
  return {{text = tostring(ok) .. " " .. said}}
end"#,
    );
    let trust = trusted(&document);
    let shown = export(&document, "en", &mut ScriptRunner::default(), &trust);
    assert!(shown[0].ends_with(",copy 3 en Episode 1"), "{}", shown[0]);
    assert!(shown[1].ends_with(",copy 3 [Mako] Sign"), "{}", shown[1]);
    document.subs.line_mut(0).extras_mut().postprocess = "boom".to_owned();
    let shown = export(
        &document,
        "en",
        &mut ScriptRunner::default(),
        &trusted(&document),
    );
    assert!(
        shown[0].ends_with(",false with: layer wants an integer"),
        "{}",
        shown[0]
    );
}

#[test]
fn failing_script_leaves_the_line_and_says_so_once() {
    for (call, message) in [
        ("boom()", "Script boom failed: scripts:11: kaboom"),
        ("garbage()", "Script garbage: returned integer, not events"),
        (
            "missing()",
            "Script missing: no function missing in the scripts",
        ),
        (
            "twice(1 + 1)",
            "Script twice failed: only literal arguments",
        ),
    ] {
        let mut document = document();
        document.subs.line_mut(0).extras_mut().postprocess = call.to_owned();
        let trust = trusted(&document);
        let mut runner = ScriptRunner::default();
        for _ in 0..2 {
            let shown = export(&document, "en", &mut runner, &trust);
            assert!(shown[0].ends_with(",Episode 1"), "{call}: {shown:?}");
            assert_eq!(shown.len(), 4, "{call}");
        }
        let failed = failures(&mut runner);
        assert_eq!(failed.len(), 1, "{call}: {failed:?}");
        assert!(failed[0].starts_with(message), "{call}: {failed:?}");
    }
}

#[test]
fn scripts_that_dont_load_leave_every_line() {
    let mut document = document();
    set_scripts_source(&mut document, "function twice(\n");
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    assert_eq!(export(&document, "en", &mut runner, &trust).len(), 3);
    let failed = failures(&mut runner);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].contains("don't load"), "{failed:?}");
}

#[test]
fn comment_lines_are_not_postprocessed() {
    let mut document = document();
    document.subs.line_mut(0).kind = LineKind::Comment;
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    let mut host = runner.host(&trust, false);
    let options = DumpOptions {
        scripts: Some(&mut host),
        ..DumpOptions::default()
    };
    let ass = export_ass(&document, "en", &mut IncludeCache::new(), options).unwrap();
    assert_eq!(
        ass.lines()
            .filter(|row| row.starts_with("Comment:"))
            .count(),
        1
    );
    assert_eq!(events(&ass).len(), 3);
}

#[test]
fn untrusted_scripts_dont_run_and_say_so_once() {
    let document = document();
    let trust = TrustStore::in_memory();
    let mut runner = ScriptRunner::default();
    for _ in 0..2 {
        assert_eq!(export(&document, "en", &mut runner, &trust).len(), 3);
    }
    assert_eq!(runner.take_events(), [ScriptEvent::Untrusted]);
    assert_eq!(runner.engine().loads(), 0);
}

#[test]
fn trust_all_runs_them_without_asking() {
    let document = document();
    let trust = TrustStore::in_memory();
    let mut runner = ScriptRunner::default();
    let mut host = runner.host(&trust, true);
    let options = DumpOptions {
        scripts: Some(&mut host),
        ..DumpOptions::default()
    };
    let ass = export_ass(&document, "en", &mut IncludeCache::new(), options).unwrap();
    drop(host);
    assert_eq!(events(&ass).len(), 5);
    assert!(runner.take_events().is_empty());
}

#[test]
fn a_cached_script_is_neither_run_nor_loaded_again() {
    let dir = tempfile::tempdir().unwrap();
    let document = document();
    let trust = trusted(&document);
    let mut first = ScriptRunner::new(Some(ScriptCache::new(dir.path().join(DIR))));
    let made = export(&document, "en", &mut first, &trust);
    export(&document, "en", &mut first, &trust);
    assert_eq!(first.engine().loads(), 1);
    let mut second = ScriptRunner::new(Some(ScriptCache::new(dir.path().join(DIR))));
    assert_eq!(export(&document, "en", &mut second, &trust), made);
    assert_eq!(second.engine().loads(), 0);
}

#[test]
fn scripts_have_no_io_and_no_os_execute() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        "function twice(line, args)\n  return {{text = tostring(io) .. tostring(os.execute) .. tostring(load)}}\nend",
    );
    let trust = trusted(&document);
    let shown = export(&document, "en", &mut ScriptRunner::default(), &trust);
    assert!(shown[0].ends_with(",nilnilnil"), "{shown:?}");
}

#[test]
fn a_script_that_runs_too_long_is_stopped() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        "function twice(line, args)\n  while true do end\nend",
    );
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    runner.set_time_limit(Duration::from_millis(20));
    let shown = export(&document, "en", &mut runner, &trust);
    assert_eq!(shown.len(), 3);
    assert_eq!(
        failures(&mut runner),
        ["Script twice failed: still running after 0.02 s"]
    );
}

// test_problems.py: a document's own checker

const LINT: &str = r#"function lint(context)
  local first, last = context.line.text:find("Mako")
  if not first then return {} end
  return {{first = first, last = last, message = "say Makoto", fix = "Makoto"}}
end"#;

fn input(index: usize) -> LintInput<'static> {
    LintInput {
        index,
        language: "en",
        scene_changes_ms: &[],
        frame_times_ms: &[],
    }
}

fn lint(document: &Document, index: usize, trust: &TrustStore) -> Vec<LintProblem> {
    ScriptRunner::default().lint(document, input(index), trust, false)
}

#[test]
fn a_documents_lint_checks_its_lines_when_trusted() {
    let mut document = document();
    set_scripts_source(&mut document, LINT);
    let trust = trusted(&document);
    assert_eq!(
        lint(&document, 1, &trust),
        [LintProblem {
            start: 0,
            end: 4,
            message: "say Makoto".to_owned(),
            fix: Some("Makoto".to_owned()),
        }]
    );
    assert!(lint(&document, 0, &trust).is_empty());
    assert!(lint(&document, 1, &TrustStore::in_memory()).is_empty());
    let mut runner = ScriptRunner::default();
    let found = runner.lint_lines(&document, (0..3).map(input), &trust, false);
    assert_eq!(found.iter().map(Vec::len).collect::<Vec<_>>(), [0, 1, 0]);
    assert_eq!(found[1], lint(&document, 1, &trust));
    assert_eq!(runner.engine().loads(), 1);
}

#[test]
fn a_lint_sees_each_line_s_kind() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        r"function lint(context)
  return {{first = 1, last = 0, message = context.line.kind}}
end",
    );
    document.subs.line_mut(1).kind = LineKind::Comment;
    let trust = trusted(&document);
    let found = ScriptRunner::default().lint_lines(&document, (0..2).map(input), &trust, false);
    let kinds: Vec<&str> = found.iter().map(|p| p[0].message.as_str()).collect();
    assert_eq!(kinds, ["Dialogue", "Comment"]);
}

#[test]
fn a_lint_sees_the_other_lines_and_one_that_fails_finds_nothing() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        r"function lint(context)
  local before = context.lines[context.index - 1]
  if before and #context.lines == 3 and context.styles.Sign.font_size == 40 then
    return {{first = 1, last = 1, message = before.text}}
  end
  return {}
end",
    );
    let trust = trusted(&document);
    let found = lint(&document, 1, &trust);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].message, document.subs.line(0).text);
    set_scripts_source(&mut document, "function lint(context) error('no') end");
    assert!(lint(&document, 1, &trusted(&document)).is_empty());
}

#[test]
fn a_result_read_back_from_disk_is_the_one_made() {
    let dir = tempfile::tempdir().unwrap();
    let mut document = document();
    set_scripts_source(
        &mut document,
        r"function twice(line, args)
  return {{text = tostring(line.note) .. tostring(line.comment)}}
end

function hide(line, args)
  return {{text = line.text, comment = true}}
end",
    );
    document.subs.line_mut(1).extras_mut().postprocess = "hide".to_owned();
    let trust = trusted(&document);
    let runner = || ScriptRunner::new(Some(ScriptCache::new(dir.path().join(DIR))));
    let mut first = runner();
    let made = export(&document, "en", &mut first, &trust);
    assert!(made[0].ends_with(",nilnil"), "{made:?}");
    assert!(made[1].ends_with(",Mako"), "{made:?}");
    assert_eq!(
        failures(&mut first),
        ["Script hide: event 1: events have no field comment"]
    );
    let mut second = runner();
    assert_eq!(export(&document, "en", &mut second, &trust), made);
}

const CATCHERS: &str = r"function twice(line, args)
  while true do
    pcall(function() while true do end end)
    coroutine.resume(coroutine.create(function() while true do end end))
  end
end";

/// `coroutine.close` catches what a `__close` raises.
const CLOSER: &str = r"function twice(line, args)
  while true do
    local thread
    local step = coroutine.wrap(function()
      thread = coroutine.running()
      local stuck <close> = setmetatable({}, {__close = function() while true do end end})
      coroutine.yield()
    end)
    step()
    coroutine.close(thread)
  end
end";

#[test]
fn the_time_limit_cant_be_caught() {
    for scripts in [CATCHERS, CLOSER] {
        let mut document = document();
        set_scripts_source(&mut document, scripts);
        let trust = trusted(&document);
        let mut runner = ScriptRunner::default();
        runner.set_time_limit(Duration::from_millis(20));
        assert_eq!(export(&document, "en", &mut runner, &trust).len(), 3);
        assert_eq!(
            failures(&mut runner),
            ["Script twice failed: still running after 0.02 s"],
            "{scripts}"
        );
    }
}

#[test]
fn a_script_cant_have_finalizers() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        "function twice(line, args)\n  setmetatable({}, {__gc = function() while true do end end})\n  return {{text = line.text}}\nend",
    );
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    assert_eq!(export(&document, "en", &mut runner, &trust).len(), 3);
    let failed = failures(&mut runner);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0].ends_with("setmetatable: scripts can't have finalizers (__gc)"),
        "{failed:?}"
    );
}

/// An `__index` that loops, read after the time limit is off.
const STUCK: &str = "setmetatable({}, {__index = function() while true do end end})";

#[test]
fn what_a_script_returns_is_read_without_its_metamethods() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        &format!(
            "function twice(line, args)\n  return {STUCK}\nend\nfunction one(line, args)\n  return {{{STUCK}}}\nend\nfunction lint(context)\n  return {{{STUCK}}}\nend"
        ),
    );
    document.subs.line_mut(1).extras_mut().postprocess = "one".to_owned();
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    // the first line has no events, the second fails, the third is plain
    assert_eq!(export(&document, "en", &mut runner, &trust).len(), 2);
    assert_eq!(failures(&mut runner), ["Script one: event 1 has no text"]);
    assert!(lint(&document, 1, &trust).is_empty());
}

#[test]
fn a_script_cant_take_all_memory_or_reach_shared_metatables() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        "function twice(line, args)\n  local ok = pcall(string.rep, 'x', 2^34)\n  return {{text = tostring(ok) .. tostring(getmetatable('')) .. tostring(getmetatable(line))}}\nend",
    );
    let trust = trusted(&document);
    let mut runner = ScriptRunner::default();
    let shown = export(&document, "en", &mut runner, &trust);
    assert!(
        shown[0].ends_with(",falsenilnil"),
        "{shown:?} {:?}",
        runner.take_events()
    );
}

/// One pass of the video's preview over `document`: its events.
fn preview_pass(
    document: &Document,
    runner: &mut ScriptRunner,
    background: &mut Background,
    core: &Core,
    trust: &TrustStore,
) -> Vec<String> {
    let mut host = runner.previewing(trust, false, background, &core.editor.services.jobs);
    let options = DumpOptions {
        scripts: Some(&mut host),
        ..DumpOptions::default()
    };
    events(&dump_ass(document, &mut IncludeCache::new(), options).unwrap())
}

/// Runs what the worker posts until a preview pass's events are as
/// `done` wants; that pass's events.
fn preview_settled(
    document: &Document,
    runner: &mut ScriptRunner,
    background: &mut Background,
    core: &mut Core,
    trust: &TrustStore,
    done: impl Fn(&[String]) -> bool,
) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        run_posted_within(core, Duration::from_millis(50));
        let shown = preview_pass(document, runner, background, core, trust);
        if done(&shown) || Instant::now() > deadline {
            return shown;
        }
    }
}

#[test]
fn a_preview_pass_shows_the_lines_while_their_scripts_run_elsewhere() {
    let document = document();
    let trust = trusted(&document);
    let mut core = Core::default();
    let mut runner = ScriptRunner::default();
    let mut background = Background::new(None);
    let first = preview_pass(&document, &mut runner, &mut background, &core, &trust);
    // nothing worked out yet: the lines as written
    assert_eq!(first.len(), 3, "{first:?}");
    assert!(first[0].contains(",Odcinek 1{NOTE"), "{first:?}");
    let settled = preview_settled(
        &document,
        &mut runner,
        &mut background,
        &mut core,
        &trust,
        |shown| shown.len() == 5,
    );
    assert_eq!(settled.len(), 5, "{settled:?}");
    assert!(settled[1].contains(",pl:Odcinek 1"), "{settled:?}");
    // nothing failed
    assert_eq!(core.editor.flash, None);
}

#[test]
fn a_preview_pass_keeps_a_lines_last_result_while_the_new_one_runs() {
    let mut document = document();
    let trust = trusted(&document);
    let mut core = Core::default();
    let mut runner = ScriptRunner::default();
    let mut background = Background::new(None);
    preview_settled(
        &document,
        &mut runner,
        &mut background,
        &mut core,
        &trust,
        |shown| shown.len() == 5,
    );
    document.subs.line_mut(0).extras_mut().postprocess = "twice(dy=9)".to_owned();
    let tweaked = preview_pass(&document, &mut runner, &mut background, &core, &trust);
    // the old copies, not the line alone, until dy=9's are in
    assert_eq!(tweaked.len(), 5, "{tweaked:?}");
    assert!(tweaked[1].contains(",0,0,7,"), "{tweaked:?}");
    let settled = preview_settled(
        &document,
        &mut runner,
        &mut background,
        &mut core,
        &trust,
        |shown| shown[1].contains(",0,0,9,"),
    );
    assert!(settled[1].contains(",0,0,9,"), "{settled:?}");
}

#[test]
fn a_script_failing_in_the_background_is_flashed_and_its_line_shown() {
    let mut document = document();
    document.subs.line_mut(0).extras_mut().postprocess = "boom()".to_owned();
    let trust = trusted(&document);
    let mut core = Core::default();
    let mut runner = ScriptRunner::default();
    let mut background = Background::new(None);
    let settled = preview_settled(
        &document,
        &mut runner,
        &mut background,
        &mut core,
        &trust,
        |shown| shown.len() == 4,
    );
    assert!(settled[0].contains(",Odcinek 1{NOTE"), "{settled:?}");
    let deadline = Instant::now() + Duration::from_secs(20);
    while core.editor.flash.is_none() && Instant::now() < deadline {
        run_posted_within(&mut core, Duration::from_millis(50));
    }
    let flash = core.editor.flash.clone().unwrap_or_default();
    assert!(flash.starts_with("Script boom failed"), "{flash}");
}

#[test]
fn an_override_runs_in_place_of_the_document_s_scripts() {
    let document = document();
    let mut runner = ScriptRunner::default();
    runner.set_source_override(Some(LINT));
    let none = TrustStore::in_memory();
    assert!(runner.lint(&document, input(1), &none, false).is_empty());
    assert_eq!(runner.lint(&document, input(1), &none, true).len(), 1);
    let shown = export(&document, "en", &mut runner, &none);
    assert_eq!(shown.len(), 3, "the override has no twice: lines stay");
    runner.set_source_override(None);
    assert!(runner.lint(&document, input(1), &none, true).is_empty());
}

#[test]
fn a_script_reads_a_line_s_breaks_as_backslash_n() {
    let mut document = document();
    set_scripts_source(
        &mut document,
        r#"function twice(line)
  local copy = line:with{actor = "Mako"}
  local function shape(l)
    return tostring(l.text:find("\n", 1, true)) .. "/" .. tostring(l.text:find("\\N", 1, true))
  end
  return {{text = shape(line) .. " " .. shape(copy)}}
end"#,
    );
    document.subs.line_mut(1).text = "one\ntwo".to_owned();
    let trust = trusted(&document);
    let shown = export(&document, "en", &mut ScriptRunner::default(), &trust);
    assert!(shown[1].ends_with(",nil/4 nil/4"), "{}", shown[1]);
}
