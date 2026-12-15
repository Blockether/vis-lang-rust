//! The managed Rust REPL this extension owns.
//!
//! The driver is this same binary: `<exe> driver`. The REPL starts it through the
//! shell service in the project directory, keeps its stdin open and talks to it
//! over the rendezvous directory the host grants the worker. The driver holds the
//! compiler and the state; this module holds the dialogue, the lifetimes and the
//! isolation.
//!
//! # Isolation
//!
//! One REPL per project directory **per Vis session**. Two agents in the same
//! directory get two REPLs, and the calls of one agent keep its state. Nothing is
//! shared between them: the rendezvous directory and the driver's own scratch are
//! new on every start, and every answer id carries this worker's process id, so a
//! reply left by another worker is never taken for ours. A worker never attaches
//! to a REPL it did not start.
//!
//! # Protocol
//!
//! One JSON request per line on stdin. Every answer replaces `answer.json` in
//! `VIS_LANG_RENDEZVOUS` atomically, so a reader never sees half a reply. An
//! answer carries the `id` of its request.
//!
//! Requests:
//! - `{"op":"ping","id":"<id>"}` answers `{"ok":true,"pong":true,...}` once ready.
//! - `{"code":"<source>","id":"<id>"}` answers `ok`, `value` (the printed value of
//!   the last expression), `out` and `err` (what the code printed), `exc` (the
//!   compile or runtime error, empty when the code ran) and `syntax`
//!   (`{line,column,message}` when the code does not parse, else null). `ok` is
//!   false only when the code was not evaluated.
//! - a bare `!` line interrupts the code that runs now.
//!
//! The driver reads `VIS_LANG_RENDEZVOUS` (where answers go), `EVCXR_TMPDIR`
//! (a directory of its own, never shared with another REPL) and
//! `VIS_LANG_IDLE_S` (seconds without a request; 0 never ends it).

use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use vis_extension::{CallContext, Error, services::ShellHandle};
use vis_lang::{ReplResult, ReplSession};

use crate::errors;

/// The subcommand that makes this binary the driver.
const DRIVER_ARG: &str = "driver";
/// What an eval that meets a running one is told.
pub const BUSY: &str = "The REPL is busy: code from an earlier eval still runs in it.";
/// Seconds without a request after which the REPL ends itself; 0 never ends it.
pub const DEFAULT_IDLE_S: u64 = 900;
/// Longest a start waits for the driver's first ping: the first eval compiles
/// the project's dependencies.
const STARTUP_LIMIT: Duration = Duration::from_secs(600);
/// Back off while Cargo compiles dependencies.
const SLOW_POLL: Duration = Duration::from_millis(100);
/// How long interrupted code may take to stop before the REPL counts as busy.
const INTERRUPT_GRACE: Duration = Duration::from_secs(2);
/// How long a ping may take when only the status is asked for.
const STATUS_LIMIT: Duration = Duration::from_secs(1);
/// How many of the child's last log lines a failed start hands back.
const STDERR_TAIL_LINES: usize = 40;
/// Files that name a Rust project. The nearest one above the start wins.
const PROJECT_MARKERS: [&str; 3] = ["Cargo.toml", "rust-toolchain.toml", ".git"];

/// One driver, its directory and the dialogue with it.
struct Session {
    answer: PathBuf,
    handle: Option<ShellHandle>,
    /// Project directory the driver runs in.
    cwd: PathBuf,
    /// The Vis session that owns this REPL: another agent gets another one.
    owner: String,
    cmd: Vec<String>,
    /// Every answer id carries a prefix of this REPL, so a reply that an earlier
    /// worker's call left behind is never taken for ours.
    prefix: String,
    ids: u64,
    /// True while code that ignored an interrupt can still hold the driver.
    stuck: bool,
    warming: bool,
}

thread_local! {
    static SESSIONS: RefCell<BTreeMap<String, Session>> = const { RefCell::new(BTreeMap::new()) };
}

