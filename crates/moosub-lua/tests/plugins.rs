//! Tests of the plugins, written in Lua, and of what the plugins' API
//! promises.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use moosub_core::autobreak::TextMeasurer;
use moosub_core::cmd::{Registry, builtin, ex};
use moosub_core::document::{AssStyle, Document, SubsNamespace, SubtitleLine};
use moosub_core::key_observer::{KeyPress, UsedBinding};
use moosub_core::keymap::{Binding, CommandKind, Mode};
use moosub_core::media_entries::MediaEntry;
use moosub_core::registers::RegisterName;
use moosub_core::session::Core;
use moosub_lua::{LintInput, Plugins, SoftBroken};

fn setup(texts: &[&str]) -> (Core, Registry) {
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let mut document = Document::new();
    document.subs = SubsNamespace::new(texts.iter().map(|t| SubtitleLine::with_text(t)).collect());
    let mut core = Core::default();
    core.open(document);
    (core, registry)
}

fn texts(core: &Core) -> Vec<String> {
    let subs = &core.documents.active().unwrap().document.subs;
    subs.iter().map(|line| line.text.clone()).collect()
}

fn run(core: &mut Core, registry: &Registry, line: &str) {
    if let Err(error) = ex::execute(core, registry, line) {
        core.editor.flash(error.to_string());
    }
}

/// How many commands load with no plugins: the built-in Lua ones.
fn built_in_count() -> usize {
    let mut registry = Registry::new();
    Plugins::load(None, None, &mut registry);
    registry.len()
}

fn load(dir: &Path, registry: &mut Registry) -> Plugins {
    Plugins::load(Some(dir), Some(dir), registry)
}

const SHOUT: &str = r#"
moosub.command{
  name = "shout",
  description = "upper-case the lines",
  run = function(cx, args)
    for _, at in ipairs(cx:selection()) do
      cx:edit(at, {text = cx:line(at).text:upper() .. (args[1] or "")})
    end
    cx:flash("shouted")
  end,
}
"#;

#[test]
fn a_file_plugin_adds_its_command_as_one_undo_step() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("shout.lua"), SHOUT).unwrap();
    let (mut core, mut registry) = setup(&["a", "b"]);
    let plugins = load(dir.path(), &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    run(&mut core, &registry, "shout !");
    assert_eq!(texts(&core), ["A!", "b"]);
    assert_eq!(core.editor.flash.as_deref(), Some("shouted"));
    run(&mut core, &registry, "undo");
    assert_eq!(texts(&core), ["a", "b"]);
}

#[test]
fn a_plugin_cant_take_a_built_in_commands_name() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = "moosub.command { name = 'fit_video', run = function() end }";
    fs::write(dir.path().join("mine.lua"), plugin).unwrap();
    let (_, mut registry) = setup(&[]);
    let plugins = load(dir.path(), &mut registry);
    assert_eq!(plugins.errors().len(), 1, "{:?}", plugins.errors());
    assert!(
        plugins.errors()[0].starts_with("mine: "),
        "{:?}",
        plugins.errors()
    );
}

#[test]
fn package_plugins_each_require_their_own_modules() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["first", "second"] {
        let package = dir.path().join(name);
        fs::create_dir(&package).unwrap();
        fs::write(package.join("util.lua"), format!("return '{name} util'")).unwrap();
        fs::write(
            package.join("init.lua"),
            format!(
                "local util = require('util')\nassert(require('util') == util)\nmoosub.command{{name = '{name}', run = function(cx) cx:flash(util) end}}"
            ),
        )
        .unwrap();
    }
    let (mut core, mut registry) = setup(&["a"]);
    let plugins = load(dir.path(), &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    for name in ["first", "second"] {
        run(&mut core, &registry, name);
        assert_eq!(
            core.editor.flash.as_deref(),
            Some(format!("{name} util").as_str())
        );
    }
}

