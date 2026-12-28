//! `moosub.job` and `moosub.spawn`: work that outlives the command that
//! started it, and the processes it waits on.
//!
//! Lua stays on the editor's thread. Reader threads and a waiter thread
//! per process, and timers, only *post* events ([`Poster::post`]); the
//! editor's loop runs them, and they find the plugins' `Lua` again
//! through [`HOSTS`]. A job's `work` is a coroutine: it yields while it
//! waits for a process, a line or a timer, and an event resumes it.
//! When it returns, its `apply` runs as one undo step on the document
//! the job started on ([`edit_document`]).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use mlua::{
    AnyUserData, FromLuaMulti, Function, IntoLuaMulti, Lua, MultiValue, Table, Thread,
    ThreadStatus, UserData, UserDataFields, UserDataMethods, Value, WeakLua,
};
use moosub_core::cmd::{CommandError, CommandResult, Cx, edit_document};
use moosub_core::jobs::Poster;
use moosub_core::progress::Progress;
use moosub_core::session::Core;

use crate::api::{Class, Group, Scope, lua_api, lua_fields};
use crate::plugins::{call_with_cx, failure};

/// How long a finished process's output is waited for: a process it
/// started and left running can keep the pipes open.
const OUTPUT_GRACE: Duration = Duration::from_millis(300);
/// How often the waiter looks at whether the process ended or must die.
const WAIT_POLL: Duration = Duration::from_millis(10);