/// The Vis session that calls, which scopes every REPL.
///
/// # Errors
/// The host names no calling session.
async fn owner_of(cx: &CallContext) -> Result<String, Error> {
    let caller: Value = cx.host_call("caller", ()).await?;
    caller
        .get("session_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| errors::failed("the host gave no calling session"))
}

/// The nearest project above `dir`.
fn project_dir(dir: &Path) -> PathBuf {
    let mut at = Some(dir);
    while let Some(path) = at {
        if PROJECT_MARKERS.iter().any(|name| path.join(name).exists()) {
            return path.to_path_buf();
        }
        at = path.parent();
    }
    dir.to_path_buf()
}

/// The calling session and the project directory of `cwd`.
async fn directories(cx: &CallContext, cwd: &str) -> Result<(String, PathBuf), Error> {
    let root = cx
        .session_root()
        .await?
        .ok_or_else(|| errors::failed("the session has no working directory"))?;
    let named = Path::new(cwd.trim());
    let dir = if named.is_absolute() {
        named.to_path_buf()
    } else {
        root.join(named)
    };
    let dir = dir.canonicalize()?;
    let owner = owner_of(cx).await?;
    Ok((owner, project_dir(&dir)))
}

/// The id of the REPL of `dir` in the session `owner`.
#[must_use]
pub fn id_of(owner: &str, dir: &Path) -> String {
    // FNV-1a over the session and the path: short, stable, and no dependency.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let path = dir.to_string_lossy();
    for byte in owner.as_bytes().iter().chain(path.as_bytes()) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    let digest: String = format!("{hash:016x}").chars().take(12).collect();
    format!("vis-lang-rust-{digest}")
}

/// `path` with the home directory written as `~`.
#[must_use]
pub fn abbreviate_home(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    match std::env::var_os("HOME") {
        Some(home) => {
            let home = home.to_string_lossy().into_owned();
            text.strip_prefix(&home)
                .map_or(text.clone(), |rest| format!("~{rest}"))
        }
        None => text,
    }
}

/// The directory that holds the driver's answers and its scratch.
///
/// # Errors
/// The directory cannot be created, or the session has no scratch.
async fn rendezvous(cx: &CallContext, id: &str) -> Result<PathBuf, Error> {
    let env: BTreeMap<String, String> = cx.host_call("hook-env", ()).await?;
    let scratch = env
        .get("VIS_SESSION_TMPDIR")
        .ok_or_else(|| errors::failed("Missing session scratch"))?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let place = Path::new(scratch).join(format!("{id}-{}-{nonce}", std::process::id()));
    std::fs::create_dir_all(place.join("scratch"))?;
    Ok(place)
}

/// The `ping` request body.
fn ping(id: &str) -> Value {
    json!({"op": "ping", "id": id})
}

/// Only accept the atomic reply for this request, not the last eval's.
fn answer(path: &Path, wanted: &str) -> Option<Value> {
    let value: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (value["id"] == wanted).then_some(value)
}

/// The last `count` non-empty lines of `text`.
#[must_use]
pub fn tail_lines(text: &str, count: usize) -> Vec<String> {
    let mut lines: Vec<String> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect();
    let start = lines.len().saturating_sub(count);
    lines.split_off(start)
}

impl Session {
    fn next_id(&mut self) -> String {
        self.ids += 1;
        format!("{}-{}", self.prefix, self.ids)
    }

    /// Whether the child still runs, by the last status the host gave.
    fn is_alive(&mut self, cx: &CallContext) -> bool {
        let Some(handle) = self.handle.take() else {
            return false;
        };
        let task = handle.attach(cx);
        let is_running = task.is_running();
        self.handle = Some(task.detach());
        is_running
    }

    /// Send one request and wait for the answer that carries its id.
    ///
    /// Returns `None` when `limit` passes, and an error when the child is gone.
    async fn talk(
        &mut self,
        cx: &CallContext,
        request: Value,
        limit: Duration,
    ) -> Result<Option<Value>, Error> {
        let wanted = request
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let Some(handle) = self.handle.take() else {
            return Err(gone());
        };
        let mut task = handle.attach(cx);
        let line = serde_json::to_string(&request).unwrap_or_default();
        if let Err(error) = task.send(format!("{line}\n"), false).await {
            self.handle = Some(task.detach());
            return Err(error);
        }
        let started = Instant::now();
        loop {
            if let Some(reply) = answer(&self.answer, &wanted) {
                self.handle = Some(task.detach());
                return Ok(Some(reply));
            }
            let elapsed = started.elapsed();
            if elapsed >= limit {
                self.handle = Some(task.detach());
                return Ok(None);
            }
            let delay = if elapsed < Duration::from_millis(25) {
                Duration::from_millis(2)
            } else if elapsed < Duration::from_secs(1) {
                Duration::from_millis(20)
            } else {
                SLOW_POLL
            };
            let step = (limit - elapsed).min(delay);
            if let Err(error) = task.wait(Some(step)).await {
                self.handle = Some(task.detach());
                return Err(error);
            }
            if !task.is_running() {
                let text = task.logs().await.unwrap_or_default();
                self.handle = Some(task.detach());
                return Err(closed(&text));
            }
        }
    }

    /// Ask the driver to stop the code that runs now.
    async fn interrupt(&mut self, cx: &CallContext) -> bool {
        let Some(handle) = self.handle.take() else {
            return false;
        };
        let task = handle.attach(cx);
        let sent = task.send("!\n", false).await.is_ok();
        self.handle = Some(task.detach());
        sent
    }
}

/// The error for a child that ended while a request was in flight.
fn closed(text: &str) -> Error {
    let said = tail_lines(text, STDERR_TAIL_LINES);
    errors::failed(format!(
        "Rust REPL closed the connection; start it again with rs.repl_start().{}",
        if said.is_empty() {
            String::new()
        } else {
            format!("\n{}", said.join("\n"))
        }
    ))
}

fn gone() -> Error {
    errors::failed("The Rust REPL is not running; start it with rs.repl_start().")
}

/// A `repl` answer as a session, its detail in plain words.
fn session_of(session: &Session, is_running: bool, happened: &str) -> ReplSession {
    let mut detail = vec![happened.to_owned()];
    if session.stuck {
        detail.push("busy".into());
    }
    ReplSession {
        language: "rust".into(),
        id: id_of(&session.owner, &session.cwd),
        directory: abbreviate_home(&session.cwd),
        command: session.cmd.clone(),
        is_running,
        detail: detail.join(" · "),
    }
}

/// Start the project's driver, or keep the live one.
///
/// # Errors
/// This binary cannot be found, or the driver failed to come up.
pub async fn start(cx: &CallContext, cwd: &str, background: bool) -> Result<ReplSession, Error> {
    let (owner, dir) = directories(cx, cwd).await?;
    let id = id_of(&owner, &dir);
    let mut existing = SESSIONS.with(|sessions| sessions.borrow_mut().remove(&id));
    if existing.as_mut().is_some_and(|s| !s.is_alive(cx)) {
        existing = None;
    }
    let mut session = match existing {
        Some(session) => session,
        _ => launch(cx, owner, dir, background).await?,
    };
    if !background && session.warming {
        await_startup(cx, &mut session).await?;
    }
    let detail = if session.warming {
        "warming"
    } else {
        "running"
    };
    let result = session_of(&session, true, detail);
    SESSIONS.with(|sessions| sessions.borrow_mut().insert(id, session));
    Ok(result)
}

async fn launch(
    cx: &CallContext,
    owner: String,
    dir: PathBuf,
    preheat: bool,
) -> Result<Session, Error> {
    let id = id_of(&owner, &dir);
    let place = rendezvous(cx, &id).await?;
    let exe = std::env::current_exe().map_err(|error| {
        errors::failed(format!(
            "this extension cannot find its own binary: {error}"
        ))
    })?;
    let exe = exe.to_string_lossy().into_owned();
    let scratch = place.join("scratch").to_string_lossy().into_owned();
    let limit = idle_limit();
    #[cfg(windows)]
    let shell = cx.powershell("&");
    #[cfg(not(windows))]
    let shell = cx.bash("exec");
    let started = shell
        .arg(exe.clone())
        .arg(DRIVER_ARG)
        .cwd(dir.to_string_lossy())
        .env("VIS_LANG_RENDEZVOUS", place.to_string_lossy())
        .env("EVCXR_TMPDIR", scratch)
        .env("CARGO_BUILD_JOBS", "2")
        .env("VIS_RS_PREHEAT", if preheat { "1" } else { "0" })
        .env("VIS_LANG_IDLE_S", limit.to_string())
        .stdin_open(true)
        .wait(Some(Duration::ZERO))
        .await?;
    Ok(Session {
        answer: place.join("answer.json"),
        handle: Some(started.detach()),
        cwd: dir.clone(),
        owner,
        cmd: vec![exe, DRIVER_ARG.to_owned()],
        prefix: format!("{:x}", std::process::id()),
        ids: 0,
        stuck: false,
        warming: true,
    })
}

/// How long the REPL may stay idle.
fn idle_limit() -> u64 {
    std::env::var("VIS_LANG_IDLE_S")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .map_or(DEFAULT_IDLE_S, |value| value.max(0.0) as u64)
}

/// Wait for the driver's answer to its startup ping.
async fn await_startup(cx: &CallContext, session: &mut Session) -> Result<(), Error> {
    let wanted = session.next_id();
    if session
        .talk(cx, ping(&wanted), STARTUP_LIMIT)
        .await?
        .is_none()
    {
        if let Some(handle) = session.handle.take() {
            handle.attach(cx).cancel().await?;
        }
        return Err(errors::failed("Rust REPL startup timed out"));
    }
    session.warming = false;
    Ok(())
}

/// A directory without a live REPL.
fn idle_session(owner: &str, dir: &Path, detail: &str) -> ReplSession {
    ReplSession {
        language: "rust".into(),
        id: id_of(owner, dir),
        directory: abbreviate_home(dir),
        command: Vec::new(),
        is_running: false,
        detail: detail.into(),
    }
}

/// Whether this project has a live driver, and what launched it.
///
/// # Errors
/// The host refused a step.
pub async fn status(cx: &CallContext, cwd: &str) -> Result<ReplSession, Error> {
    let (owner, dir) = directories(cx, cwd).await?;
    let id = id_of(&owner, &dir);
    let found = SESSIONS.with(|sessions| sessions.borrow_mut().remove(&id));
    let Some(mut session) = found else {
        return Ok(idle_session(&owner, &dir, "not running"));
    };
    let wanted = session.next_id();
    let limit = if session.warming {
        Duration::from_millis(25)
    } else {
        STATUS_LIMIT
    };
    let pong = session.talk(cx, ping(&wanted), limit).await;
    let detail = match pong {
        Ok(Some(_)) => {
            session.stuck = false;
            session.warming = false;
            "running"
        }
        Ok(None) if session.warming => "warming",
        Ok(None) => {
            session.stuck = true;
            BUSY
        }
        Err(error) if session.is_alive(cx) => {
            SESSIONS.with(|sessions| sessions.borrow_mut().insert(id, session));
            return Err(error);
        }
        Err(_) => return Ok(session_of(&session, false, "not running")),
    };
    let answer = session_of(&session, true, detail);
    SESSIONS.with(|sessions| sessions.borrow_mut().insert(id, session));
    Ok(answer)
}

/// Stop this project's driver. Safe when none is running.
///
/// # Errors
/// The host refused the stop.
pub async fn stop(cx: &CallContext, cwd: &str) -> Result<ReplSession, Error> {
    let (owner, dir) = directories(cx, cwd).await?;
    let id = id_of(&owner, &dir);
    let found = SESSIONS.with(|sessions| sessions.borrow_mut().remove(&id));
    let Some(session) = found else {
        return Ok(idle_session(&owner, &dir, "not running"));
    };
    let answer = session_of(&session, false, "stopped");
    if let Some(handle) = session.handle {
        let mut task = handle.attach(cx);
        task.cancel().await?;
    }
    Ok(answer)
}

/// Evaluate `code` in the live driver, keeping its state between calls.
///
/// # Errors
/// The driver failed, the eval passed `timeout_ms`, or the host
/// refused a step.
pub async fn eval(
    cx: &CallContext,
    cwd: &str,
    code: &str,
    timeout_ms: u64,
) -> Result<ReplResult, Error> {
    let (owner, dir) = directories(cx, cwd).await?;
    let id = id_of(&owner, &dir);
    let existing = SESSIONS.with(|sessions| sessions.borrow_mut().remove(&id));
    let mut session = match existing {
        Some(session) => session,
        None => launch(cx, owner, dir, false).await?,
    };
    if session.warming {
        await_startup(cx, &mut session).await?;
    }
    if !session.is_alive(cx) {
        return Err(gone());
    }
    if session.stuck {
        SESSIONS.with(|sessions| sessions.borrow_mut().insert(id, session));
        return Err(errors::failed(BUSY));
    }
    let wanted = session.next_id();
    let request = json!({"code": code, "id": wanted});
    let began = Instant::now();
    let limit = Duration::from_millis(timeout_ms.max(1));
    let answer = match session.talk(cx, request, limit).await {
        Ok(Some(answer)) => answer,
        Ok(None) => {
            let said = format!("Rust eval timed out after {timeout_ms}ms");
            let stopped = session.interrupt(cx).await;
            let pong = if stopped {
                let id = session.next_id();
                session
                    .talk(cx, ping(&id), INTERRUPT_GRACE)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            if pong.is_some() {
                session.stuck = false;
                let answer = result_of(
                    &session,
                    &json!({"exc": format!("{said}. The REPL answers again. Interrupting Rust may discard earlier bindings.")}),
                    code,
                    began,
                );
                SESSIONS.with(|sessions| sessions.borrow_mut().insert(id, session));
                return Ok(answer);
            }
            session.stuck = true;
            let answer = result_of(
                &session,
                &json!({"exc": format!("{said}, and the code did not stop. It can wait in a blocking call. The REPL is busy until the code ends. Call rs.repl_stop() to end it, and lose its state.")}),
                code,
                began,
            );
            SESSIONS.with(|sessions| sessions.borrow_mut().insert(id, session));
            return Ok(answer);
        }
        Err(error) => return Err(error),
    };
    let answer = result_of(&session, &answer, code, began);
    SESSIONS.with(|sessions| sessions.borrow_mut().insert(id, session));
    Ok(answer)
}

/// One driver answer as a `ReplResult`. Keep the code that ran.
fn result_of(session: &Session, answer: &Value, code: &str, began: Instant) -> ReplResult {
    let text = |key: &str| {
        answer
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let syntax = answer.get("syntax").cloned().unwrap_or(Value::Null);
    let said = syntax
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut error = if syntax.is_null() {
        text("exc")
    } else {
        format!(
            "{}:{}: {said}. The code was not evaluated.\n{}",
            syntax.get("line").and_then(Value::as_u64).unwrap_or(0),
            syntax.get("column").and_then(Value::as_u64).unwrap_or(0),
            text("exc")
        )
    };
    if syntax.is_null() && error.is_empty() && !answer["ok"].as_bool().unwrap_or(true) {
        error = "the driver did not evaluate the code".into();
    }
    ReplResult {
        language: "rust".into(),
        id: id_of(&session.owner, &session.cwd),
        value: text("value"),
        output: format!("{}{}", text("out"), text("err")),
        error,
        duration_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
        is_running: true,
        code: code.to_owned(),
        repairs: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repl_belongs_to_one_session_and_one_project() {
        let one = Path::new("/p/app");
        assert_eq!(id_of("s1", one), id_of("s1", Path::new("/p/app")));
        assert_ne!(id_of("s1", one), id_of("s1", Path::new("/p/other")));
        assert_ne!(id_of("s1", one), id_of("s2", one));
        assert!(id_of("s1", one).starts_with("vis-lang-rust-"));
    }

    #[test]
    fn empty_lines_come_off_a_tail() {
        assert_eq!(tail_lines("a\n\n b \n", 1), [" b "]);
    }

    #[test]
    fn the_nearest_project_above_a_directory_owns_the_repl() {
        let place = std::env::temp_dir().join(format!("vis-lang-rust-{}", std::process::id()));
        let deeper = place.join("crates/inner/src");
        std::fs::create_dir_all(&deeper).unwrap();
        std::fs::write(place.join("Cargo.toml"), "[workspace]").unwrap();
        assert_eq!(project_dir(&deeper), place);
        let mine = place.join("crates/inner");
        std::fs::write(mine.join("Cargo.toml"), "[package]").unwrap();
        assert_eq!(project_dir(&deeper), mine);
        std::fs::remove_dir_all(&place).ok();
    }

    #[test]
    fn an_answer_of_another_request_is_not_ours() {
        let place =
            std::env::temp_dir().join(format!("vis-lang-rust-answer-{}", std::process::id()));
        std::fs::create_dir_all(&place).unwrap();
        let path = place.join("answer.json");
        std::fs::write(&path, r#"{"id":"a-1","value":"1"}"#).unwrap();
        assert!(answer(&path, "a-1").is_some());
        assert!(answer(&path, "a-2").is_none());
        std::fs::remove_dir_all(&place).ok();
    }

    #[test]
    fn a_ping_carries_the_id_that_its_answer_must_echo() {
        assert_eq!(ping("w-7"), json!({"op": "ping", "id": "w-7"}));
    }
}