#[test]
fn a_linked_package_plugin_requires_its_own_modules() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("elsewhere");
    fs::create_dir(&package).unwrap();
    fs::write(package.join("words.lua"), "return {greeting = 'hi'}").unwrap();
    fs::write(
        package.join("init.lua"),
        "local words = require('words')\nmoosub.command{name = 'greet', run = function(cx) cx:flash(words.greeting) end}",
    )
    .unwrap();
    let plugins_dir = dir.path().join("plugins");
    fs::create_dir(&plugins_dir).unwrap();
    std::os::unix::fs::symlink(&package, plugins_dir.join("greet")).unwrap();
    let (mut core, mut registry) = setup(&["a"]);
    let plugins = load(&plugins_dir, &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    run(&mut core, &registry, "greet");
    assert_eq!(core.editor.flash.as_deref(), Some("hi"));
}

#[test]
fn a_broken_plugin_is_reported_and_the_rest_still_load() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("broken.lua"), "error('nope', 0)").unwrap();
    fs::write(dir.path().join("shout.lua"), SHOUT).unwrap();
    let mut registry = Registry::new();
    let plugins = load(dir.path(), &mut registry);
    assert_eq!(plugins.errors(), ["broken: nope"]);
    assert!(registry.resolve("shout").is_some());
}

#[test]
fn hidden_and_non_lua_entries_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    for name in [".hidden.lua", "_private.lua", "notes.txt"] {
        fs::write(dir.path().join(name), "error('loaded')").unwrap();
    }
    let mut registry = Registry::new();
    assert!(load(dir.path(), &mut registry).errors().is_empty());
    assert_eq!(registry.len(), built_in_count());
}

#[test]
fn a_missing_plugins_dir_loads_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut registry = Registry::new();
    assert!(
        load(&dir.path().join("missing"), &mut registry)
            .errors()
            .is_empty()
    );
    assert_eq!(registry.len(), built_in_count());
}

#[test]
fn a_command_inserts_removes_runs_others_and_fails_with_a_message() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("edits.lua"),
        r#"
moosub.command{name = "shuffle", run = function(cx)
  cx:insert(1, {text = "first", start_time = 10})
  cx:remove(cx:count())
  local seen = {}
  for i, line in cx:lines() do seen[i] = line.text end
  cx:flash(table.concat(seen, ","))
end}
moosub.command{name = "bad", run = function(cx) cx:edit(9, {text = "x"}) end}
moosub.command{name = "typo", run = function(cx) cx:edit(1, {txt = "x"}) end}
moosub.command{name = "nested", run = function(cx) cx:run("shuffle") end}
moosub.command{name = "has_io", run = function(cx) cx:flash(type(io.open) .. type(os.execute)) end}
moosub.command{name = "refuse", run = function(cx) moosub.fail("nothing to refuse") end}
moosub.command{name = "pass_on", run = function(cx) cx:run("refuse") end}
"#,
    )
    .unwrap();
    let (mut core, mut registry) = setup(&["a", "b"]);
    load(dir.path(), &mut registry);
    run(&mut core, &registry, "shuffle");
    assert_eq!(texts(&core), ["first", "a"]);
    assert_eq!(core.editor.flash.as_deref(), Some("first,a"));
    run(&mut core, &registry, "bad");
    let flash = core.editor.flash.as_deref().unwrap();
    assert!(
        flash.starts_with("Error: ") && flash.contains("no line 9"),
        "{flash}"
    );
    run(&mut core, &registry, "typo");
    assert!(
        core.editor
            .flash
            .as_deref()
            .unwrap()
            .contains("txt wants nothing")
    );
    run(&mut core, &registry, "nested");
    assert_eq!(texts(&core), ["first", "first"]);
    run(&mut core, &registry, "undo");
    assert_eq!(texts(&core), ["first", "a"]);
    run(&mut core, &registry, "has_io");
    assert_eq!(core.editor.flash.as_deref(), Some("functionfunction"));
    for command in ["refuse", "pass_on"] {
        run(&mut core, &registry, command);
        assert_eq!(
            core.editor.flash.as_deref(),
            Some("nothing to refuse"),
            "{command}"
        );
    }
}

#[test]
fn a_checker_asks_for_the_soft_breaks_of_its_line() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("rows.lua"),
        r#"moosub.lint(function(context)
  local broken = context.soft_broken()
  if not broken then return {} end
  local _, breaks = broken:gsub("\\n", "")
  return {{first = 1, last = 0, message = breaks .. " breaks in " .. broken}}