/// What the plugins' functions here share.
pub(crate) const JOBS: Group = Group {
    title: "Jobs and processes",
    module: "moosub",
    doc: "Work that takes a while, such as running another program, \
          shouldn't freeze the editor. A *job* is a function run in \
          steps: it waits for a process, a line of its output or a \
          timer, and the editor goes on meanwhile. Its progress shows in \
          the footer. When it returns, `apply` changes the document as \
          one undo step. Only a command can start them, and none runs \
          inside the line checkers.\n\n\
          Inside `work`, `proc:wait()`, `proc:read_line()` and \
          `job:sleep(seconds)` wait; they raise `stopped` when the job \
          was stopped, so a `pcall` around them can clean up.",
    aliases: &[],
    functions: lua_api! {
        /// Starts a job, which runs after the command that started it
        /// ended.
        ///
        /// `work(job)` runs as a coroutine. What it returns goes to
        /// `apply(cx, result)`, which edits the document the job started
        /// on as one undo step, even when another is open by then; when
        /// that document was closed, nothing is applied and the editor
        /// says so. `cx:run` doesn't work in `apply`. An error in `work`
        /// kills the job's processes and shows as `name: error`. A name
        /// already running can't start a second job.
        fn "moosub.job"(
            /// The job's name, `work`, and `apply`.
            spec: "moosub.JobSpec",
        ) -> (
            /// The job, to stop it.
            job: "moosub.Job",
        )
        errors "When `spec` is wrong, the job's name is already running, or it isn't called from a command (or `apply` is given and no document is open)."
        example r#"moosub.command{
  name = "sizes",
  run = function(cx)
    moosub.job{
      name = "sizes",
      work = function(job)
        local p = moosub.spawn{argv = {"wc", "-c", "/etc/hostname"}}
        p:wait()
        return p:read_line()
      end,
      apply = function(cx, result)
        cx:edit(1, {note = result})
      end,
    }
  end,
}"#
        scope Plugin since 1
        = |lua, _| {
            let job = lua.create_function(|lua, spec: Table| start_job(lua, &spec))?;
            Ok(Value::Function(job))
        };

        /// Starts a process without waiting for it.
        ///
        /// Its output and end come to `on_line` and `on_exit` as they
        /// happen, or to a job that calls `proc:read_line()` and
        /// `proc:wait()`. Spawned outside a job, it shows in the footer
        /// until it ends.
        fn "moosub.spawn"(
            /// The program and its arguments, and what to do with them.
            spec: "moosub.SpawnSpec",
        ) -> (
            /// The process.
            proc: "moosub.Proc",
        )
        errors "When `spec` is wrong, the program can't be started, or it isn't called from a command."
        example r#"moosub.spawn{
  argv = {"echo", "hello"},
  on_line = function(line) moosub.log(line) end,
}"#
        scope Plugin since 1
        = |lua, _| {
            let spawn = lua.create_function(|lua, spec: Table| spawn_process(lua, &spec))?;
            Ok(Value::Function(spawn))
        };

        /// Stops the job with this name, if it runs.
        fn "moosub.stop_job"(
            /// The job's name.
            name: "string",
        ) -> (
            /// Whether a job by that name was running.
            stopped: "boolean",
        )
        errors "When `name` isn't a string."
        example r#"moosub.stop_job("transcribe")"#
        scope Plugin since 1
        = |lua, _| {
            let stop = lua.create_function(|lua, name: String| Ok(stop_named(lua, &name)))?;
            Ok(Value::Function(stop))
        };
    },
    fields: &[],
    classes: &[
        Class {
            name: "moosub.JobSpec",
            scope: Scope::Plugin,
            since: 1,
            doc: "What `moosub.job` starts.",
            fields: lua_fields![scope Plugin since 1;
                /// Shown in the footer, and what `moosub.stop_job` takes.
                name: "string",
                /// The job's steps; what it returns goes to `apply`.
                work: "fun(job: moosub.Job): any",
                /// Changes the document once `work` returned, as one undo
                /// step.
                apply: "(fun(cx: moosub.Cx, result: any))?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.SpawnSpec",
            scope: Scope::Plugin,
            since: 1,
            doc: "What `moosub.spawn` starts.",
            fields: lua_fields![scope Plugin since 1;
                /// The program, then its arguments; no shell reads them.
                argv: "string[]",
                /// A text to write to its input, which is closed after it;
                /// `true` keeps the input open for `proc:write`. Without
                /// it the process reads nothing.
                stdin: "(string|boolean)?",
                /// The directory it runs in.
                cwd: "string?",
                /// What the footer calls it outside a job (the program's name).
                label: "string?",
                /// Called with each line it prints: the line without its
                /// end, and `out` or `err`.
                on_line: "(fun(line: string, stream: string))?",
                /// Called with its exit code (`-1` when a signal ended it).
                on_exit: "(fun(code: integer))?",
            ],
            methods: &[],
        },
        Class {
            name: "moosub.Job",
            scope: Scope::Plugin,
            since: 1,
            doc: "A running job.",
            fields: &[],
            methods: lua_api! {
                /// Shows how far the job is in the footer.
                fn "progress"(
                    /// From 0 to 1; nil when not known.
                    fraction: "number?",
                    /// What to call the job from now on.
                    label: "string?",
                )
                errors "When an argument has the wrong type."
                example "job:progress(0.5, \"uploading\")"
                scope Plugin since 1;

                /// Stops the job: its processes are killed, and `work`
                /// is resumed with the error `stopped` at its next wait.
                /// Nothing is applied.
                fn "stop"()
                errors "Never."
                example "job:stop()"
                scope Plugin since 1;

                /// Whether the job still runs.
                fn "running"() -> (
                    /// True until `work` ended and `apply` ran.
                    running: "boolean",
                )
                errors "Never."
                example "if job:running() then job:stop() end"
                scope Plugin since 1;

                /// Waits, inside `work`.
                fn "sleep"(
                    /// How long.
                    seconds: "number",
                )
                errors "When called outside `work`, or the job was stopped."
                example "job:sleep(2)"
                scope Plugin since 1;
            },
        },
        Class {
            name: "moosub.Proc",
            scope: Scope::Plugin,
            since: 1,
            doc: "A process `moosub.spawn` started.",
            fields: &[],
            methods: lua_api! {
                /// Writes to its input.
                fn "write"(
                    /// The text.
                    text: "string",
                )
                errors "When its input is closed or was never kept open (`stdin = true`)."
                example "proc:write(\"hello\\n\")"
                scope Plugin since 1;

                /// Closes its input, so a program reading it sees the end.
                fn "close_stdin"()
                errors "Never."
                example "proc:close_stdin()"
                scope Plugin since 1;

                /// Kills it.
                fn "kill"()
                errors "Never."
                example "proc:kill()"
                scope Plugin since 1;

                /// Its process number.
                fn "pid"() -> (
                    /// The pid.
                    pid: "integer",
                )
                errors "Never."
                example "local pid = proc:pid()"
                scope Plugin since 1;

                /// Its exit code, once it ended.
                fn "exit_code"() -> (
                    /// The code (`-1` when a signal ended it); nil while it runs.
                    code: "integer?",
                )
                errors "Never."
                example "local code = proc:exit_code()"
                scope Plugin since 1;

                /// Waits for it to end, inside a job's `work`.
                fn "wait"() -> (
                    /// Its exit code.
                    code: "integer",
                )
                errors "When called outside `work`, or the job was stopped."
                example "local code = proc:wait()"
                scope Plugin since 1;

                /// Waits for its next line, inside a job's `work`; lines
                /// not given to an `on_line` wait here.
                fn "read_line"() -> (
                    /// The line without its end; nil once it ended and
                    /// none is left.
                    line: "string?",
                    /// `out` or `err`.
                    stream: "string?",
                )
                errors "When called outside `work`, or the job was stopped."
                example "local line = proc:read_line()"
                scope Plugin since 1;
            },
        },
    ],
};

