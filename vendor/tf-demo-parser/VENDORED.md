# Vendored tf-demo-parser

This is [tf-demo-parser](https://codeberg.org/demostf/parser) 0.7.2 from crates.io
(license: MIT OR Apache-2.0, by Robin Appelman), copied here so that it can carry local changes.
The root `Cargo.toml` substitutes it for the crates.io release through `[patch.crates-io]`, and
excludes it from the workspace, so `cargo clippy`, `cargo fmt` and `cargo test` leave it alone.

Only `src/` (without `src/bin/`) and `README.md` were copied. `Cargo.toml` is the published
manifest without its binaries (and `default-run`, which names one of them), tests, benches,
examples, dev-dependencies and profiles. Upstream's repository has the tests and their fixtures.

## Changes

None yet: the source is the published crate's.

## Upgrading

To move to a newer release, copy its `src/` here (without `src/bin/`), trim its manifest the same
way and reapply the changes above.