end)"#,
    )
    .unwrap();
    let (core, mut registry) = setup(&["one two three", "short"]);
    let mut plugins = load(dir.path(), &mut registry);
    let document = &core.documents.active().unwrap().document;
    let find = || Some("one\\ntwo\\nthree".to_owned());
    let input = |index, soft_broken| LintInput {
        index,
        language: "en",
        scene_changes_ms: &[],
        frame_times_ms: &[],
        soft_broken,
    };
    let found = plugins.lint(document, input(0, Some(SoftBroken(&find))));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].message, "2 breaks in one\\ntwo\\nthree");
    // without a measurer there is no answer, and with no source at all
    // there is no function
    let none = || None;
    assert!(
        plugins
            .lint(document, input(1, Some(SoftBroken(&none))))
            .is_empty()
    );
    assert!(plugins.lint(document, input(0, None)).is_empty());
    let failed = plugins.take_failures();
    assert_eq!(failed.len(), 1, "{failed:?}");
}

#[test]
fn a_plugin_lints_every_document() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("lint.lua"),
        r#"moosub.lint(function(context)
  if context.line.text:find("  ") then
    return {{first = 1, last = #context.line.text, message = "double space"}}
  end
  return {}
end)
moosub.lint(function(context) error("broken checker") end)"#,
    )
    .unwrap();
    let (core, mut registry) = setup(&["a  b", "ok"]);
    let mut plugins = load(dir.path(), &mut registry);
    let document = &core.documents.active().unwrap().document;
    let input = |index| LintInput {
        index,
        language: "en",
        scene_changes_ms: &[],
        frame_times_ms: &[],
        soft_broken: None,
    };
    let found = plugins.lint(document, input(0));
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].start, found[0].end), (0, 4));
    assert!(plugins.lint(document, input(1)).is_empty());
    // the broken one says why, once
    let failed = plugins.take_failures();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0].starts_with("Line checker failed: Error: ")
            && failed[0].ends_with("broken checker"),
        "{failed:?}"
    );
}

#[test]
fn a_line_checker_sees_the_styles_its_includes_bring() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("styles.ass"),
        "[V4+ Styles]\n\
         Format: Name, Fontname, Fontsize\n\
         Style: Shared,Sans,40\n\
         Style: Own,Serif,10\n\n\
         [Events]\n\
         Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    )
    .unwrap();
    let plugins_dir = dir.path().join("plugins");
    fs::create_dir(&plugins_dir).unwrap();
    fs::write(
        plugins_dir.join("styles.lua"),
        r#"moosub.lint(function(context)
  local shared, own = context.styles.Shared, context.styles.Own
  return {{first = 1, last = 0, message = (shared and shared.font_name or "none")
    .. "/" .. (own and own.font_name or "none")}}
end)"#,
    )
    .unwrap();
    let (mut core, mut registry) = setup(&["a"]);
    let mut plugins = load(&plugins_dir, &mut registry);
    let document = &mut core.documents.active_mut().unwrap().document;
    document.source_path = Some(dir.path().join("main.ass"));
    let own = AssStyle {
        name: "Own".to_owned(),
        font_name: "Mono".to_owned(),
        ..Default::default()
    };
    document.styles = vec![own];
    document
        .script_info
        .insert("Include", "styles.ass".to_owned());
    let input = LintInput {
        index: 0,
        language: "en",
        scene_changes_ms: &[],
        frame_times_ms: &[],
        soft_broken: None,
    };
    let document = &core.documents.active().unwrap().document;
    let found = plugins.lint(document, input);
    // the include's own style comes in, the document's keeps its name
    assert_eq!(found[0].message, "Sans/Mono");
}

/// 10 per character, whatever the style.
struct Tenfold;

impl TextMeasurer for Tenfold {
    fn width(&mut self, _: &Document, _: &[AssStyle], _: &str, text: &str) -> i64 {
        10 * i64::try_from(text.chars().count()).unwrap()
    }
}