thread_local! {
    /// The plugins' `Lua`s by [`Host::id`], for the events posted from
    /// other threads to find theirs.
    static HOSTS: RefCell<HashMap<u64, WeakLua>> = RefCell::new(HashMap::new());
}

static NEXT_HOST: AtomicU64 = AtomicU64::new(1);

/// The jobs and processes of one `Lua`, kept in its app data.
pub(crate) struct Host {
    id: u64,
    state: RefCell<State>,
    /// The functions that wait, which are Lua because only Lua can yield.
    waiting: Waiting,
}

struct Waiting {
    wait: Function,
    read_line: Function,
    sleep: Function,
}

#[derive(Default)]
struct State {
    /// Set while a command runs.
    poster: Option<Poster>,
    document: Option<u64>,
    /// The job whose `work` is running now.
    current: Option<u64>,
    next: u64,
    jobs: HashMap<u64, JobState>,
    procs: HashMap<u64, ProcState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// Running now, or not started.
    Running,
    Proc(u64),
    Line(u64),
    Sleep,
}

struct JobState {
    name: String,
    thread: Thread,
    apply: Option<Function>,
    document: Option<u64>,
    progress: Progress,
    poster: Poster,
    cancelled: bool,
    waiting: Wait,
    procs: Vec<u64>,
}

