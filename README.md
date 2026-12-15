# vis-lang-rust

Run Rust in Vis as `rs`. The evcxr REPL keeps variables, functions and imports
between calls. Each Vis session gets its own REPL per project, even when two
agents work in the same checkout.

## Install

Install Vis, a native linker and a Rust toolchain (Rust 1.100 or newer to build).
With rustup:

```sh
rustup component add rust-src rustfmt clippy
```

Download the archive for your platform and `vis-extension-release.json` from
[Releases](https://github.com/Blockether/vis-lang-rust/releases). Use the SHA-256
for that archive from the index. For example, on Apple silicon:

```sh
vis-agent extension install ./vis-lang-rust-darwin-arm64.tar.gz --trust --sha256 "${DIGEST:?Set DIGEST from the release index}" --global
```

Set `DIGEST` before running. Only install a build you trust: the extension
runs native code and can write to your workspace. Open a new Vis session.

## Run Rust

In a Vis Python block, call `repl_eval` directly. No setup call is required.

```python
await rs.repl_eval(code="let x = 40;")
r = await rs.repl_eval(code='println!("hello"); x + 2')
print(r["output"], r["value"])  # hello, 42
```

Use evcxr's `:dep` to add a crate. Fetching and compiling dependencies can take
longer than a simple expression. `timeout_ms` defaults to 120000 for evaluation.

## Hide startup time

If you know you'll need Rust, start the compiler before reading files or planning:

```python
await rs.repl_start(background=True)
# Do independent work here.
print((await rs.repl_status())["detail"])  # warming or running
```

The first eval waits for any remaining startup work. `await rs.repl_start()`
also waits for a pending start. Neither call replaces a live REPL. Keep it alive
and group related statements in one block to avoid extra compiler invocations.
For one immediate expression, skip preheating and just call `repl_eval`.

One local MCP run on Apple silicon with a concurrent workspace build:

| Operation | Elapsed |
| --- | ---: |
| Background launch and status check | 219 ms |
| Ready, measured from launch | 5.94 s |
| First binding after ready | 417 ms |
| First binding in a separate cold session, including startup | 7.21 s |

These are single observations, not guarantees. Background startup moves work
earlier; it does not eliminate compilation. Run `python3 tests/bench.py` after
building to time the driver without MCP. Repeat with `VIS_RS_PREHEAT=1`.

The nearest `Cargo.toml`, `rust-toolchain.toml` or `.git` identifies the project.
`await rs.repl_stop()` discards the state. Idle drivers exit after 15 minutes by
default (`VIS_LANG_IDLE_S`, zero disables expiry).

## Format and lint without starting Rust's REPL

```python
preview = await rs.format_code(path="src/lib.rs")
print(preview["changed"])
await rs.format_code(path="src/lib.rs", is_written=True)
report = await rs.lint_code(package="my_crate")
print(report["diagnostics"])
```

Formatting is a preview unless you opt into writing. Clippy uses `--locked`;
keep `Cargo.lock` up to date. Omit `package` for the default Cargo selection.

## Build and test

```sh
cargo test --release --locked -j2
cargo clippy --locked -j2 --all-targets -- -D warnings
bin/package
```

`bin/package` prints the local release archive path. With an isolated `VIS_HOME`,
the extension installed and a test gateway using `$VIS_HOME/probe.db`, run
`python3 tests/mcp_isolation.py rs checks` to check two sessions, warm-up,
autostart, stdout, rustfmt and Clippy.