#[test]
fn soft_broken_gives_the_breaks_autobreak_would_put_in() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("soft.lua"),
        r#"moosub.command{
  name = "softly",
  run = function(cx)
    for i = 1, 3 do
      cx:edit(i, {note = tostring(cx:soft_broken(i))})
    end
  end,
}"#,
    )
    .unwrap();
    let long = "Przypłynęłam taki kawał, a tu wcale nie jest ciekawie. Wracam do domu.";
    let (mut core, mut registry) = setup(&[
        long,
        "short",
        "hand\nbreak is left alone and kept just as long as the first one is",
    ]);
    core.documents
        .active_mut()
        .unwrap()
        .document
        .styles
        .push(AssStyle::default());
    let mut plugins = load(dir.path(), &mut registry);
    run(&mut core, &registry, "softly");
    let notes = |core: &Core| -> Vec<String> {
        let subs = &core.documents.active().unwrap().document.subs;
        subs.iter().map(|line| line.note.clone()).collect()
    };
    // without a measurer nothing is broken
    assert_eq!(notes(&core), ["nil", "nil", "nil"]);
    core.editor.services.measurer.set(Some(Box::new(Tenfold)));
    run(&mut core, &registry, "softly");
    let notes = notes(&core);
    assert!(notes[0].contains("\\n"), "{notes:?}");
    assert_eq!(notes[0].replace("\\n", " "), long);
    assert_eq!(&notes[1..], ["nil", "nil"]);
    drop(plugins.take_failures());
}

#[test]
fn a_command_reads_the_media_it_works_on() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("media.lua"),
        r#"moosub.command{
  name = "media",
  run = function(cx)
    cx:edit(1, {text = table.concat({
      tostring(cx:audio_path()), tostring(cx:video_path()),
      #cx:frame_times(), #cx:keyframes(), #cx:scene_cuts(),
      tostring(cx:side_column()),
    }, "|")})
  end,
}"#,
    )
    .unwrap();
    let audio = dir.path().join("a.flac");
    fs::write(&audio, b"").unwrap();
    let (mut core, mut registry) = setup(&["a"]);
    let mut plugins = load(dir.path(), &mut registry);
    run(&mut core, &registry, "media");
    assert_eq!(texts(&core), ["nil|nil|0|0|0|nil"]);
    let entry = |path: &Path| MediaEntry {
        raw_path: path.to_string_lossy().into_owned(),
        resolved_path: path.to_string_lossy().into_owned(),
    };
    let document = &mut core.documents.active_mut().unwrap().document;
    document.remembered_audios = vec![entry(&dir.path().join("missing.flac")), entry(&audio)];
    run(&mut core, &registry, "media");
    let wanted = format!("{}|nil|0|0|0|nil", audio.display());
    assert_eq!(texts(&core), [wanted]);
    drop(plugins.take_failures());
}

#[test]
fn a_text_checker_sees_only_the_text() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("dots.lua"),
        r#"moosub.lint_text(function(text, language)
  local first, last = text:find("%.%.%.")
  if not first then return {} end
  return {{first = first, last = last, message = language .. " dots", fix = "…"}}
end)
moosub.lint_text(function() error("boom") end)"#,
    )
    .unwrap();
    let (_, mut registry) = setup(&["one"]);
    let mut plugins = load(dir.path(), &mut registry);
    let found = plugins.lint_text("wait... what", "pl");
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].start, found[0].end), (4, 7));
    assert_eq!(found[0].message, "pl dots");
    assert_eq!(found[0].fix.as_deref(), Some("…"));
    assert!(plugins.lint_text("wait", "pl").is_empty());
    // the failing checker is told once, whatever the text
    let failed = plugins.take_failures();
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].starts_with("Text checker failed"), "{failed:?}");
}

#[test]
fn a_line_inserted_in_a_multilingual_document_takes_its_languages() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("add.lua"),
        r#"moosub.command{
  name = "add",
  run = function(cx)
    cx:insert(1, {neutral = "all of them", texts = {ja = "konnichiwa"}})
    cx:insert(2, {text = "hello"})
    local first, second = cx:line(1), cx:line(2)
    cx:edit(3, {text = first.neutral .. "|" .. first.texts.ja .. "|"
      .. second.text .. "|" .. second.texts.en .. "|" .. tostring(cx:side_column())})
  end,
}"#,
    )
    .unwrap();
    let (mut core, mut registry) = setup(&["a"]);
    let document = &mut core.documents.active_mut().unwrap().document;
    document.view = Some(Arc::new(("en".to_owned(), "ja".to_owned())));
    let mut plugins = load(dir.path(), &mut registry);
    run(&mut core, &registry, "add");
    assert_eq!(
        texts(&core)[2],
        "all of them|konnichiwa|hello|hello|ja",
        "{:?}",
        plugins.take_failures()
    );
}

