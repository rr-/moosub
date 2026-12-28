//! The generated API docs: committed and current, their worked examples
//! doing what they say, and the LuaCATS stubs well-formed.

use std::env;
use std::fs;
use std::path::PathBuf;

use moosub_core::ass::DumpOptions;
use moosub_core::bsub_format::{export_ass, parse_bsub};
use moosub_core::cmd::{Registry, builtin, ex};
use moosub_core::document::{Document, SubsNamespace, SubtitleLine};
use moosub_core::includes::IncludeCache;
use moosub_core::scripting::{SCRIPT_API_VERSION, TrustStore, runnable_source, source_digest};
use moosub_core::session::Core;
use moosub_lua::api::{self, Scope, examples};
use moosub_lua::{LintInput, LintProblem, Plugins, ScriptEvent, ScriptRunner};

const BLESS: &str = "MOOSUB_BLESS";

fn docs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

/// Compares `generated` with the committed `path` under docs/, or
/// rewrites it when blessing.
fn check_committed(path: &str, generated: &str) {
    let path = docs_dir().join(path);
    if env::var_os(BLESS).is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, generated).unwrap();
        return;
    }
    let committed = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == generated,
        "{} is stale: run `{BLESS}=1 cargo test -p moosub-lua --test api_docs`",
        path.display()
    );
}

/// Each [`SCRIPT_API_VERSION`] with the digest of what scripts' Lua
/// sees ([`api::script_surface`]) when it was bumped, oldest first.
const PINNED_SURFACES: &[(u32, &str)] = &[
    (
        1,
        "cef9a81c9cb156601278ba60347269f7bb5123218cba21d5228cdfbf13f03f19",
    ),
    (
        2,
        "7868f82a2baa83ee4372a873ea7c673e6ea841d07613cc7d34636cd1d0899d40",
    ),
    (
        3,
        "456da2d109655f0a7985998c7d162fe53b0d52630029232024c83f369d766e21",
    ),
    (
        4,
        "df36f24c4a5fbfe7d8b588009abfcc27b4ffdd72c01d535268d22d940fcc5d3d",
    ),
    (
        5,
        "1d829793e99105367208aad6293db00096910bcad3ebafca0836d672a650498a",
    ),
    (
        6,
        "55860fbc6cd9fd41d838467cdb89ca2eb12d00e473fb20a00e91ad6f31a6869e",
    ),
    (
        7,
        "b1c481b64321a855765784407226f57f434ef69b27048a24caa35687c6eac94f",
    ),
    // v8 changed only what plugins see (key handlers, `cx:bindings`)
    (
        8,
        "b1c481b64321a855765784407226f57f434ef69b27048a24caa35687c6eac94f",
    ),
];

#[test]
fn the_scripts_surface_is_pinned() {
    let surface = api::script_surface();
    let versions: Vec<u32> = PINNED_SURFACES
        .iter()
        .map(|&(version, _)| version)
        .collect();
    assert!(versions.is_sorted_by(|a, b| a < b), "versions only go up");
    assert_eq!(
        PINNED_SURFACES.last(),
        Some(&(SCRIPT_API_VERSION, source_digest(&surface).as_str())),
        "what scripts see changed: bump SCRIPT_API_VERSION and add its digest \
         to PINNED_SURFACES\n{surface}"
    );
}

#[test]
fn the_markdown_is_current() {
    check_committed("lua-api.md", &api::markdown(Scope::Both));
}

#[test]
fn the_luacats_stubs_are_current() {
    check_committed("lua/script/moosub.lua", &api::luacats(Scope::Script));
    check_committed("lua/plugin/moosub.lua", &api::luacats(Scope::Plugin));
}

#[test]
fn the_introductions_marks_are_all_filled() {
    let markdown = api::markdown(Scope::Both);
    for mark in [
        "postprocess.lua",
        "postprocess.bsub",
        "lint.lua",
        "plugin.lua",
    ] {
        assert!(
            !markdown.contains(&format!("{{{{{mark}}}}}")),
            "{mark} is left"
        );
    }
    for example in [examples::POSTPROCESS, examples::LINT, examples::PLUGIN] {
        assert!(markdown.contains(example.trim_end()));
    }
}

