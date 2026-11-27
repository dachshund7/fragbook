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
- An entity's instance baseline (`handle_message`, when a `PacketEntities` message updates the
  baseline) is its props over the baseline they were read against (`get_baseline`, its previous
  instance baseline or else the class's static one), as the game keeps it, with the entering
  entity's serial. Upstream kept the props alone where there was no previous instance baseline of
  the same class, so a later Enter read against that baseline lacked every prop the update left out
  as equal to the static baseline: in the fixture, the owner and item of the medigun that made the
  class's static baseline, on 759 of its 764 entries into the PVS, and players' conditions gone back
  to none, which left stale blast jumps that marked kills as airshots.
- `get_static_baseline` decodes a class's static baseline once and keeps it in
  `parsed_static_baselines`, which upstream has, and empties as a baseline changes, but left
  unused. Every entity entering without an instance baseline of its class decodes it, 8,000 times
  in the fixture.

## Upgrading

0.7.2 is the newest release, and upstream still deep-copies the baseline. To move to a newer
release, copy its `src/` here (without `src/bin/`), trim its manifest the same way and reapply the
changes above. Once a release shares baseline entities itself, delete this directory and the
`[patch.crates-io]` entry and its `exclude` in the root `Cargo.toml`.