/// A plugin that keeps `cx` where a later call, a coroutine or the same
/// call reaching itself again can find it.
const KEEPS_CX: &str = r#"
local kept
local thread
moosub.command{
  name = "keep",
  args = {},
  run = function(cx)
    kept = cx
    thread = coroutine.create(function() return cx:count() end)
  end,
}
moosub.command{
  name = "use_kept",
  args = {},
  run = function(cx)
    local ok, err = pcall(function() return kept:count() end)
    cx:flash(tostring(ok) .. ": " .. tostring(err))
  end,
}
moosub.command{
  name = "use_thread",
  args = {},
  run = function(cx)
    local ok, err = coroutine.resume(thread)
    cx:flash(tostring(ok) .. ": " .. tostring(err))
  end,
}
moosub.command{
  name = "reenter",
  args = {},
  run = function(cx)
    -- `lines` calls back into cx while its own method is not running, so
    -- this is the nested case that is allowed
    local n = 0
    for _ in cx:lines() do n = n + 1 end
    local ok, err = pcall(function() return kept:count() end)
    cx:flash(n .. " " .. tostring(ok) .. " " .. tostring(err))
  end,
}
"#;

#[test]
fn a_cx_kept_past_its_command_raises_instead_of_working() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("keeps.lua"), KEEPS_CX).unwrap();
    let (mut core, mut registry) = setup(&["a", "b"]);
    let plugins = load(dir.path(), &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    run(&mut core, &registry, "keep");
    for command in ["use_kept", "use_thread"] {
        run(&mut core, &registry, command);
        let flash = core.editor.flash.clone().unwrap();
        assert!(
            flash.starts_with("false: ") && flash.contains("kept past the call"),
            "{command}: {flash}"
        );
    }
    // a later call's own cx still works
    run(&mut core, &registry, "reenter");
    let flash = core.editor.flash.clone().unwrap();
    assert!(flash.starts_with("2 false "), "{flash}");
}

#[test]
fn run_counted_passes_the_count_and_nil_is_no_count() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("hop.lua"),
        r#"moosub.command{
  name = "hop",
  args = {{"count", type = "int", nargs = "?"}},
  run = function(cx, args)
    cx:run_counted(args.count, "relative", "1")
    cx:edit(cx:current(), {text = "here"})
  end,
}"#,
    )
    .unwrap();
    let (mut core, mut registry) = setup(&["a", "b", "c", "d"]);
    let plugins = load(dir.path(), &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    run(&mut core, &registry, "hop 3");
    assert_eq!(texts(&core), ["a", "b", "c", "here"]);
    run(&mut core, &registry, "hop");
    assert_eq!(texts(&core), ["a", "b", "c", "here"], "clamped at the end");
}

/// The cursor's line, from 0.
fn cursor(core: &Core) -> Option<usize> {
    core.documents.active().unwrap().document.subs.current_sub()
}

#[test]
fn a_motion_returns_the_line_to_go_to_and_nil_stays() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("motions.lua"),
        r#"moosub.motion{
  name = "hop",
  args = {{"by", type = "int", nargs = "?"}},
  target = function(cx, args)
    if args.by == 0 then return nil end
    return cx:current() + (args.by or 1) * (args.count or 1)
  end,
}"#,
    )
    .unwrap();
    let (mut core, mut registry) = setup(&["a", "b", "c", "d"]);
    let plugins = load(dir.path(), &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    run(&mut core, &registry, "hop");
    assert_eq!(cursor(&core), Some(1));
    run(&mut core, &registry, "hop 0");
    assert_eq!(cursor(&core), Some(1), "nil stays");
    run(&mut core, &registry, "hop 9");
    assert_eq!(cursor(&core), Some(3), "past the end is clamped");
}

