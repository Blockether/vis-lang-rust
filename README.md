# vis-lang-rust

Install `vis-lang-rust` with **Project** scope in your Rust project. It uses
the existing Rust toolchain. In an open Vis session, run `/reload`.

The private [release](https://github.com/Blockether/vis-lang-rust/releases/latest)
is for Apple silicon Macs. It is not yet listed in Extension Center.

The first `rs.repl_eval` starts Rust automatically. Bindings persist in this
Vis session and project.

```python
await rs.repl_eval(code="let x = 40;")
print((await rs.repl_eval(code="x + 2"))["value"])  # 42
```

Optional: call `await rs.repl_start(background=True)` before other work to
warm up the compiler. `await rs.repl_stop()` discards the session's Rust state.

`rs.format_code` uses rustfmt and `rs.lint_code` uses Clippy. Neither starts the REPL.
