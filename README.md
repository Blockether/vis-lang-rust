# vis-lang-rust

Install from [Extension Center](https://vis.blockether.com/extensions/8c54f383710b043fd91c0870)
in your Rust project (macOS on Apple silicon):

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