#[test]
fn a_scopes_docs_leave_the_other_scopes_items_out() {
    let script = api::markdown(Scope::Script);
    assert!(script.contains("moosub.split_tags"));
    assert!(!script.contains("### `moosub.command`"));
    let plugin = api::luacats(Scope::Plugin);
    assert!(plugin.contains("function moosub.command(spec) end"));
    assert!(!plugin.contains("---@class moosub.ScriptLine"));
}

/// The tags a LuaCATS line may start with here, and the words each
/// needs at least.
const TAGS: [(&str, usize); 6] = [
    ("meta", 1),
    ("class", 1),
    ("field", 2),
    ("param", 2),
    ("return", 1),
    ("alias", 2),
];

/// Whether `ty` is a LuaCATS type: names, `?`, `[]`, `|`, `table<K, V>`
/// and `fun(name: type, ...): type, ...`, with brackets balanced.
fn is_type(ty: &str) -> bool {
    let mut depth = 0i32;
    for c in ty.chars() {
        match c {
            '(' | '<' => depth += 1,
            ')' | '>' => depth -= 1,
            // `"store_true"`: a string literal type
            c if c.is_alphanumeric() || "_.?[]|,: \"".contains(c) => {}
            _ => return false,
        }
        if depth < 0 {
            return false;
        }
    }
    depth == 0 && !ty.is_empty()
}

/// A field's or parameter's type: up to the first space outside
/// brackets (`fun(a: b): c doc` gives `fun(a: b): c`).
fn leading_type(rest: &str) -> &str {
    let mut depth = 0i32;
    let mut after_colon = false;
    for (at, c) in rest.char_indices() {
        match c {
            '(' | '<' => depth += 1,
            ')' | '>' => depth -= 1,
            ':' if depth == 0 => after_colon = true,
            ' ' if depth == 0 && !after_colon => return &rest[..at],
            ' ' if depth == 0 => {}
            _ => after_colon = false,
        }
    }
    rest
}

#[test]
fn the_luacats_stubs_are_well_formed() {
    let stubs = api::luacats(Scope::Both);
    // the stubs are Lua: they compile
    mlua::Lua::new()
        .load(&stubs)
        .into_function()
        .expect("the stubs compile");
    assert!(stubs.starts_with("---@meta moosub\n"));
    let mut classes = Vec::new();
    for line in stubs.lines() {
        let Some(annotation) = line.strip_prefix("---@") else {
            continue;
        };
        let (tag, rest) = annotation.split_once(' ').unwrap_or((annotation, ""));
        let (_, needed) = TAGS
            .iter()
            .find(|(name, _)| *name == tag)
            .unwrap_or_else(|| panic!("unknown tag: {line}"));
        assert!(rest.split(' ').count() >= *needed, "too short: {line}");
        let ty = match tag {
            "field" | "param" => {
                let (name, rest) = rest.split_once(' ').unwrap();
                let name = name.strip_suffix('?').unwrap_or(name);
                let index = name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
                assert!(
                    name == "..."
                        || index.is_some_and(is_type)
                        || name.chars().all(|c| c.is_alphanumeric() || c == '_'),
                    "bad name: {line}"
                );
                leading_type(rest)
            }
            "return" => leading_type(rest),
            "alias" => rest.split_once(' ').unwrap().1,
            "class" => {
                classes.push(rest.to_owned());
                rest
            }
            _ => rest,
        };
        assert!(is_type(ty), "bad type {ty:?}: {line}");
    }
    // every moosub.* type named is a class or an alias of the stubs
    for line in stubs.lines().filter(|l| l.starts_with("---@")) {
        for word in line.split(|c: char| !(c.is_alphanumeric() || c == '.' || c == '_')) {
            let word = word.trim_end_matches('.');
            if word.starts_with("moosub.") && !word.contains("..") {
                let known = classes.iter().any(|c| c == word)
                    || stubs.contains(&format!("---@alias {word} "));
                let is_item = stubs.contains(&format!("function {word}("));
                assert!(known || is_item, "{word} isn't declared: {line}");
            }
        }
    }
}

// The introduction's worked examples, run as shown.

fn trusted(document: &Document) -> TrustStore {
    let mut trust = TrustStore::in_memory();
    let source = runnable_source(document, &mut IncludeCache::new());
    trust.trust(&source_digest(&source)).unwrap();
    trust
}