struct ProcState {
    pid: u32,
    stdin: Option<ChildStdin>,
    kill: Arc<AtomicBool>,
    on_line: Option<Function>,
    on_exit: Option<Function>,
    lines: VecDeque<(String, &'static str)>,
    exit: Option<i32>,
    /// Shown in the footer for a process outside a job.
    progress: Option<Progress>,
    /// No `moosub.Proc` refers to it any more.
    forgotten: bool,
}

enum Event {
    Start(u64),
    Timer(u64),
    Stop(u64),
    Line {
        proc: u64,
        stream: &'static str,
        text: String,
    },
    Exit {
        proc: u64,
        code: i32,
    },
}

const PRELUDE: &str = r"
local native, yield, error = ...
local function check(err)
  if err ~= nil then error(err, 0) end
end
local function wait(proc)
  local code = native.exit_code(proc)
  if code == nil then
    local value, err = yield('wait', native.id(proc))
    check(err)
    code = value
  end
  return code
end
local function read_line(proc)
  while true do
    local line, stream = native.pop_line(proc)
    if line ~= nil then return line, stream end
    if native.exit_code(proc) ~= nil then return nil end
    local _, err = yield('line', native.id(proc))
    check(err)
  end
end
local function sleep(_, seconds)
  local _, err = yield('sleep', seconds)
  check(err)
end
return wait, read_line, sleep
";

/// The host of `lua`, made when first asked.
pub(crate) fn host(lua: &Lua) -> mlua::Result<Rc<Host>> {
    if let Some(host) = lua.app_data_ref::<Rc<Host>>() {
        return Ok(Rc::clone(&host));
    }
    let id = NEXT_HOST.fetch_add(1, Ordering::Relaxed);
    let native = lua.create_table()?;
    native.set(
        "id",
        lua.create_function(|_, proc: AnyUserData| Ok(proc.borrow::<ProcHandle>()?.id))?,
    )?;
    native.set(
        "exit_code",
        lua.create_function(|_, proc: AnyUserData| Ok(proc.borrow::<ProcHandle>()?.exit_code()))?,
    )?;
    native.set(
        "pop_line",
        lua.create_function(|_, proc: AnyUserData| {
            let proc = proc.borrow::<ProcHandle>()?;
            let mut state = proc.host.state.borrow_mut();
            let line = state
                .procs
                .get_mut(&proc.id)
                .and_then(|p| p.lines.pop_front());
            Ok(line.map_or((None, None), |(text, stream)| (Some(text), Some(stream))))
        })?,
    )?;
    let coroutine: Table = lua.globals().get("coroutine")?;
    let yielding: Function = coroutine.get("yield")?;
    let error: Function = lua.globals().get("error")?;
    let (wait, read_line, sleep): (Function, Function, Function) = lua
        .load(PRELUDE)
        .set_name("=moosub")
        .call((native, yielding, error))?;
    let host = Rc::new(Host {
        id,
        state: RefCell::new(State::default()),
        waiting: Waiting {
            wait,
            read_line,
            sleep,
        },
    });
    lua.set_app_data(Rc::clone(&host));
    HOSTS.with_borrow_mut(|hosts| hosts.insert(id, lua.weak()));
    Ok(host)
}

impl Host {
    /// Lets the functions here start work, while a command runs.
    pub(crate) fn enter(&self, poster: Poster, document: Option<u64>) {
        let mut state = self.state.borrow_mut();
        state.poster = Some(poster);
        state.document = document;
    }

    /// The command ended: nothing starts work until the next one.
    pub(crate) fn leave(&self) {
        let mut state = self.state.borrow_mut();
        state.poster = None;
        state.document = None;
    }

