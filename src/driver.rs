//! The eval server this extension keeps in an evcxr driver process.
//!
//! One JSON request per line comes in on stdin and each answer replaces
//! `answer.json` atomically, the protocol of `vis-lang-python`'s driver:
//! `{"op": "ping"}` answers `{"ok": true, "pong": true}`, any other request runs
//! its `code` and answers with `ok`, `out`, `err`, `value`, `type`, `exc` and
//! `syntax`, plus the `id` it was asked with. A line holding only `!` stops the
//! eval that runs now.
//!
//! evcxr compiles what it is given and keeps the code loaded, so bindings live
//! between evaluations and this is a REPL and not a series of scripts. Every
//! driver is a REPL of its own: its own build directory, its own bindings, its
//! own process. Two agents in one project never share state.

use std::{
    fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
    process::Child,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::anyhow;
use evcxr::{CommandContext, CompilationError, Error, EvalContext, EvalContextOutputs};
use serde_json::{Value, json};

/// The reply file the parent watches, inside `VIS_LANG_RENDEZVOUS`.
const ANSWER: &str = "answer.json";
/// Seconds without a request after which the REPL ends itself; 0 never ends it.
const DEFAULT_IDLE_S: u64 = 900;
/// How much of the last expression an answer carries, as the Python driver does.
const VALUE_LIMIT: usize = 8000;
/// stderr arrives on a separate reader thread.
const STDERR_GRACE: Duration = Duration::from_millis(2);

/// Serve requests until the parent closes stdin or the REPL stays idle.
///
/// # Errors
/// The rendezvous is missing or unwritable, or the compiler cannot start.
pub fn run() -> anyhow::Result<()> {
    let place = rendezvous()?;
    let answer = place.join(ANSWER);
    let shared = Arc::new(Shared::new());
    let (inbox, requests) = mpsc::channel::<Option<String>>();
    thread::spawn({
        let shared = Arc::clone(&shared);
        move || read_requests(&shared, &inbox)
    });
    let limit = idle_limit();
    if limit > 0 {
        thread::spawn({
            let shared = Arc::clone(&shared);
            move || watch_idle(&shared, limit)
        });
    }
    let mut repl = Repl::new(&shared)?;
    while let Ok(Some(line)) = requests.recv() {
        let reply = serve(&shared, &mut repl, &line);
        write_answer(&answer, &reply)
            .map_err(|error| anyhow!("the answer cannot be written: {error}"))?;
        shared.touch();
    }
    halt(&shared);
    Ok(())
}

/// What the request reader, the idle watcher and the eval loop share.
struct Shared {
    /// The clock the idle limit counts from.
    start: Instant,
    /// Milliseconds since `start` of the last request.
    last: AtomicU64,
    /// True while code runs, so a signal that arrives between evals is dropped.
    busy: AtomicBool,
    /// An interrupt arrived for the eval that runs now.
    interrupted: AtomicBool,
    /// The runtime under the evaluator, so an interrupt can stop the code it runs.
    runtime: Mutex<Option<Arc<Mutex<Child>>>>,
}

impl Shared {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            last: AtomicU64::new(0),
            busy: AtomicBool::new(false),
            interrupted: AtomicBool::new(false),
            runtime: Mutex::new(None),
        }
    }

    /// Milliseconds since the driver started.
    fn millis(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Note that a request arrived.
    fn touch(&self) {
        self.last.store(self.millis(), Ordering::SeqCst);
    }

    /// Whole seconds since the last request.
    fn idle(&self) -> u64 {
        self.millis()
            .saturating_sub(self.last.load(Ordering::SeqCst))
            / 1000
    }
}

/// The compiler-backed evaluator and the output it leaves for the answer.
struct Repl {
    context: CommandContext,
    outputs: EvalContextOutputs,
}

