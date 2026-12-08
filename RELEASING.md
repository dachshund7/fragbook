# Releasing Fragbook

## Release

Versions are `major.minor.patch`, in `version` under `[workspace.package]` in the root
[`Cargo.toml`](Cargo.toml), which every crate inherits. The tag is the version itself, such as
`2.3.0`, without a `v`. The release commit goes up and passes CI before the tag does, so that a
mistake is found while it can still be fixed without moving a signed tag.

- [ ] Set the version in `Cargo.toml`, and run `cargo check` so that `Cargo.lock` follows: the
  release builds with `--locked`, and fails on a `Cargo.lock` that didn't.
- [ ] Update the [change log](CHANGES.md): rename its `## [unreleased]` section to the version,
  with the date of the tag, as `## [2.3.0] - 2026-12-01`, and add a new `## [unreleased]` above
  it. Its subsections, each left out when empty:
  - **Added**: new features, settings and UI
  - **Changed**: changes to what was there, UI updates and improvements
  - **Fixed**: bug fixes
  - **Removed**: features, settings and UI taken out
- [ ] Commit the release, and push it without the tag:

  ```sh
  git commit -m "Release Fragbook $VERSION"
  git push origin main
  ```

- [ ] Wait until the **CI** workflow has passed on the release commit.
- [ ] Run the **Release** workflow by hand on that commit, and try the tarball from the run's
  artifacts:

  ```sh
  gh workflow run release.yml --ref main
  ```

  It checks the version and the change log as the tag's run will, though a missing section is
  only a warning here. CI doesn't build with the release's optimizations (LTO, one codegen unit
  and stripped symbols), so this is the only build like the release's before the tag.
- [ ] Tag that commit, signed, and push the tag:

  ```sh
  git tag -s "$VERSION" -m "Fragbook $VERSION"
  git push origin "$VERSION"
  ```

  The tag makes the **Release** workflow build the tarball again and put it in a draft release,
  `fragbook-$VERSION-x86_64-linux.tar.gz`, with the version's section of the change log as its
  notes. A tag that isn't the version in `Cargo.toml`, or a change log without a section for it,
  stops the workflow before the build.
- [ ] Check the draft's file and notes, wait until the last run of the **Advisories** workflow on
  `main` has passed too, and publish the draft. Once published, a release's tag and files can't
  be changed if releases are immutable (**Settings** → **General** → **Releases**), so a mistake
  found afterward needs a new version.

### Release candidates

A release candidate has a suffix: set the version to `2.3.0-rc1` in `Cargo.toml`, and tag it so.
Its notes are the section of the version it's a candidate for, `## [2.3.0] - …`, so that section
is there from the first candidate on, and its draft is marked as a pre-release.

## Dependencies

At the start of each cycle, right after a release, so that the new versions are used for a while
before they ship:

- [ ] Update the dependencies in `Cargo.lock`, then lint and test:

  ```sh
  cargo update
  cargo clippy --all-features --all-targets -- -D warnings
  cargo test
  ```

- [ ] `cargo update --verbose` lists the crates with newer versions that `Cargo.toml` doesn't
  allow, as `Unchanged … (available: …)`; take the ones worth the changes they need.
- [ ] Update the actions in `.github/workflows/`, in all the files together, to releases at least
  two weeks old: pinned to the release's commit, with the release in a comment. The
  **Advisories** workflow's `zizmor` job checks each commit against the release its comment
  names; to check them before pushing, run:

  ```sh
  GH_TOKEN=$(gh auth token) zizmor .github/workflows/
  ```

- [ ] Make the weapon table again, for the weapons TF2 added: fetch
  `tf/scripts/items/items_game.txt` and `tf/resource/tf_english.txt` from
  [GameTracking-TF2](https://github.com/SteamDatabase/GameTracking-TF2) at its latest commit into
  an empty directory `<dir>`, and from the repository's root run:

  ```sh
  python3 -I crates/assets/translations/weapon_names.py \
    <dir>/items_game.txt <dir>/tf_english.txt \
    "GameTracking-TF2 commit <commit>" \
    > crates/assets/translations/weapon_names.tsv
  ```

  If the table changed, bump `SCHEMA_VERSION` in
  [`crates/core/src/library/db.rs`](crates/core/src/library/db.rs), as the library keeps the
  weapons' names of the kills it has.

## Security advisories

When the **Advisories** workflow fails, read the advisory:

- If Fragbook reaches the code it's about, update the crate (`cargo update -p <crate>`) and
  release a new version with it.
- Otherwise, add the advisory's ID to `ignore` in [`deny.toml`](deny.toml), with the reason.

`cargo deny check advisories` runs the same check locally.
