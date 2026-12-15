mod cargo_tools;
mod checks;
mod driver;
mod errors;
mod ipc;
mod repl;
mod tools;
mod wire;
mod workspace;

use serde_json::json;
use std::path::Path;
use vis_extension::Extension;

fn serve() -> vis_extension::Result<()> {
    let extension = Extension::new()
        .prompt("Use rs.repl_eval directly. To overlap compiler startup with other work, call rs.repl_start(background=True) first. Bindings persist in this session. Use rs.workspace for Cargo members. Library paths load on demand. Use rs.check, rs.test and rs.build without starting a REPL. Stop with rs.repl_stop. Use rs.format_code and rs.lint_code separately; neither starts the REPL.")
        .tool(workspace::WorkspaceTool)
        .tool(cargo_tools::CheckTool)
        .tool(cargo_tools::TestTool)
        .tool(cargo_tools::BuildTool)
        .tool(checks::FormatTool)
        .tool(checks::LintTool)
        .tool(tools::ReplStartTool)
        .tool(tools::ReplStatusTool)
        .tool(tools::ReplStopTool)
        .tool(tools::ReplEvalTool);
    let metadata = json!({
        "contract_version": 2,
        "name": "vis-lang-rust",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Workspace-aware Rust REPL, Cargo checks, tests, builds, rustfmt and Clippy.",
        "category": "tools", "alias": "rs",
        "permissions": {"files":[{"path":"${workspace}", "mode":"read_write", "reason":"Run Rust code in the project directory."}]},
        "skills": [], "hooks": [],
        "implementations": {"native":{"entry":"bin/vis-lang-rust","protocol":{"min":1,"max":1}}}
    });
    if vis_extension::manifest::command(&extension, metadata, Path::new("vis-extension.json"))? {
        return Ok(());
    }
    vis_extension::serve(extension)
}

fn main() -> anyhow::Result<()> {
    evcxr::runtime_hook();
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "driver")
    {
        return driver::run();
    }
    serve().map_err(|error| anyhow::anyhow!("{error}"))
}