impl Repl {
    /// An evaluator with its own build directory, kept alive by the driver.
    fn new(shared: &Shared) -> anyhow::Result<Self> {
        let (mut evaluator, outputs) = EvalContext::new().map_err(|error| anyhow!("{error}"))?;
        // A panic costs the expression that raised it, not the bindings before it.
        evaluator.set_preserve_vars_on_panic(true);
        if std::env::var("VIS_RS_PREHEAT").as_deref() == Ok("1") {
            // Pay rust-analyzer's first binding cost before the first user request.
            evaluator
                .eval("let __vis_warmup = 0i32;")
                .map_err(|e| anyhow!("{e}"))?;
            evaluator.clear().map_err(|e| anyhow!("{e}"))?;
        }
        *lock(&shared.runtime) = Some(evaluator.process_handle());
        Ok(Self {
            context: CommandContext::with_eval_context(evaluator),
            outputs,
        })
    }

    /// One eval answered, with the keys the Python driver answers with.
    fn run(&mut self, shared: &Shared, code: &str) -> Value {
        shared.interrupted.store(false, Ordering::SeqCst);
        shared.busy.store(true, Ordering::SeqCst);
        // evcxr waits for its stdout queue to empty before execute returns.
        let mut out = String::new();
        let result = thread::scope(|scope| {
            let stdout = &self.outputs.stdout;
            let buffer = &mut out;
            // Dropping the sender also ends the reader if execute unwinds.
            let (done, running) = mpsc::channel::<()>();
            scope.spawn(move || {
                while matches!(running.try_recv(), Err(mpsc::TryRecvError::Empty))
                    || !stdout.is_empty()
                {
                    if let Ok(line) = stdout.recv_timeout(Duration::from_millis(2)) {
                        buffer.push_str(&line);
                        buffer.push('\n');
                    }
                }
            });
            let result = self.context.execute(code);
            shared.busy.store(false, Ordering::Release);
            drop(done);
            result
        });
        let interrupted = shared.interrupted.swap(false, Ordering::SeqCst);
        let err = self.stderr();
        let mut answer = json!({
            "ok": true,
            "out": out,
            "err": err,
            "value": Value::Null,
            "type": Value::Null,
            "exc": "",
            "syntax": Value::Null,
        });
        match result {
            Ok(outputs) => {
                if let Some(text) = outputs.get("text/plain") {
                    answer["value"] = json!(clipped(text));
                }
            }
            Err(Error::CompilationErrors(errors)) => {
                answer["ok"] = json!(false);
                answer["syntax"] = syntax(&errors);
                answer["exc"] = json!(described(&errors));
            }
            Err(Error::TypeRedefinedVariablesLost(names)) => {
                answer["ok"] = json!(false);
                answer["exc"] = json!(format!(
                    "A type redefinition dropped these bindings: {}. Define them again.",
                    names.join(", ")
                ));
            }
            Err(Error::SubprocessTerminated(said)) => {
                answer["ok"] = json!(false);
                answer["exc"] = json!(ended(interrupted, &said));
            }
            Err(Error::Message(said)) => {
                answer["ok"] = json!(false);
                answer["exc"] = json!(said);
            }
        }
        answer
    }

    fn stderr(&self) -> String {
        let mut err = String::new();
        while let Ok(line) = self.outputs.stderr.recv_timeout(STDERR_GRACE) {
            err.push_str(&line);
            err.push('\n');
        }
        err
    }
}

/// Read stdin. `!` stops the running eval here, so the loop that runs it is free.
fn read_requests(shared: &Shared, inbox: &mpsc::Sender<Option<String>>) {
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "!" {
            interrupt(shared);
            continue;
        }
        shared.touch();
        if inbox.send(Some(line.to_owned())).is_err() {
            break;
        }
    }
    let _ = inbox.send(None);
}

/// One request line answered, in the shape the Python driver uses.
fn serve(shared: &Shared, repl: &mut Repl, line: &str) -> Value {
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return json!({"ok": false, "exc": "bad request"});
    };
    let answer = if request.get("op").and_then(Value::as_str) == Some("ping") {
        json!({"ok": true, "pong": true})
    } else {
        repl.run(
            shared,
            request
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )
    };
    with_id(answer, &request)
}

/// `answer` carrying the id of the request it answers, when it has one.
fn with_id(mut answer: Value, request: &Value) -> Value {
    if let Some(id) = request.get("id") {
        answer["id"] = id.clone();
    }
    answer
}

/// Replace the reply file atomically, so a reader never sees half an answer.
fn write_answer(path: &Path, answer: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(answer).map_err(io::Error::other)?;
    let temp = with_suffix(path, ".tmp");
    fs::write(&temp, bytes)?;
    fs::rename(&temp, path)
}

