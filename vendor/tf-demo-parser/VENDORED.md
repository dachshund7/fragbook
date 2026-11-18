# Vendored tf-demo-parser

This is [tf-demo-parser](https://codeberg.org/demostf/parser) 0.7.2 from crates.io
(license: MIT OR Apache-2.0, by Robin Appelman), with changes that make parsing faster.
The root `Cargo.toml` substitutes it for the crates.io release through `[patch.crates-io]`, and
excludes it from the workspace, so `cargo clippy`, `cargo fmt` and `cargo test` leave it alone.

Only `src/` (without `src/bin/`) and `README.md` were copied. `Cargo.toml` is the published
manifest without its binaries (and `default-run`, which names one of them), tests, benches,
examples, dev-dependencies and profiles. Upstream's repository has the tests and their fixtures.

## Changes

- `Baseline` (`src/demo/parser/state.rs`) keeps its entities in an `Arc`. Every `PacketEntities`
  message that updates the baseline copies one instance baseline into the other (`copy_from`).
  Upstream deep-copies every entity in it, about a thousand with all their props, and POV demos
  have 10,000 to 20,000 such messages. The copy now only bumps reference counts, which makes
  parsing a POV demo about 45% faster. SourceTV demos never update the baseline.

## Upgrading

0.7.2 is the newest release, and upstream still deep-copies the baseline. To move to a newer
release, copy its `src/` here (without `src/bin/`), trim its manifest the same way and reapply the
changes above. Once a release shares baseline entities itself, delete this directory and the
`[patch.crates-io]` entry and its `exclude` in the root `Cargo.toml`.