/// A document with `scripts` and `events` (under `[Events]`).
fn document(scripts: &str, events: &str) -> Document {
    let bsub = format!(
        "[Script Info]\nPlayResX: 640\nPlayResY: 480\nLanguages: en\nEditing: en\n\n\
         [scripts]\n{scripts}\n[Events]\n\n{events}"
    );
    parse_bsub(&bsub, None).unwrap()
}

/// The `Dialogue:` lines' text fields (layer first) of an export.
fn exported(document: &Document, runner: &mut ScriptRunner) -> Vec<String> {
    let trust = trusted(document);
    let mut host = runner.host(&trust, false);
    let options = DumpOptions {
        scripts: Some(&mut host),
        ..DumpOptions::default()
    };
    let ass = export_ass(document, "en", &mut IncludeCache::new(), options).unwrap();
    ass.lines()
        .filter_map(|line| line.strip_prefix("Dialogue: "))
        .map(|line| {
            let fields: Vec<&str> = line.splitn(10, ',').collect();
            format!("{} {}", fields[0], fields[9])
        })
        .collect()
}

#[test]
fn the_postprocess_example_draws_a_shadow() {
    let document = document(examples::POSTPROCESS, examples::POSTPROCESS_EVENT);
    let mut runner = ScriptRunner::default();
    assert_eq!(
        exported(&document, &mut runner),
        [
            "0 {\\pos(324,44)\\1c&H000000&\\blur4}Kitchen",
            "1 {\\pos(320,40)}Kitchen"
        ]
    );
    assert!(runner.take_events().is_empty());
}

#[test]
fn the_postprocess_example_fails_without_a_pos() {
    let events = examples::POSTPROCESS_EVENT.replace("{\\pos(320,40)}", "");
    let document = document(examples::POSTPROCESS, &events);
    let mut runner = ScriptRunner::default();
    assert_eq!(exported(&document, &mut runner), ["0 Kitchen"]);
    assert_eq!(
        runner.take_events(),
        [ScriptEvent::Failed(
            "Script shadowed failed: shadowed needs a \\pos".to_owned()
        )]
    );
}

#[test]
fn the_lint_example_finds_doubled_spaces_and_missing_styles() {
    let document = document(
        examples::LINT,
        "0:00:01.000 0:00:02.000 Default\n  en: A  b   c\n",
    );
    let trust = trusted(&document);
    let input = LintInput {
        index: 0,
        language: "en",
        scene_changes_ms: &[],
        frame_times_ms: &[],
        soft_broken: None,
    };
    let problem = |start, end, message: &str, fix: Option<&str>| LintProblem {
        start,
        end,
        message: message.to_owned(),
        fix: fix.map(str::to_owned),
    };
    assert_eq!(
        ScriptRunner::default().lint(&document, input, &trust, false),
        [
            problem(0, 8, "no style Default", None),
            problem(1, 3, "doubled space", Some(" ")),
            problem(4, 7, "doubled space", Some(" ")),
        ]
    );
}

#[test]
fn the_plugin_example_nudges_the_selection() {
    let dir = tempfile::tempdir().unwrap();
    let plugins_dir = dir.path().join("plugins");
    fs::create_dir(&plugins_dir).unwrap();
    fs::write(plugins_dir.join("nudge.lua"), examples::PLUGIN).unwrap();
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let plugins = Plugins::load(Some(&plugins_dir), Some(dir.path()), &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    let mut document = Document::new();
    let lines = (0..3).map(|i| {
        let mut line = SubtitleLine::with_text("x");
        line.start_time_ms = i * 1000;
        line.end_time_ms = i * 1000 + 500;
        line
    });
    document.subs = SubsNamespace::new(lines.collect());
    let mut core = Core::default();
    core.open(document);
    let starts = |core: &Core| -> Vec<i64> {
        let subs = &core.documents.active().unwrap().document.subs;
        subs.iter().map(|line| line.start_time_ms).collect()
    };
    ex::execute(&mut core, &registry, "2,3nudge -40").unwrap();
    assert_eq!(starts(&core), [0, 960, 1960]);
    assert_eq!(
        ex::execute(&mut core, &registry, "nudge soon")
            .unwrap_err()
            .to_string(),
        "nudge: not a whole number of ms: soon"
    );
    assert_eq!(starts(&core), [0, 960, 1960]);
}