    fn post(&self, poster: &Poster, event: Event) {
        post(self.id, poster, event);
    }
}

fn post(host: u64, poster: &Poster, event: Event) {
    poster.post(move |core| deliver(host, event, core));
}

fn runtime(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

fn poster_of(host: &Host, what: &str) -> mlua::Result<(Poster, Option<u64>)> {
    let state = host.state.borrow();
    state
        .poster
        .clone()
        .map(|poster| (poster, state.document))
        .ok_or_else(|| runtime(format!("{what}: only a command can start it")))
}

fn start_job(lua: &Lua, spec: &Table) -> mlua::Result<JobHandle> {
    let host = host(lua)?;
    let (poster, document) = poster_of(&host, "moosub.job")?;
    let name: String = spec.get("name")?;
    let work: Function = spec.get("work")?;
    let apply: Option<Function> = spec.get("apply")?;
    if apply.is_some() && document.is_none() {
        return Err(runtime("moosub.job: apply needs an open document"));
    }
    let thread = lua.create_thread(work)?;
    let id = {
        let mut state = host.state.borrow_mut();
        if state.jobs.values().any(|job| job.name == name) {
            return Err(runtime(format!("moosub.job: {name} is already running")));
        }
        state.next += 1;
        let id = state.next;
        let progress = poster.progress.start(&name);
        let kept = poster.clone();
        state.jobs.insert(
            id,
            JobState {
                name,
                thread,
                apply,
                document,
                progress,
                poster: kept,
                cancelled: false,
                waiting: Wait::Running,
                procs: Vec::new(),
            },
        );
        id
    };
    host.post(&poster, Event::Start(id));
    Ok(JobHandle { host, id })
}

/// Marks the job cancelled and kills its processes; the job learns of it
/// from a posted event.
fn stop_job(host: &Host, id: u64) -> bool {
    let poster = {
        let mut state = host.state.borrow_mut();
        let Some(job) = state.jobs.get_mut(&id) else {
            return false;
        };
        job.cancelled = true;
        let poster = job.poster.clone();
        let procs = job.procs.clone();
        for proc in procs {
            if let Some(proc) = state.procs.get(&proc) {
                proc.kill.store(true, Ordering::Relaxed);
            }
        }
        poster
    };
    host.post(&poster, Event::Stop(id));
    true
}

fn stop_named(lua: &Lua, name: &str) -> bool {
    let Ok(host) = host(lua) else {
        return false;
    };
    let id = {
        let state = host.state.borrow();
        state
            .jobs
            .iter()
            .find(|(_, job)| job.name == name)
            .map(|(id, _)| *id)
    };
    id.is_some_and(|id| stop_job(&host, id))
}

/// A job, as Lua holds it.
struct JobHandle {
    host: Rc<Host>,
    id: u64,
}

impl UserData for JobHandle {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("sleep", |_, this| Ok(this.host.waiting.sleep.clone()));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "progress",
            |_, this, (fraction, label): (Option<f64>, Option<String>)| {
                let state = this.host.state.borrow();
                if let Some(job) = state.jobs.get(&this.id) {
                    job.progress.update(fraction, label.as_deref());
                }
                Ok(())
            },
        );
        methods.add_method("stop", |_, this, ()| {
            stop_job(&this.host, this.id);
            Ok(())
        });
        methods.add_method("running", |_, this, ()| {
            Ok(this.host.state.borrow().jobs.contains_key(&this.id))
        });
    }
}

/// A process, as Lua holds it.
struct ProcHandle {
    host: Rc<Host>,
    id: u64,
}

impl ProcHandle {
    fn exit_code(&self) -> Option<i32> {
        let state = self.host.state.borrow();
        state.procs.get(&self.id).and_then(|proc| proc.exit)
    }
}

impl Drop for ProcHandle {
    fn drop(&mut self) {
        // A garbage collection can come while the state is borrowed: the
        // entry then waits for the process to end.
        if let Ok(mut state) = self.host.state.try_borrow_mut()
            && let Some(proc) = state.procs.get_mut(&self.id)
        {
            proc.forgotten = true;
            if proc.exit.is_some() {
                state.procs.remove(&self.id);
            }
        }
    }
}

