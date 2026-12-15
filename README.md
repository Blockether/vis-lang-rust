# vis-lang-rust

Install from [Extension Center](https://vis.blockether.com/extensions/8c54f383710b043fd91c0870)
in your Rust project:

```sh
vis-agent extension install blockether/vis-lang-rust --project
```

Confirm the install. In an open Vis session, run `/reload`. Vis uses your existing Rust toolchain.

The first `rs.repl_eval` starts Rust automatically. Bindings persist in this
Vis session and project.

```python
await rs.repl_eval(code="let x = 40;")
print((await rs.repl_eval(code="x + 2"))["value"])  # 42
```

Optional: call `await rs.repl_start(background=True)` before other work to
warm up the compiler. `await rs.repl_stop()` discards the session's Rust state.

`rs.format_code` uses rustfmt and `rs.lint_code` uses Clippy. Neither starts the REPL.

## Work with Cargo (main branch)

```python
print((await rs.workspace())["packages"])
await rs.check(workspace=True)
await rs.test(package="my-crate", filter="parses_input")
await rs.build(package="my-crate", features=["extra"])
```

These tools don't start a REPL. Check, test and build use `--locked -j2`.
Pass `cwd` to work in a member directory. The REPL loads workspace libraries
and ordinary path or crates.io dependencies on first use, e.g. `my_crate::answer()`.
It resolves dependencies separately from the project's lockfile. Use `:dep`
for other sources. Restart the REPL after changing manifests.

Each REPL has private bindings and build files. evcxr shares up to 1 GiB of
compiled dependency artifacts. Evaluate `:cache` to see hits.
