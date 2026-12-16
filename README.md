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

Rust projects preheat at low priority on the first relevant Vis block.
`rs.repl_start(background=True)` returns `warming` while the compiler starts,
or `stopped` if the build slot is busy. Eval waits for readiness.
`print(await rs.repl_status())` shows the session. Its `state` is
`warming`, `ready`, `busy` or `stopped`. `await rs.repl_stop()` discards bindings.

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

`rs.affected()` lists changed paths, revision, sequence and affected workspace
packages. `rs.watch_changes(since=revision, wait_ms=30000)` waits for changes
without holding a build slot. `rs.run_tests(affected=True)` tests those packages and their
reverse dependencies. An incomplete snapshot or unknown scope selects the
workspace. Planning uses locked, offline Cargo metadata and never creates a
lockfile. A clean snapshot runs no tests. Test runs do not report success
if no tests ran, the checkout changed, or workspace coverage is incomplete.

Cargo checks, tests, builds, REPL startup and lazy dependency loads wait for
a gateway build slot. `rs.build_status()` shows the queue. Expression compilation
and execution share one evcxr call, which runs outside the slot.
Pass `cwd` to work in a member directory. The REPL loads workspace libraries
and ordinary path or crates.io dependencies on first use, e.g. `my_crate::answer()`.
It resolves dependencies separately from the project's lockfile. Use `:dep`
for other sources. `rs.repl_refresh()` checks whether the checkout changed
since the REPL started. `freshness` is `current`, `changed` or `unknown`.
Eval reports changed or unknown inputs and keeps existing bindings.
`rs.repl_refresh(restart=True)` replaces the live REPL and discards bindings.

Each REPL has private bindings and build files. evcxr shares up to 1 GiB of
compiled dependency artifacts. Evaluate `:cache` to see hits.