impl UserData for ProcHandle {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("wait", |_, this| Ok(this.host.waiting.wait.clone()));
        fields.add_field_method_get("read_line", |_, this| {
            Ok(this.host.waiting.read_line.clone())
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("write", |_, this, text: mlua::String| {
            let mut state = this.host.state.borrow_mut();
            let stdin = state
                .procs
                .get_mut(&this.id)
                .and_then(|proc| proc.stdin.as_mut())
                .ok_or_else(|| runtime("proc:write: its input is closed"))?;
            stdin
                .write_all(&text.as_bytes())
                .and_then(|()| stdin.flush())
                .map_err(|e| runtime(format!("proc:write: {e}")))
        });
        methods.add_method("close_stdin", |_, this, ()| {
            if let Some(proc) = this.host.state.borrow_mut().procs.get_mut(&this.id) {
                proc.stdin = None;
            }
            Ok(())
        });
        methods.add_method("kill", |_, this, ()| {
            if let Some(proc) = this.host.state.borrow().procs.get(&this.id) {
                proc.kill.store(true, Ordering::Relaxed);
            }
            Ok(())
        });
        methods.add_method("pid", |_, this, ()| {
            let state = this.host.state.borrow();
            Ok(state.procs.get(&this.id).map_or(0, |proc| proc.pid))
        });
        methods.add_method("exit_code", |_, this, ()| Ok(this.exit_code()));
    }
}

fn spawn_process(lua: &Lua, spec: &Table) -> mlua::Result<ProcHandle> {
    let host = host(lua)?;
    let (poster, _) = poster_of(&host, "moosub.spawn")?;
    let argv: Vec<String> = spec.get("argv")?;
    let Some((program, arguments)) = argv.split_first() else {
        return Err(runtime("moosub.spawn: argv is empty"));
    };
    let stdin: Value = spec.get("stdin")?;
    let cwd: Option<String> = spec.get("cwd")?;
    let label: Option<String> = spec.get("label")?;
    let on_line: Option<Function> = spec.get("on_line")?;
    let on_exit: Option<Function> = spec.get("on_exit")?;
    let (text, keep_open) = match &stdin {
        Value::Nil | Value::Boolean(false) => (None, false),
        Value::Boolean(true) => (None, true),
        Value::String(text) => (Some(text.as_bytes().to_vec()), false),
        _ => return Err(runtime("moosub.spawn: stdin is a string or boolean")),
    };
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(if text.is_some() || keep_open {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command
        .spawn()
        .map_err(|e| runtime(format!("moosub.spawn: {program}: {e}")))?;
    let mut input = child.stdin.take();
    if let Some(text) = text
        && let Some(mut pipe) = input.take()
    {
        // A long text can fill the pipe before the process reads it.
        thread::spawn(move || {
            let _ = pipe.write_all(&text);
        });
    }
    let kill = Arc::new(AtomicBool::new(false));
    let (id, host_id) = {
        let mut state = host.state.borrow_mut();
        state.next += 1;
        let id = state.next;
        let job = state.current;
        let progress = job
            .is_none()
            .then(|| poster.progress.start(label.as_deref().unwrap_or(program)));
        if let Some(job) = job.and_then(|job| state.jobs.get_mut(&job)) {
            job.procs.push(id);
        }
        state.procs.insert(
            id,
            ProcState {
                pid: child.id(),
                stdin: input,
                kill: Arc::clone(&kill),
                on_line,
                on_exit,
                lines: VecDeque::new(),
                exit: None,
                progress,
                forgotten: false,
            },
        );
        (id, host.id)
    };
    let readers = [
        child
            .stdout
            .take()
            .map(|pipe| read_lines(host_id, id, "out", pipe, poster.clone())),
        child
            .stderr
            .take()
            .map(|pipe| read_lines(host_id, id, "err", pipe, poster.clone())),
    ];
    watch(child, kill, readers, (host_id, id), poster);
    Ok(ProcHandle { host, id })
}

/// Waits for the process on its own thread, kills it when asked, and
/// posts its end once its output was read.
fn watch(
    mut child: Child,
    kill: Arc<AtomicBool>,
    readers: [Option<thread::JoinHandle<()>>; 2],
    (host_id, id): (u64, u64),
    poster: Poster,
) {
    thread::spawn(move || {
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) => {
                    if kill.load(Ordering::Relaxed) {
                        let _ = child.kill();
                    }
                    thread::sleep(WAIT_POLL);
                }
                Err(_) => break -1,
            }
        };
        let until = Instant::now() + OUTPUT_GRACE;
        for reader in readers.into_iter().flatten() {
            while !reader.is_finished() && Instant::now() < until {
                thread::sleep(Duration::from_millis(2));
            }
        }
        post(host_id, &poster, Event::Exit { proc: id, code });
    });
}

fn read_lines(
    host: u64,
    proc: u64,
    stream: &'static str,
    pipe: impl Read + Send + 'static,
    poster: Poster,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        for line in BufReader::new(pipe).split(b'\n') {
            let Ok(mut bytes) = line else {
                break;
            };
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
            let text = String::from_utf8_lossy(&bytes).into_owned();
            post(host, &poster, Event::Line { proc, stream, text });
        }
    })
}

