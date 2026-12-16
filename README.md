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

Rust projects warm up in the background on the first relevant Vis block.
`print(await rs.repl_status())` shows the session. Its `state` is `warming`,
`ready`, `busy` or `stopped`. `await rs.repl_stop()` discards bindings.

## Work with Cargo

```python
print(await rs.workspace())
report = await rs.check(workspace=True)
print(report["text"])
print(report["errors"])
print(await rs.run_tests(package="my-crate", keyword="parses_input"))
print(await rs.build(package="my-crate", features=["extra"]))
```

`rs.check` runs Clippy once for both compiler and lint diagnostics.
`rs.format(paths="src/lib.rs")` writes the changed file with rustfmt. Pass
`dry=True` to preview without writing, or `source="fn main(){}"` to format text
in memory. Pass either `paths` or `source`, not both. `paths` takes a file or a list of
files relative to `cwd`. Only `.rs` files are accepted. The result
reports whether files were written in `is_written`.

Check, tests and build use `--locked -j2`.
Pass `cwd` to work in a member directory. The REPL loads workspace libraries
and ordinary path or crates.io dependencies on first use, e.g. `my_crate::answer()`.
It resolves dependencies separately from the project's lockfile. Use `:dep`
for other sources. Restart the REPL after changing manifests.

Each REPL has private bindings and build files. evcxr shares up to 1 GiB of
compiled dependency artifacts. Evaluate `:cache` to see hits.