#[test]
fn a_motion_cannot_change_the_document_and_its_errors_flash() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("motions.lua"),
        r#"moosub.motion{
  name = "bad",
  target = function(cx) cx:edit(1, {text = "x"}) end,
}"#,
    )
    .unwrap();
    let (mut core, mut registry) = setup(&["a", "b"]);
    load(dir.path(), &mut registry);
    run(&mut core, &registry, "bad");
    assert_eq!(texts(&core), ["a", "b"]);
    assert_eq!(cursor(&core), Some(0));
    assert!(
        core.editor
            .flash
            .as_deref()
            .is_some_and(|m| m.contains("edit"))
    );
}

#[test]
fn an_operator_gets_the_lines_it_acts_on() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("ops.lua"),
        r#"moosub.operator{
  name = "overwrite",
  run = function(cx, span, args)
    local seen = {}
    for _, i in ipairs(span:lines()) do
      seen[#seen + 1] = i
      cx:edit(i, {text = "x"})
    end
    cx:flash(("%d-%d:%s"):format(span.first, span.last, table.concat(seen, ",")))
  end,
}"#,
    )
    .unwrap();
    let (mut core, mut registry) = setup(&["a", "b", "c", "d"]);
    let plugins = load(dir.path(), &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    run(&mut core, &registry, "overwrite");
    assert_eq!(texts(&core), ["x", "b", "c", "d"], "the current line");
    assert_eq!(core.editor.flash.as_deref(), Some("1-1:1"));
}

#[test]
fn yank_lines_and_delete_lines_take_any_lines() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("ops.lua"),
        r#"moosub.command{
  name = "pull",
  run = function(cx)
    cx:yank_lines({4, 2})
    cx:delete_lines({3, 1})
  end,
}"#,
    )
    .unwrap();
    let (mut core, mut registry) = setup(&["a", "b", "c", "d"]);
    load(dir.path(), &mut registry);
    run(&mut core, &registry, "pull");
    assert_eq!(texts(&core), ["b", "d"]);
    let clip = core.editor.registers.unnamed();
    assert_eq!(
        clip.lines()
            .unwrap()
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>(),
        ["d", "b"]
    );
}

const REGISTER_SCRIPT: &str = r#"
moosub.command{
  name = "yankto",
  run = function(cx, args) cx:yank_lines({1, 2}, args[1]) end,
}
moosub.command{
  name = "deleteto",
  run = function(cx, args) cx:delete_lines({1}, args[1]) end,
}
moosub.operator{
  name = "taking",
  run = function(cx, span, args)
    cx:flash(("%d-%d n=%d contiguous=%s register=%s"):format(
      span.first, span.last, span.count, tostring(span.contiguous), tostring(args.register)))
    cx:yank_lines(span, args.register)
    cx:delete_lines(span)
  end,
}
"#;

fn with_registers(lines: &[&str]) -> (Core, Registry) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("regs.lua"), REGISTER_SCRIPT).unwrap();
    let (core, mut registry) = setup(lines);
    let plugins = load(dir.path(), &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    (core, registry)
}

fn register(core: &Core, name: char) -> String {
    let name = RegisterName::from_char(name).unwrap();
    core.editor.registers.get(name).text().to_owned()
}

#[test]
fn yank_lines_writes_the_register_it_is_given() {
    // (words, then what ", 0, a and b hold)
    let cases = [
        ("", ["a\nb", "a\nb", "", ""]),
        ("a", ["a\nb", "", "a\nb", ""]),
        ("0", ["a\nb", "a\nb", "", ""]),
        ("_", ["", "", "", ""]),
    ];
    for (words, held) in cases {
        let (mut core, registry) = with_registers(&["a", "b", "c"]);
        run(&mut core, &registry, &format!("yankto {words}"));
        let got = ['"', '0', 'a', 'b'].map(|name| register(&core, name));
        assert_eq!(got, held, "{words:?}");
    }
}

#[test]
fn an_uppercase_reg_appends() {
    let (mut core, registry) = with_registers(&["a", "b", "c"]);
    run(&mut core, &registry, "yankto a");
    run(&mut core, &registry, "yankto A");
    assert_eq!(register(&core, 'a'), "a\nb\na\nb");
    let lines = core.editor.registers.get(RegisterName::Named(0)).lines();
    assert_eq!(lines.map(<[_]>::len), Some(4));
}