/// Runs an event on the editor's thread, where what it runs can start
/// more work (but applies to no document).
fn deliver(host_id: u64, event: Event, core: &mut Core) -> CommandResult {
    let lua = HOSTS.with_borrow(|hosts| hosts.get(&host_id).and_then(WeakLua::try_upgrade));
    let Some(lua) = lua else {
        return Ok(());
    };
    let host = host(&lua).map_err(|e| CommandError::Failed(e.to_string()))?;
    host.enter(core.editor.services.jobs.poster(), None);
    let result = deliver_to(&lua, &host, event, core);
    host.leave();
    result
}

fn deliver_to(lua: &Lua, host: &Rc<Host>, event: Event, core: &mut Core) -> CommandResult {
    let (lua, host) = (lua, host);
    match event {
        Event::Start(job) => resume(lua, host, core, job, None),
        Event::Timer(job) => {
            let sleeping = host
                .state
                .borrow()
                .jobs
                .get(&job)
                .is_some_and(|job| job.waiting == Wait::Sleep && !job.cancelled);
            if sleeping {
                resume(lua, host, core, job, Some(Value::Nil))
            } else {
                Ok(())
            }
        }
        Event::Stop(job) => {
            let waiting = host
                .state
                .borrow()
                .jobs
                .get(&job)
                .is_some_and(|job| job.waiting != Wait::Running);
            if waiting {
                resume(lua, host, core, job, Some(Value::Nil))
            } else {
                Ok(())
            }
        }
        Event::Line { proc, stream, text } => {
            let (callback, waiter) = {
                let mut state = host.state.borrow_mut();
                let Some(entry) = state.procs.get_mut(&proc) else {
                    return Ok(());
                };
                if let Some(callback) = entry.on_line.clone() {
                    (Some(callback), None)
                } else {
                    entry.lines.push_back((text.clone(), stream));
                    (None, waiter_of(&state, Wait::Line(proc)))
                }
            };
            if let Some(callback) = callback {
                return callback
                    .call::<()>((text, stream))
                    .map_err(|e| CommandError::Failed(failure(&e)));
            }
            match waiter {
                Some(job) => resume(lua, host, core, job, Some(Value::Nil)),
                None => Ok(()),
            }
        }
        Event::Exit { proc, code } => {
            let (callback, waiter) = {
                let mut state = host.state.borrow_mut();
                let waiter =
                    waiter_of(&state, Wait::Proc(proc)).or(waiter_of(&state, Wait::Line(proc)));
                let Some(entry) = state.procs.get_mut(&proc) else {
                    return Ok(());
                };
                entry.exit = Some(code);
                entry.stdin = None;
                entry.progress = None;
                entry.on_line = None;
                let callback = entry.on_exit.take();
                if entry.forgotten {
                    state.procs.remove(&proc);
                }
                (callback, waiter)
            };
            let called = callback.map_or(Ok(()), |callback| {
                callback
                    .call::<()>(code)
                    .map_err(|e| CommandError::Failed(failure(&e)))
            });
            let resumed = match waiter {
                Some(job) => resume(lua, host, core, job, Some(Value::Integer(code.into()))),
                None => Ok(()),
            };
            called.and(resumed)
        }
    }
}

fn waiter_of(state: &State, waiting: Wait) -> Option<u64> {
    state
        .jobs
        .iter()
        .find(|(_, job)| job.waiting == waiting)
        .map(|(id, _)| *id)
}