/// `path` with `suffix` appended, so the rename stays inside one directory.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Stop the code a running eval started. A signal between two evals is dropped.
fn interrupt(shared: &Shared) {
    if !shared.busy.load(Ordering::SeqCst) {
        return;
    }
    shared.interrupted.store(true, Ordering::SeqCst);
    let Some(runtime) = lock(&shared.runtime).clone() else {
        return;
    };
    if let Ok(mut runtime) = runtime.lock() {
        let _ = runtime.kill();
    }
}

/// Stop the runtime, so no compile or user loop outlives the driver.
fn halt(shared: &Shared) {
    let Some(runtime) = lock(&shared.runtime).take() else {
        return;
    };
    if let Ok(mut runtime) = runtime.lock() {
        let _ = runtime.kill();
        let _ = runtime.wait();
    }
}

/// A lock that a panicked thread cannot poison out of use.
fn lock<T>(gate: &Mutex<T>) -> MutexGuard<'_, T> {
    gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The directory the parent made for the reply file.
fn rendezvous() -> anyhow::Result<PathBuf> {
    let place = std::env::var_os("VIS_LANG_RENDEZVOUS")
        .ok_or_else(|| anyhow!("the driver needs VIS_LANG_RENDEZVOUS"))?;
    let place = PathBuf::from(place);
    fs::create_dir_all(&place)
        .map_err(|error| anyhow!("the rendezvous cannot be created: {error}"))?;
    Ok(place)
}

/// How long the REPL may stay idle, from `VIS_LANG_IDLE_S`.
fn idle_limit() -> u64 {
    std::env::var("VIS_LANG_IDLE_S")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .map_or(DEFAULT_IDLE_S, |value| value.max(0.0) as u64)
}

/// End the driver after `limit` seconds without a request, never while code runs.
fn watch_idle(shared: &Shared, limit: u64) {
    let step = Duration::from_secs_f64((limit as f64 / 10.0).clamp(0.05, 60.0));
    loop {
        thread::sleep(step);
        if shared.busy.load(Ordering::SeqCst) || shared.idle() < limit {
            continue;
        }
        eprintln!("vis-lang-rust: no request for {limit} s, so the REPL ends");
        halt(shared);
        std::process::exit(0);
    }
}

/// The shape the Python driver answers a compile failure with: where and what.
fn syntax(errors: &[CompilationError]) -> Value {
    for error in errors {
        if let Some((line, column)) = position(error) {
            return json!({"line": line, "column": column, "message": error.message()});
        }
    }
    Value::Null
}

/// The first place in the user's code a compiler error points at.
fn position(error: &CompilationError) -> Option<(usize, usize)> {
    error.spanned_messages().iter().find_map(|message| {
        message
            .span
            .map(|span| (span.start_line, span.start_column))
    })
}

/// Compiler errors as text, one per line, with where the user's code goes wrong.
fn described(errors: &[CompilationError]) -> String {
    errors
        .iter()
        .map(describe)
        .collect::<Vec<String>>()
        .join("\n")
}

/// One compiler error as a line: where, what, and its code.
fn describe(error: &CompilationError) -> String {
    let said = match position(error) {
        Some((line, column)) => format!("line {line}, column {column}: {}", error.message()),
        None => error.message(),
    };
    match error.code() {
        Some(code) => format!("{said} [{code}]"),
        None => said,
    }
}

/// How much of the last expression an answer carries.
fn clipped(text: &str) -> String {
    text.chars().take(VALUE_LIMIT).collect()
}

/// Why an eval that took the runtime down says so, keeping what the runtime left.
fn ended(interrupted: bool, said: &str) -> String {
    if interrupted {
        return "This eval was interrupted, so the Rust runtime restarted. Bindings from earlier \
                evals are gone. The next eval answers again."
            .to_owned();
    }
    let said = said.trim();
    format!(
        "The Rust runtime ended under this eval, so the driver restarted it. Bindings from \
         earlier evals are gone.{}",
        if said.is_empty() {
            String::new()
        } else {
            format!("\n{said}")
        }
    )
}
