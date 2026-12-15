//! Keep formatting and linting off the REPL startup path.
use crate::{errors::failed, tools::row};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf};
use vis_extension::{CallContext, Error, ExtensionArgs, HandlerFuture, Tool};
use vis_lang::{Diagnostic, FormatResult, Level, LintResult, line_changes, run};

pub(crate) async fn directory(cx: &CallContext, cwd: &str) -> Result<PathBuf, Error> {
    Ok(cx
        .session_root()
        .await?
        .ok_or_else(|| failed("No working directory"))?
        .join(cwd))
}

#[derive(Debug, Default, Deserialize, ExtensionArgs)]
struct FormatArgs {
    /// A Rust source file as text. Never written to disk.
    #[serde(default)]
    source: Option<String>,
    /// One Rust file relative to cwd, instead of source.
    #[serde(default)]
    path: String,
    #[serde(default)]
    cwd: String,
    /// Rust edition, defaults to 2024.
    #[serde(default)]
    edition: String,
    /// Rewrite the named file only if it differs.
    #[serde(default)]
    is_written: bool,
}

pub struct FormatTool;
impl Tool for FormatTool {
    fn id(&self) -> &'static str {
        "format_code"
    }
    fn namespace(&self) -> Option<&'static str> {
        Some("rs")
    }
    fn declaration(&self) -> vis_extension::Result<Value> {
        row::<FormatArgs, FormatResult>(
            self.id(),
            "Format Rust source or one path with rustfmt. Preview by default; set is_written only for a path.",
            json!({"label":"Format Rust code","presenter":"format"}),
            "mutation",
        )
    }
    fn call<'a>(&'a self, cx: &'a CallContext, given: Value) -> HandlerFuture<'a> {
        Box::pin(async move {
            let args: FormatArgs = vis_extension::decode_args(given)?;
            let cwd = directory(cx, &args.cwd).await?;
            let path = cwd.join(&args.path);
            let source = match (args.source, args.path.is_empty()) {
                (Some(text), true) if !args.is_written => text,
                (None, false) if path.extension().is_some_and(|x| x == "rs") => {
                    std::fs::read_to_string(&path)?
                }
                _ => {
                    return Err(failed(
                        "Pass source or one .rs path; only a path can be written",
                    ));
                }
            };
            let edition = if args.edition.is_empty() {
                "2024"
            } else {
                &args.edition
            };
            let done = run(cx, ["rustfmt", "--edition", edition, "--emit", "stdout"])
                .cwd(cwd)
                .stdin(&source)
                .await?;
            if !done.is_ok() || (done.out.is_empty() && !source.trim().is_empty()) {
                return Err(failed(format!("rustfmt failed: {}", done.err.trim())));
            }
            let (added, removed) = line_changes(&source, &done.out);
            let mut result = FormatResult {
                language: "rust".into(),
                command: done.command,
                lines_added: added as u64,
                lines_removed: removed as u64,
                ..Default::default()
            };
            if args.path.is_empty() {
                result.source = done.out;
            } else if done.out == source {
                result.unchanged.push(args.path);
            } else {
                if args.is_written {
                    if std::fs::read_to_string(&path)? != source {
                        return Err(failed("File changed while rustfmt ran"));
                    }
                    std::fs::write(path, done.out)?;
                    result.is_written = true;
                }
                result.changed.push(args.path);
            }
            vis_extension::encode_result(result)
        })
    }
}

#[derive(Debug, Default, Deserialize, ExtensionArgs)]
struct LintArgs {
    /// Crate or workspace directory.
    #[serde(default)]
    cwd: String,
    /// Select a single package instead of Cargo's default members.
    #[serde(default)]
    package: String,
}

pub struct LintTool;
impl Tool for LintTool {
    fn id(&self) -> &'static str {
        "lint_code"
    }
    fn namespace(&self) -> Option<&'static str> {
        Some("rs")
    }
    fn declaration(&self) -> vis_extension::Result<Value> {
        row::<LintArgs, LintResult>(
            self.id(),
            "Run cargo clippy without linting dependencies. Pass package to focus on a single crate.",
            json!({"label":"Lint Rust code","presenter":"lint"}),
            "verification",
        )
    }
    fn call<'a>(&'a self, cx: &'a CallContext, given: Value) -> HandlerFuture<'a> {
        Box::pin(async move {
            let args: LintArgs = vis_extension::decode_args(given)?;
            let mut argv = vec![
                "cargo",
                "clippy",
                "--locked",
                "-j2",
                "--no-deps",
                "--message-format=json",
            ];
            if !args.package.is_empty() {
                argv.extend(["--package", &args.package]);
            }
            let done = run(cx, argv).cwd(directory(cx, &args.cwd).await?).await?;
            let mut result = diagnostics(&done.out)?;
            if !done.is_ok() && result.errors == 0 {
                return Err(failed(format!("cargo clippy failed: {}", done.err.trim())));
            }
            result.command = done.command;
            vis_extension::encode_result(result)
        })
    }
}

pub(crate) fn diagnostics(output: &str) -> Result<LintResult, Error> {
    let mut findings = Vec::new();
    let mut files = BTreeSet::new();
    for line in output.lines() {
        let event: Value =
            serde_json::from_str(line).map_err(|_| failed("Invalid Cargo diagnostic"))?;
        if event["reason"] != "compiler-message" {
            continue;
        }
        let msg = &event["message"];
        let level = match msg["level"].as_str() {
            Some("warning") => Level::Warning,
            Some("error") => Level::Error,
            _ => continue,
        };
        let span = msg["spans"]
            .as_array()
            .and_then(|spans| spans.iter().find(|s| s["is_primary"] == true))
            .unwrap_or(&Value::Null);
        let path = span["file_name"].as_str().unwrap_or_default().to_owned();
        if !path.is_empty() {
            files.insert(path.clone());
        }
        findings.push(Diagnostic {
            path,
            line: span["line_start"].as_u64().unwrap_or_default() as u32,
            column: span["column_start"].as_u64().unwrap_or_default() as u32,
            level,
            message: msg["message"].as_str().unwrap_or_default().into(),
            rule: msg["code"]["code"].as_str().unwrap_or_default().into(),
        });
    }
    findings.sort_by(|a, b| (&a.path, a.line, a.column).cmp(&(&b.path, b.line, b.column)));
    Ok(LintResult::of("rust", files.len() as u32, findings))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clippy_uses_the_primary_span() {
        let event = json!({"reason":"compiler-message","message":{"level":"warning","message":"unused","code":{"code":"unused_variables"},"spans":[{}, {"is_primary":true,"line_start":4,"column_start":7,"file_name":"src/lib.rs"}]}});
        let result = diagnostics(&event.to_string()).unwrap();
        assert_eq!(result.warnings, 1);
        assert_eq!(result.diagnostics[0].line, 4);
        assert_eq!(result.diagnostics[0].rule, "unused_variables");
        assert!(!result.is_clean);
    }
}
