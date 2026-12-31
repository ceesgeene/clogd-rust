# clogd-rust

[CLOGD (Compact Log Directives)](https://github.com/clogd/clogd-spec) for Rust: decide through
`LOG_*` environment variables which records reach which sink.

Implements [CLOGD 0.2](https://clogd.github.io/spec/0.2/): every profile with the default features
(`clogd 0.2 core+fields+patterns+spans`), Core only without them.

| Crate | What |
| --- | --- |
| [`clogd`](clogd) | The configuration: reads the variables, compiles a filter per sink. The Fields, Patterns and Spans profiles are cargo features, all on by default. |
| [`clogd-log`](clogd-log) | A global logger for the `log` facade that sends each record to the sinks whose filter passes it. |

```rust
let config = clogd::Config::builder()
    .env([("LOG", "stderr: warning, app=debug, !app::health")])
    .separator("::")
    .build()
    .unwrap();
let filter = config.filter("stderr").unwrap();
assert!(filter.may_allow(5, "app::orders"));
assert!(!filter.may_allow(21, "app::health::probe"));
```

## Development

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

The conformance tests take the vectors from the `clogd-spec` crate. To run them against a local
checkout of the spec instead, set `CLOGD_VECTORS` to its `conformance/vectors` directory.

## License

MIT
