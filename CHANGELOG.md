# Changelog

All notable changes to the `clogd` and `clogd-log` crates are listed here. The crates follow
[Semantic Versioning](https://semver.org/); before 1.0.0 a minor version may break the API.

## [Unreleased]

## [0.1.0] - 2026-12-31

First release, implementing [CLOGD 0.2](https://clogd.github.io/spec/0.2/).

### Added

- `clogd`: the Core profile. Sinks from `LOG_SINKS`, `LOG` and contexts; levels per channel with
    globs, level ranges, groups and the channel hierarchy; vetoes; sink options, secret options
    and sink families; configuration exports; Throw, Block and Drop on errors. The Fields,
    Patterns and Spans profiles are the cargo features `fields`, `patterns` and `spans`, on by
    default; regexes use the RE2-compatible subset. Passes every conformance vector; Rust 1.75 or
    later.
- `clogd-log`: a global logger for the `log` facade that sends each record to the sinks whose
    filter passes it, with key-values as fields (feature `kv`).

[Unreleased]: https://github.com/clogd/clogd-rust/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/clogd/clogd-rust/releases/tag/v0.1.0
