use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Driver {
    child: Child,
    scratch: PathBuf,
    seq: u64,
}

impl Driver {
    fn start(project: &Path, name: &str) -> Self {
        let scratch = project.join(name);
        fs::create_dir(&scratch).unwrap();
        fs::create_dir(scratch.join("build")).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_vis-lang-rust"))
            .arg("driver")
            .current_dir(project)
            .env("VIS_LANG_RENDEZVOUS", &scratch)
            .env("EVCXR_TMPDIR", scratch.join("build"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            child,
            scratch,
            seq: 0,
        }
    }

    fn eval(&mut self, code: &str) -> Value {
        self.seq += 1;
        let id = self.seq.to_string();
        let request = json!({"op":"eval", "code":code,"id":id});
        let started = Instant::now();
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
        let answer = self.scratch.join("answer.json");
        loop {
            if let Ok(bytes) = fs::read(&answer) {
                let result: Value = serde_json::from_slice(&bytes).unwrap();
                if result["id"] == id {
                    eprintln!("{code}: {:?}", started.elapsed());
                    return result;
                }
            }
            assert_eq!(self.child.try_wait().unwrap(), None, "driver exited");
            assert!(
                started.elapsed() < Duration::from_secs(120),
                "timeout: {code}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn same_project_different_agents() {
    let project = std::env::temp_dir().join(format!("vis-rs-test-{}", std::process::id()));
    fs::create_dir(&project).unwrap();
    let mut a = Driver::start(&project, "a");
    let mut b = Driver::start(&project, "b");
    let result = a.eval("let token = 41; let only_a = true;");
    assert_eq!(result["ok"], true, "{result}");
    let result = b.eval("let token = 7;");
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(a.eval("token + 1")["value"], "42");
    assert_eq!(b.eval("only_a")["ok"], false);
    let output = a.eval(r#"println!("hello"); eprintln!("warning");"#);
    assert_eq!(output["out"], "hello\n");
    assert_eq!(output["err"], "warning\n");
    drop(a);
    assert_eq!(b.eval("token")["value"], "7");
    drop(b);
    fs::remove_dir_all(project).unwrap();
}