#[test]
fn delete_lines_keeps_the_lines_only_when_given_a_register() {
    let (mut core, registry) = with_registers(&["a", "b", "c"]);
    run(&mut core, &registry, "deleteto");
    assert_eq!(texts(&core), ["b", "c"]);
    assert_eq!(register(&core, '"'), "");
    run(&mut core, &registry, "deleteto b");
    assert_eq!(texts(&core), ["c"]);
    assert_eq!(register(&core, 'b'), "b");
    assert_eq!(register(&core, '"'), "b", "a delete sets \"");
    assert_eq!(register(&core, '0'), "", "but not 0");
}

#[test]
fn an_unknown_reg_is_an_error_and_changes_nothing() {
    for command in ["yankto !", "yankto ab", "deleteto ?", "deleteto 10"] {
        let (mut core, registry) = with_registers(&["a", "b"]);
        run(&mut core, &registry, command);
        let flash = core.editor.flash.clone().unwrap_or_default();
        assert!(flash.contains("no register '"), "{command}: {flash}");
        assert_eq!(texts(&core), ["a", "b"], "{command}");
        assert_eq!(register(&core, '"'), "", "{command}");
    }
}

#[test]
fn a_span_goes_to_the_line_methods_whole() {
    let (mut core, registry) = with_registers(&["a", "b", "c", "d"]);
    core.documents.active_mut().unwrap().document.subs.selection =
        Some(moosub_core::document::Selection::range(1, 2));
    run(&mut core, &registry, "taking");
    assert_eq!(
        core.editor.flash.as_deref(),
        Some("2-3 n=2 contiguous=false register=nil")
    );
    assert_eq!(texts(&core), ["a", "d"]);
    assert_eq!(register(&core, '"'), "b\nc");
}

#[test]
fn a_contiguous_span_says_so_and_a_typed_register_reaches_args() {
    let (mut core, registry) = with_registers(&["a", "b", "c", "d"]);
    core.editor.modal.input.register = RegisterName::parse("q");
    run(&mut core, &registry, "taking");
    assert_eq!(
        core.editor.flash.as_deref(),
        Some("1-1 n=1 contiguous=true register=q")
    );
    assert_eq!(register(&core, 'q'), "a");
    assert_eq!(texts(&core), ["b", "c", "d"]);
}

#[test]
fn a_hidden_command_is_run_by_name_but_not_typed_or_listed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("h.lua"),
        r#"moosub.command{name = "quiet", hidden = true, run = function(cx) cx:flash("ran") end}
moosub.command{name = "loud", run = function(cx) cx:run("quiet") end}"#,
    )
    .unwrap();
    let (mut core, mut registry) = setup(&["a"]);
    load(dir.path(), &mut registry);
    run(&mut core, &registry, "quiet");
    assert_ne!(core.editor.flash.as_deref(), Some("ran"), "not typable");
    run(&mut core, &registry, "loud");
    assert_eq!(core.editor.flash.as_deref(), Some("ran"));
    let names = registry.ex_names();
    assert!(
        names.contains(&"loud") && !names.contains(&"quiet"),
        "{names:?}"
    );
}

/// A chord in `/subs/ep01.moo` that ran `bindings`, given as
/// `(mode, keys, command)`.
fn chord(mode: &'static str, keys: &str, bindings: &[(&'static str, &str, &str)]) -> KeyPress {
    KeyPress {
        mode,
        keys: keys.to_owned(),
        bindings: bindings
            .iter()
            .map(|(mode, keys, command)| UsedBinding {
                mode,
                keys: (*keys).to_owned(),
                command: (*command).to_owned(),
            })
            .collect(),
        typed: 0,
        document: Some(PathBuf::from("/subs/ep01.moo")),
    }
}

/// One character typed in text insert mode in `/subs/ep01.moo`.
fn typed() -> KeyPress {
    KeyPress {
        typed: 1,
        ..chord("text_insert", "", &[])
    }
}

/// The key log's lines after its header, each line's time cut off.
fn keylog(dir: &Path) -> Vec<String> {
    let log = fs::read_to_string(dir.join("keylog.txt")).unwrap();
    assert!(log.starts_with("# keylog"));
    log.lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| match line.strip_prefix("@ ") {
            Some(rest) => format!("@ {}", rest.split_once(' ').unwrap().1),
            None => line.split_once(' ').unwrap().1.to_owned(),
        })
        .collect()
}

