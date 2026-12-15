# Direct dependencies for the Rust extension

| Crate | Why | Added packages |
| --- | --- | ---: |
| getrandom | Authenticate the driver on a private loopback connection | 0 |
| tokio | Wake the SDK call on a reply or timeout | 0 |
| ra-ap-rustc_lexer | Ignore comments and literals when finding crate paths | 0 |
| toml | Quote dependency values for evcxr | 0 |
| schemars | Describe the workspace result and flattened Cargo options | 0 |

All five were already locked. On macOS ARM64 the entire change, including
new tools and IPC, grew the release binary from 27,744,656 to 28,077,232 bytes.
