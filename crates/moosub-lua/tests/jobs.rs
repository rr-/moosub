//! `moosub.job` and `moosub.spawn`, with `sh` and `cat` as the processes.

use std::fs;
use std::time::{Duration, Instant};

use moosub_core::cmd::{Registry, builtin, ex};
use moosub_core::document::{Document, SubsNamespace, SubtitleLine};
use moosub_core::jobs::run_posted_within;
use moosub_core::session::Core;
use moosub_lua::Plugins;

struct Setup {
    core: Core,
    registry: Registry,
    _plugins: Plugins,
    _dir: tempfile::TempDir,
}

fn setup(plugin: &str, texts: &[&str]) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("p.lua"), plugin).unwrap();
    let mut registry = Registry::new();
    builtin::register(&mut registry).unwrap();
    let plugins = Plugins::load(Some(dir.path()), dir.path().parent(), &mut registry);
    assert!(plugins.errors().is_empty(), "{:?}", plugins.errors());
    let mut document = Document::new();
    document.subs = SubsNamespace::new(texts.iter().map(|t| SubtitleLine::with_text(t)).collect());
    let mut core = Core::default();
    core.open(document);
    Setup {
        core,
        registry,
        _plugins: plugins,
        _dir: dir,
    }
}

impl Setup {
    fn run(&mut self, line: &str) {
        if let Err(error) = ex::execute(&mut self.core, &self.registry, line) {
            self.core.editor.flash(error.to_string());
        }
    }

    /// Runs what the jobs post until none is running.
    fn settle(&mut self) {
        let until = Instant::now() + Duration::from_secs(20);
        while !self.core.editor.services.jobs.is_idle() {
            assert!(Instant::now() < until, "a job did not end");
            run_posted_within(&mut self.core, Duration::from_millis(20));
        }
        while run_posted_within(&mut self.core, Duration::from_millis(30)) {}
    }

    fn texts(&self) -> Vec<String> {
        let subs = &self.core.documents.active().unwrap().document.subs;
        subs.iter().map(|line| line.text.clone()).collect()
    }
}

const READS: &str = r#"
moosub.command{
  name = "reads",
  run = function(cx)
    moosub.job{
      name = "reads",
      work = function(job)
        local p = moosub.spawn{argv = {"sh", "-c", "echo one; echo two >&2; echo three; exit 3"}}
        local lines = {}
        while true do
          local line, stream = p:read_line()
          if line == nil then break end
          lines[#lines + 1] = stream .. ":" .. line
        end
        table.sort(lines)
        return table.concat(lines, ",") .. "," .. p:wait()
      end,
      apply = function(cx, result)
        cx:edit(1, {text = result})
        cx:edit(2, {text = "done"})
      end,
    }
  end,
}
"#;

#[test]
fn a_job_reads_a_process_and_applies_as_one_undo_step() {
    let mut s = setup(READS, &["a", "b"]);
    s.run("reads");
    assert_eq!(s.texts(), ["a", "b"], "nothing applied yet");
    assert!(!s.core.editor.services.jobs.is_idle());
    s.settle();
    assert_eq!(s.texts(), ["err:two,out:one,out:three,3", "done"]);
    s.run("undo");
    assert_eq!(s.texts(), ["a", "b"]);
}

#[test]
fn spawn_feeds_stdin_and_calls_back() {
    let plugin = r#"
moosub.command{
  name = "cat",
  run = function(cx)
    local seen = {}
    moosub.spawn{
      argv = {"cat"},
      stdin = "x\ny\n",
      on_line = function(line, stream) seen[#seen + 1] = stream .. line end,
      on_exit = function(code) cx_text = table.concat(seen, ",") .. code end,
    }
  end,
}
moosub.command{
  name = "show",
  run = function(cx) cx:edit(1, {text = cx_text}) end,
}
"#;
    let mut s = setup(plugin, &["a"]);
    s.run("cat");
    s.settle();
    s.run("show");
    assert_eq!(s.texts(), ["outx,outy0"]);
}

#[test]
fn a_stopped_job_kills_its_process_and_applies_nothing() {
    let plugin = r#"
moosub.command{
  name = "slow",
  run = function(cx)
    moosub.job{
      name = "slow",
      work = function(job)
        local p = moosub.spawn{argv = {"sleep", "30"}}
        local ok, err = pcall(p.wait, p)
        cleaned = tostring(ok) .. tostring(err)
        error(err, 0)
      end,
      apply = function(cx) cx:edit(1, {text = "applied"}) end,
    }
  end,
}
moosub.command{
  name = "halt",
  run = function(cx) cx:flash(tostring(moosub.stop_job("slow"))) end,
}
moosub.command{
  name = "cleaned",
  run = function(cx) cx:edit(1, {text = cleaned}) end,
}
"#;
    let mut s = setup(plugin, &["a"]);
    s.run("slow");
    s.run("halt");
    assert_eq!(s.core.editor.flash.as_deref(), Some("true"));
    s.settle();
    assert_eq!(s.core.editor.flash.as_deref(), Some("slow: stopped"));
    assert_eq!(s.texts(), ["a"]);
    s.run("cleaned");
    assert_eq!(s.texts(), ["falsestopped"]);
}

#[test]
fn a_job_whose_document_closed_says_so() {
    let plugin = r#"
moosub.command{
  name = "late",
  run = function(cx)
    moosub.job{
      name = "late",
      work = function(job) job:progress(0.5, "halfway"); job:sleep(0.1); return 1 end,
      apply = function(cx) cx:edit(1, {text = "applied"}) end,
    }
  end,
}
"#;
    let mut s = setup(plugin, &["a"]);
    s.run("late");
    let mut other = Document::new();
    other.subs = SubsNamespace::new(vec![SubtitleLine::with_text("other")]);
    let other = s.core.open(other);
    s.core.documents.set_active(Some(other)).unwrap();
    s.core.documents.close(0).unwrap();
    s.settle();
    assert_eq!(
        s.core.editor.flash.as_deref(),
        Some("late: its document was closed")
    );
    assert_eq!(s.texts(), ["other"]);
}

#[test]
fn a_job_applies_to_its_own_document_when_another_is_active() {
    let plugin = r#"
moosub.command{
  name = "late",
  run = function(cx)
    moosub.job{
      name = "late",
      work = function(job) job:sleep(0.05); return "done" end,
      apply = function(cx, result) cx:edit(1, {text = result}) end,
    }
  end,
}
"#;
    let mut s = setup(plugin, &["a"]);
    s.run("late");
    let mut other = Document::new();
    other.subs = SubsNamespace::new(vec![SubtitleLine::with_text("other")]);
    let other = s.core.open(other);
    s.core.documents.set_active(Some(other)).unwrap();
    s.settle();
    assert_eq!(
        s.core.documents.get(0).unwrap().document.subs.line(0).text,
        "done"
    );
    assert_eq!(s.texts(), ["other"]);
}

#[test]
fn a_failing_job_shows_its_error_and_a_name_runs_once() {
    let plugin = r#"
moosub.command{
  name = "boom",
  run = function(cx)
    moosub.job{name = "boom", work = function(job) error("bad", 0) end}
    local ok, err = pcall(moosub.job, {name = "boom", work = function() end})
    cx:flash(tostring(ok))
  end,
}
"#;
    let mut s = setup(plugin, &["a"]);
    s.run("boom");
    assert_eq!(s.core.editor.flash.as_deref(), Some("false"));
    s.settle();
    assert_eq!(s.core.editor.flash.as_deref(), Some("boom: Error: bad"));
}