/// Runs the job's `work` until it waits again or ends; `input` is what
/// the wait it was in returns, or `None` to start it.
fn resume(
    lua: &Lua,
    host: &Rc<Host>,
    core: &mut Core,
    id: u64,
    input: Option<Value>,
) -> CommandResult {
    let mut input = input;
    loop {
        let (thread, cancelled) = {
            let mut state = host.state.borrow_mut();
            let Some(job) = state.jobs.get_mut(&id) else {
                return Ok(());
            };
            job.waiting = Wait::Running;
            let thread = job.thread.clone();
            let cancelled = job.cancelled;
            state.current = Some(id);
            (thread, cancelled)
        };
        let arguments = match (cancelled, input.take()) {
            (true, _) => (Value::Nil, "stopped").into_lua_multi(lua),
            (false, Some(value)) => (value, Value::Nil).into_lua_multi(lua),
            (false, None) => JobHandle {
                host: Rc::clone(host),
                id,
            }
            .into_lua_multi(lua),
        };
        let result = arguments.and_then(|arguments| thread.resume::<MultiValue>(arguments));
        host.state.borrow_mut().current = None;
        let values = match result {
            Ok(values) if thread.status() == ThreadStatus::Resumable => values,
            Ok(values) => {
                let result = values.into_iter().next().unwrap_or(Value::Nil);
                return finish(lua, host, core, id, Ok(result));
            }
            Err(error) => return finish(lua, host, core, id, Err(error)),
        };
        let asked = FromLuaMulti::from_lua_multi(values, lua);
        let (kind, argument): (String, Value) = match asked {
            Ok(asked) => asked,
            Err(error) => return finish(lua, host, core, id, Err(error)),
        };
        let waiting = match (kind.as_str(), argument) {
            ("wait", Value::Integer(proc)) => u64::try_from(proc).ok().map(Wait::Proc),
            ("line", Value::Integer(proc)) => u64::try_from(proc).ok().map(Wait::Line),
            ("sleep", seconds) => sleep_seconds(&seconds).map(|seconds| {
                let poster = core.editor.services.jobs.poster();
                let host_id = host.id;
                thread::spawn(move || {
                    thread::sleep(seconds);
                    post(host_id, &poster, Event::Timer(id));
                });
                Wait::Sleep
            }),
            _ => None,
        };
        let Some(waiting) = waiting else {
            let error = runtime("a job can only wait for a process, a line or a timer");
            return finish(lua, host, core, id, Err(error));
        };
        let cancelled = {
            let mut state = host.state.borrow_mut();
            let Some(job) = state.jobs.get_mut(&id) else {
                return Ok(());
            };
            job.waiting = waiting;
            job.cancelled
        };
        if !cancelled {
            return Ok(());
        }
    }
}

fn sleep_seconds(value: &Value) -> Option<Duration> {
    let seconds = match value {
        Value::Integer(n) => f64::from(i32::try_from(*n).ok()?),
        Value::Number(n) => *n,
        _ => return None,
    };
    (seconds.is_finite() && seconds >= 0.0).then(|| Duration::from_secs_f64(seconds.min(86_400.0)))
}

/// The job's `work` returned or raised: applies its result, or says why not.
fn finish(
    lua: &Lua,
    host: &Rc<Host>,
    core: &mut Core,
    id: u64,
    result: mlua::Result<Value>,
) -> CommandResult {
    let Some(job) = host.state.borrow_mut().jobs.remove(&id) else {
        return Ok(());
    };
    let name = &job.name;
    let outcome = match result {
        Err(error) => {
            let state = host.state.borrow();
            for proc in job.procs.iter().filter_map(|proc| state.procs.get(proc)) {
                proc.kill.store(true, Ordering::Relaxed);
            }
            if job.cancelled {
                Err(format!("{name}: stopped"))
            } else {
                Err(format!("{name}: {}", failure(&error)))
            }
        }
        Ok(_) if job.cancelled => Err(format!("{name}: stopped")),
        Ok(result) => Ok(result),
    };
    let result = outcome.map_err(CommandError::Failed)?;
    let (Some(apply), Some(document)) = (job.apply.as_ref(), job.document) else {
        return Ok(());
    };
    edit_document(core, document, |cx: &mut Cx<'_>| {
        call_with_cx(lua, cx, apply, result)
    })
    .map_err(|error| match error {
        CommandError::NoDocument => {
            CommandError::Failed(format!("{name}: its document was closed"))
        }
        other => other,
    })
}