#[test]
fn the_keylog_writes_each_chord_short_and_only_counts_typing() {
    let dir = tempfile::tempdir().unwrap();
    let (_core, mut registry) = setup(&["a"]);
    let mut plugins = load(dir.path(), &mut registry);
    assert!(plugins.hears_keys());
    let j = [("timing", "j", "relative 1")];
    plugins.key_pressed(&chord("timing", "3dd", &[("timing", "d", "sub_delete")]));
    for _ in 0..3 {
        plugins.key_pressed(&chord("timing", "j", &j));
    }
    plugins.key_pressed(&chord("timing", "5j", &j));
    plugins.key_pressed(&chord("timing", "<a-t>", &[]));
    plugins.key_pressed(&chord(
        "timing",
        "<esc>",
        &[("any", "<esc>", "enter_mode normal")],
    ));
    for _ in 0..3 {
        plugins.key_pressed(&typed());
    }
    plugins.key_pressed(&KeyPress {
        document: None,
        ..chord("normal", "q", &[("normal", "q", "quit")])
    });
    assert_eq!(
        keylog(dir.path()),
        [
            "@ /subs/ep01.moo",
            "t 3dd t:d",
            "t j *3",
            "t 5j",
            "t <a-t> -",
            "t <esc> a:<esc>",
            "I +3",
            "@ -",
            "n q",
        ]
    );
}

#[test]
fn keystats_lists_the_failed_keys_then_the_used_bindings_then_the_unused() {
    let dir = tempfile::tempdir().unwrap();
    let (mut core, mut registry) = setup(&["a"]);
    let keymap = Arc::get_mut(&mut core.editor.keymap).unwrap();
    for (keys, target) in [("d", "sub_delete"), ("j", "relative"), ("k", "relative")] {
        keymap.add(Binding::command(
            Mode::Timing,
            CommandKind::Command,
            &[keys],
            target,
        ));
    }
    let mut plugins = load(dir.path(), &mut registry);
    let k = [("timing", "k", "relative")];
    plugins.key_pressed(&chord("timing", "dd", &[("timing", "d", "sub_delete")]));
    plugins.key_pressed(&chord("timing", "k", &k));
    plugins.key_pressed(&chord("timing", "k", &k));
    plugins.key_pressed(&chord("timing", "2k", &k));
    plugins.key_pressed(&chord("timing", "<a-t>", &[]));
    plugins.key_pressed(&chord("timing", "gx", &[]));
    plugins.key_pressed(&chord("timing", "gx", &[]));
    run(&mut core, &registry, "keystats");
    let overlay = core.editor.modal.overlay.as_ref().unwrap();
    assert_eq!(
        overlay.title,
        "Keys: 2 ran nothing; bindings: 2 used, 1 never"
    );
    assert_eq!(
        overlay.rows,
        [
            "     2  timing  gx  (nothing)",
            "     1  timing  <a-t>  (nothing)",
            "     3  timing  k  relative",
            "     1  timing  d  sub_delete",
            " never  timing  j  relative",
        ]
    );
}

#[test]
fn worktime_sums_a_documents_keys_without_the_breaks() {
    let dir = tempfile::tempdir().unwrap();
    let (mut core, mut registry) = setup(&["a"]);
    let _plugins = load(dir.path(), &mut registry);
    let lines = [
        "# keylog",
        "@ 2026-12-28 /subs/ep01.moo",
        "10:00:00 t j",
        "10:04:00 t j *4",
        // a break: not counted
        "11:00:00 t j",
        "11:01:30 I +12",
        "@ 2026-12-29 /subs/ep02.moo",
        "09:00:00 t j",
        "@ 2026-12-29 -",
        "09:30:00 t j",
    ];
    fs::write(dir.path().join("keylog.txt"), lines.join("\n") + "\n").unwrap();
    run(&mut core, &registry, "worktime");
    let overlay = core.editor.modal.overlay.as_ref().unwrap();
    assert_eq!(
        overlay.rows,
        [
            "0h 00m  2026-12-29  /subs/ep02.moo",
            "0h 05m  2026-12-28  /subs/ep01.moo",
        ]
    );
}
