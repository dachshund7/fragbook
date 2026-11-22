Releasing Fragbook
==================

Release
-------

Versions are `major.minor.patch`, in `version` under `[workspace.package]` in the root
[`Cargo.toml`](./Cargo.toml), which every crate inherits. The tag is the version itself, such as
`2.3.0`, without a `v`.

- [ ] Set the version in `Cargo.toml`, and build once so that `Cargo.lock` follows
- [ ] Update the [change log](./CHANGES.md): rename its `[unreleased]` section to the version, with
  the date of the tag, as `## [2.3.0] - 2026-12-01`, and add a new `[unreleased]` above it. Its
  sections, each left out when empty:
  - [ ] **Added**: new features, settings and UI
  - [ ] **Changed**: changes to what was there, UI updates and improvements
  - [ ] **Fixed**: bug fixes
  - [ ] **Removed**: features, settings and UI taken out
- [ ] Run the Release workflow by hand on the branch to release, and try the tarball from the run's
  artifacts. CI doesn't build with the release's optimizations (LTO), so this is the only build
  like the release's before the tag
- [ ] `git commit -m 'Release Fragbook $VERSION'`
- [ ] `git tag -s $VERSION -m "Fragbook $VERSION"`
- [ ] `git push origin HEAD && git push origin $VERSION`; the tag makes the Release workflow build
  the tarball and put it in a draft release, `fragbook-$VERSION-x86_64-linux.tar.gz`, with the
  version's section of the change log as its notes. A tag that isn't the version in `Cargo.toml`,
  or a change log without a section for it, stops the workflow
- [ ] Check the draft's file and notes, wait until the CI workflow has passed on the release commit
  and the last run of the Advisories workflow on main has passed too, and publish the draft. Once
  published, a release's tag and files can't be changed if releases are immutable (Settings →
  General → Releases), so a mistake found afterwards needs a new version

Dependencies
------------

At the start of each cycle, right after a release, so that the new versions are used for a while
before they ship:

- [ ] `cargo update`, then build and run the tests
- [ ] `cargo update --verbose` lists the crates with newer versions that `Cargo.toml` doesn't
  allow, as `Unchanged … (available: …)`; take the ones worth the changes they need
- [ ] Update the actions in `.github/workflows/`, in all the files together, to releases at least
  two weeks old: pinned to the release's commit, with the release in the comment. The Advisories
  workflow's zizmor job checks each commit against the release its comment names; to check them
  before pushing, run `GH_TOKEN=$(gh auth token) zizmor .github/workflows/`

When the Advisories workflow fails, read the advisory:

- If Fragbook reaches the code it's about, update the crate (`cargo update -p <crate>`) and release
  a new version with it
- Otherwise, add the advisory's ID to `ignore` in [`deny.toml`](./deny.toml), with the reason
