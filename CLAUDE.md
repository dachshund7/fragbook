# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project

DemoMan is a desktop manager for Team Fortress 2 demo (`.dem`) files, built with Tauri 2: a Rust backend in `crates/core/` (the `fragbook-core` library), the Tauri app around it in `src-tauri/`, and a React 19 + TypeScript + Mantine frontend in `src/`, bundled by Vite. This checkout is Fragbook, a fork that is replacing the Tauri app and the frontend with native UIs (GTK4 on Linux, WinUI 3 on Windows) that share `fragbook-core`, the screen logic in `crates/app/` (`fragbook-app`) and the images in `crates/assets/` (`fragbook-assets`); until they reach parity, the Tauri app is the one that ships. The GTK app (`crates/gtk/`, `fragbook-gtk`, binary `fragbook`) is in progress: it has every screen (folders, demo list, details, settings, RCON setup, and the RCON console in debug builds) and a release tarball's layout, but `release.yml` doesn't build it yet. The WinUI app doesn't exist yet.

The Cargo workspace root is the repo root (members `crates/app`, `crates/assets`, `crates/core`, `crates/gtk` and `src-tauri`), so `cargo` commands run from the top level and build output goes to `./target`. The crates share `version`, `edition` and `rust-version` through `[workspace.package]` in the root `Cargo.toml`. They use Rust 2024 with `rust-version` set to the current stable release, and modules are `foo.rs` beside a `foo/` directory, never `foo/mod.rs` (enforced by `clippy::mod_module_files`).

`tf-demo-parser` is vendored in `vendor/tf-demo-parser/`, substituted through `[patch.crates-io]` and excluded from the workspace, so clippy, rustfmt and the tests skip it. Its `VENDORED.md` lists the local changes; keep that list current when changing the copy.

## Commands

```sh
npm install            # frontend dependencies (CI uses `npm clean-install`)
npm run tauri dev      # run the app: Vite on port 5173 (strict) plus the Rust backend
npm run tauri build    # packaged release build
npm run check          # run before committing: tsc + biome check + clippy + cargo fmt --check
npm run format         # biome format --write + cargo fmt
```

- Release bundles land in `target/release/bundle/`. On Linux the AppImage is `target/release/bundle/appimage/demoman_<version>_amd64.AppImage`.
- Narrower checks: `npm run check:ts`, `npm run check:rs`, `npm run typecheck`.
- `npm run format` does not fix import order. Import grouping (defined in `biome.jsonc`) is a Biome assist that `biome check` enforces; fix it with `npx biome check --write`.
- CI (`.github/workflows/check-pr.yml`) is stricter than `npm run check`: it runs `cargo clippy --all-features --tests -- -D warnings` and `npx biome ci`. `clippy::pedantic` and a few `restriction` lints are enabled workspace-wide in the root `Cargo.toml`, so they fail CI. Silence a justified case with `#[expect(lint, reason = "...")]`: `#[allow]` and attributes without a reason are rejected, and CI also fails on an `expect` whose lint no longer fires. `unsafe` blocks need a `// SAFETY:` comment.
- Plain `cargo build`/`test`/`clippy` build the Tauri crate with its default `custom-protocol` feature, under which `tauri::generate_context!()` embeds `dist/` and panics at compile time if it is missing. On a fresh checkout run `npm run build` first, or limit the command to the backend with `-p fragbook-core`.
- The GTK app: `cargo run -p fragbook-gtk [-- demo.dem]`. It needs GTK 4.14 and libadwaita 1.5 or newer, and blueprint-compiler 0.22.2 exactly (`crates/gtk/build.rs` checks; `BLUEPRINT_COMPILER` names another copy). CI installs that release from GNOME's GitLab, since Ubuntu 24.04 has 0.12.0. The crate builds a stub `main` off Linux, so `cargo clippy --workspace` works on Windows.
- `crates/gtk/packaging/make-tarball.sh <binary> <version> <output dir>` lays a release out as an install prefix (`bin/fragbook`, and under `share/` the desktop entry, the `.dem` MIME type and the app icon) and packs it as `fragbook-<version>-x86_64-linux.tar.gz`. `desktop-file-validate` and `xmllint` check the two files.
- The `fragbook-*` library crates (all but `fragbook-gtk`) have `clippy::pedantic` check what they export: `missing_errors_doc`, `must_use_candidate` and the like. Keep what only a crate uses `pub(crate)`, and give exported functions a `# Errors` section.
- `fragbook-app` also lints `clippy::string_slice` and `clippy::indexing_slicing` (`#![warn]` in its `lib.rs`), since a panic in a UI's update kills the app: slice strings through `text::slice`, and index with `get`. A test module that indexes says so with an `#[expect]`.
- `[profile.dev]` sets `opt-level = 3`, so dev and test builds are optimized: slow to compile, but parsing a full demo stays fast.

### Tests

The `fragbook-*` crates have tests; the Tauri crate and the frontend have none.

```sh
cargo test                                              # all tests
cargo test -p fragbook-core test_json_read_and_write    # a single test by name
cargo test -p fragbook-core test_parser -- --nocapture  # dump the analyser's full output for the fixture demo
DEMO_PATH=/path/to/x.dem cargo test -p fragbook-core test_parser -- --nocapture   # ... for any demo
```

Fixtures live in `crates/core/src/tests/data/demos/`, and test paths are relative to `crates/core/`. `crates/core/tests/logging.rs` is a separate test binary, since `logging::init` installs the process's global logger. CI runs the tests on Linux and Windows. `test_demo.dem` is a real 56 MB POV demo; the other `.dem` entries are deliberately invalid (empty file, random bytes, a directory). `test_local_player_scoreboard` pins the recording player's scoreboard to the values the server kept for them.

`fragbook-app`'s string code (query, autocomplete, offsets) has property tests over random Unicode from `tests::random_text`, with a fixed seed. Its timing (the RCON monitor, debounces) is tested on a current-thread runtime built with `start_paused(true)`, whose clock moves only when every task waits: the lockfile has no `tokio-macros`, so there's no `#[tokio::test]` or `select!` (use `timeout_at`). `crates/app/tests/fixture_demo.rs` runs the shared logic over the fixture demo's summary.

### Runtime files (Linux)

- Logs: stdout and `~/.local/share/com.demomanapp.demoman/logs/logs.log`. Debug builds log at trace level, including each demo command invocation under the `IPC` target. The frontend logs through `@tauri-apps/plugin-log` rather than `console`.
- Parsed-demo cache: `~/.cache/com.demomanapp.demoman/parsed/`, or `parsed-dev/` for debug builds, so that a dev build and an installed release don't delete each other's entries.
- Window size, position and maximized state: `~/.config/com.demomanapp.demoman/.window-state.json`, written by `tauri-plugin-window-state` on a normal exit and shared by dev and release builds. Delete it to get the default size from `tauri.conf.json` back.

## Architecture

### Frontend ↔ backend IPC

All backend functionality is exposed as Tauri commands. Nothing is generated, so one command spans four hand-maintained places:

1. a method of `Backend` (`crates/core/src/backend.rs`) holding the command's body, or a function in another `fragbook-core` module (`rcon`, `steam`)
2. a `#[tauri::command]` function in `src-tauri/src/commands/*.rs` that logs the call and calls it
3. the `tauri::generate_handler![...]` list in `src-tauri/src/main.rs`
4. a typed wrapper in `src/api.ts` — the only file that calls `invoke` (or `listen`, for events)

`Backend` owns the backend's state (the two caches and background analysis), and is the one value Tauri manages. Its async methods need a tokio runtime with timers, since they run file I/O and parses on its blocking pool; Tauri's commands run on such a runtime.

Rust types that cross the boundary are mirrored by hand in `src/demo.ts`. The serialization conventions differ per type and nothing checks them:

- Command arguments are camelCase in JS (`demoPath`) and snake_case in Rust (`demo_path`).
- `Demo` has `#[serde(rename_all = "camelCase")]`. `GameSummary` and everything inside it keep Rust's snake_case field names.
- `SortKey` and `Filter` variants are snake_case. Enums are externally tagged: `{ map_name: "x" }`, `{ not: {...} }`, `{ Kill: {...} }`. The frontend unwraps highlights with `destructureHighlight()`.
- `demo::error::Error` serializes as its display string, so a rejected `invoke` carries a plain string.

### Two tiers of demo data

- **`Demo`** (list view): header fields plus events and tags. `read_demo` reads only the fixed-size demo header and the sidecar JSON, so it is cheap. `DemoMetadataCache` (`demo_cache.rs`) holds these in memory by path for the life of the process, in an `Arc<tokio::sync::Mutex>` in `Backend`. Commands that read or write files go through `Backend::with_demo_cache` (`backend.rs`), which takes the lock with `lock_owned().await` and moves the guard to the blocking pool, so a cold folder listing doesn't hold up the async runtime and commands waiting for the lock don't each hold a thread; the in-memory `get_known_*` commands `lock().await` it. Tag, event, rename and delete operations all go through this cache to keep it in sync with disk. An entry is reused only while the demo keeps the mtime and size (`FileStamp`) that its directory listing saw, so a demo TF2 finished recording is read again; a sidecar edited outside the app shows once the demo itself changes. Setting tags or events re-reads the sidecar on disk rather than trusting the cache, and refuses to replace a sidecar that isn't valid JSON. A rename fails if it would replace another `.dem` or `.json` (renames replace their target on Linux and Windows), and is undone if the `.json` can't follow the `.dem`. A rename to another name of the same file, such as a case change on a case-insensitive drive, goes through a temporary name, since a plain rename between two names of one file does nothing. The `get_known_*` autocomplete commands are computed from whatever the cache currently holds.
- **`GameSummary`** (details view): players, scoreboards and highlights from a full parse by `GameDetailsAnalyser` (`demo/analyser.rs`), a `tf_demo_parser::MessageHandler`. It sees millions of entity updates per demo, so its handlers read props through `entity_props`, never `PacketEntity::props` (which clones every prop, and the whole baseline of an entity entering the PVS), and its per-update maps use `FastHashMap`. `ParsedDemoCache` stores the result on disk as [postcard](https://docs.rs/postcard), at `parsed/<hash of parent dir>/<file stem>.bin` in the app cache dir. An entry is used only if its header (demo path, app version, mtime, file size) still matches. The mtime and size are taken from the open file before the parse reads it (`read_demo_details` returns them as a `FileStamp`), so a demo that changes while it's parsed gets an entry that's already stale.

Every load of a `GameSummary` goes through `GameSummaries` (`game_summaries.rs`), never `ParsedDemoCache` or `read_demo_details` directly, so a demo is parsed at most once at a time. `claim` makes the first caller the `Owner`, which reads the cache, parses on a miss, writes the entry and publishes the result on a `watch` channel; later callers wait on it. Dropping the `Owner` ends the claim whether or not it published, so a panic or an abandoned parse doesn't leave the demo claimed, and its waiters claim it again.

Consequences of the postcard cache:

- postcard is not self-describing, so types reachable from `GameSummary` cannot use serde attributes that depend on self-description (`#[serde(tag = ...)]`, `untagged`, `flatten`, `skip_serializing_if`). This is why `Highlight` is externally tagged. `test_postcard` round-trips a real `GameSummary` to catch violations.
- The cache header's version is the app version plus `analyser::ANALYSER_VERSION` and `ParsedDemoCache::ENTRY_VERSION`. Bump the first whenever the analyser's output changes for the same demo, and the second whenever the entry layout (the header, then the summary, so that the header decodes from the first bytes alone) changes, so stale entries are discarded. A cache entry that fails to decode is logged and re-parsed, but a shape change that still decodes yields garbage. When changing `GameSummary` during development, delete the `parsed-dev/` directory.

The cache's lifecycle (`disk_cache.rs`, `parsed_demo_cache.rs`):

- Several app instances can share the directory: `.dem` is a file association and there is no single-instance plugin. Writes go to a temporary file named by process ID and a counter, then are renamed over the entry.
- At startup, `ParsedDemoCache::clean_up` runs on a low-priority thread and removes entries whose header doesn't decode or has another version, entries not stored under their demo's current key, entries whose demo changed, and temporary files older than an hour. A demo counts as gone only if stat says `NotFound` and its folder still exists, so a library on an unmounted drive isn't wiped. Renaming a demo moves its entry to the new path (`ParsedDemoCache::rename`, kept only if still fresh), so it isn't parsed again; deleting one removes its entry. A missing entry counts as removed.
- `test_cache_key_is_stable` pins one key. If a toolchain or `wyhash` update breaks it, the change is harmless (the cleanup removes entries under old keys): update the constant.

### Background analysis

`background_analysis.rs` parses demos before they're opened, so the details view finds them in the cache.

- **What:** `get_demos_in_directory` passes every demo of the folder it lists (before filtering) to `BackgroundAnalysis::enqueue`. Each demo is queued once per session, newest first, the folder listed last first. Demos modified in the last minute wait until they're a minute old, since TF2 may still be recording them; demos that fail to parse aren't retried that session.
- **Workers:** `clamp(available_parallelism / 4, 1, 2)` dedicated threads, spawned at a lowered priority by `thread_priority::spawn_background` (nice 10 on Linux, below normal on Windows). Never lower a tokio blocking-pool thread: on Linux it can't raise its priority again. Workers load through `GameSummaries` and skip demos the details view is loading. A details request that waits more than 2 s for a worker's parse takes it over (`Waiter::take_over`): the worker's cancel check sees `Owner::wanted`, it gives the demo up, and the request parses it at normal priority. A busy CPU can otherwise slow a nice-10 parse to a crawl.
- **Control:** the backend starts disabled. The `backgroundAnalysis` setting reaches it through `set_background_analysis_enabled` (sent by `BackgroundAnalysisSetting` in `AppShell.tsx`), and `RconProvider` pauses it with `set_background_analysis_paused` before the first ping answers, and from a successful ping until three in a row fail. It publishes the pause the backend last confirmed, with its reason, through `AnalysisPauseContext`, which `BottomBar` reads. Both take effect within one packet: `read_demo_details` checks a cancel flag after each megabyte read and each packet parsed, and an abandoned demo caches nothing and goes back into the queue. The two setters are synchronous commands, which Tauri runs in order on the main thread, so the last call wins. Renaming or deleting a demo lets its path be queued again (`forget`, after the cache entry is moved or removed, so a demo re-queued at the old path doesn't lose its new entry), and so does a worker finding a queued demo gone (`Analysed::Gone`). The latter covers a listing that queues a path after a concurrent rename or delete forgot it, since `enqueue` runs outside the `DemoMetadataCache` lock.
- **Progress:** a reporter thread emits the `background-analysis-progress` event (`{ left }`) at most every 500 ms and always sends the last state, going by a revision counter rather than comparing values; demos waiting out their minute don't count in `left`; `get_background_analysis_status` returns the same for a view that missed it. These are the app's only Tauri events, and `listen` lives in `src/api.ts` like `invoke`. The demo list's `BottomBar` subscribes before fetching the status, and shows the count only after it has been non-zero for a second, since re-checking a folder that's already cached takes a moment.
- **Locks:** the queue's `Mutex` and `Condvar` hold every condition a worker waits for; the `running` atomic only mirrors them for the per-packet check. Never hold the queue lock or the `GameSummaries` lock across a parse, file I/O or an `emit`, nor both together.

### Scoreboard reconstruction

A demo holds only what the server sent the recording client, so `demo/analyser/scoreboard.rs` merges three sources per player (its module docs list which stat comes from where):

- **`CTFPlayerResource` arrays**, sent to every client including SourceTV and refreshed about once a second. Kills, deaths and points are match totals; damage, healing, bonus points and the support components are per-round and are summed across resets.
- **Game events** for assists, captures, defenses, buildings, dominations, revenges, headshots, backstabs, ubers and teleports. Some servers (Uncletopia) don't send `player_chargedeployed`/`player_teleported` to SourceTV; then ubers and teleports are inferred from medigun and teleporter props.
- **`m_ScoreData`** on `CTFPlayer`: the server's exact totals, but absent from SourceTV demos and, in POV demos, refreshed for other players only when they enter the recorder's PVS. It only corrects event counts for what events missed (time before recording, payload escort points).
- **Points** (`m_iTotalScore`) are a fixed formula of the other stats (`CTFGameRules::CalcPlayerScore`). On payload maps, the points the other stats don't explain are payload escort captures, which no client is told about. This only works for players whose whole match is in the demo, which only the resource's first full update can tell: later updates omit values equal to the baseline (0).

The game's counting rules matter: on Valve matchmaking servers (`m_nMatchGroupType` 2–8) nothing counts outside `GR_STATE_RND_RUNNING` (neither humiliation nor sudden death), a restart (e.g. after waiting for players) resets everyone to 0, and a reconnect resets one player on the server. Snapshots of `m_ScoreData` are compared with events about a second late, because the server value can arrive before the event that changed it. Rounds end with `teamplay_round_win` only: `teamplay_round_stalemate` starts sudden death, which is part of the round. An arena round is in the stalemate state from start to end, without that event. The round state also reads running during warm-up, which `m_bInWaitingForPlayers` marks: before a match, and on tournament servers again after it.

Players are keyed by user ID. Entity slots are reused by late joiners, so slot lookups must go through `Players::by_entity_id` (the current occupant), never a search over all players. The TF2 server code that defines these stats (`CTFGameStats`, `CTFGameRules::CalcPlayerScore`) is in Valve's `source-sdk-2013` repository under `src/game/{server,shared}/tf/`.

STV detection: `ServerInfo.stv` during a parse; `is_stv_header` (client name `SourceTV Demo`) for the header-only list view.

### Sidecar JSON

Events (bookmarks, killstreaks) and tags live in `<name>.json` next to `<name>.dem`. `write_events_and_tags` reproduces the formatting TF2 uses for this file (tab indentation; `test_json_read_and_write` asserts a byte-identical round trip) and deletes the file when both lists are empty. It writes through `disk_cache::write_atomically` (a temporary file, synced to disk and renamed over the sidecar), since a half-written sidecar would be invalid, and an invalid one blocks every later tag or event change. Rename and delete must move or remove the `.json` together with the `.dem`.

### Search filters

Sorting and filtering run in Rust (`demo.rs`): filters of the same kind are OR-ed, different kinds are AND-ed, and `Not` excludes. The query language (`type:`, `event:`, `name:`, `map:`, `player:`, `tag:`, `has:`, a `!` prefix to negate, quotes and backslash escapes, everything else free text) is tokenized in `src/routes/demos/demoDir/KeyValueQueryLanguage.tsx`, and for the native apps in `crates/app/src/query.rs`.

Adding a filter key touches `filterKeys` in that file, `tokenToDemoFilter` and `filterPatterns` in `demoDir/index.tsx`, `DemoFilter` in `src/demo.ts`, `FilterKey` in `query.rs`, `KnownValues` or `fixed_values` in `crates/app/src/autocomplete.rs`, and `Filter`/`Filters` in `demo.rs`.

### RCON

"Play demo" sends `playdemo` to a running TF2 over RCON. `send_rcon_command` opens a new connection to `localhost:27969` on every call, and gives TF2 30 s to answer: it serves RCON from its main thread, so a map or demo it's loading delays the answer. `RconContext` polls `echo ping` every 5 seconds to drive the connection indicator, one ping at a time, with the password debounced so that typing one doesn't send a failed login per keystroke. A password changed while a ping waits is tried as soon as that ping answers, and that answer is dropped. The raw RCON console route (`/rcon-console`) is linked only in dev builds. `fragbook-app`'s `rcon_monitor` does the same for the native apps, and `play::playdemo_command` refuses paths with a `"` (TF2's tokenizer has no escape for one), a line break (its command buffer splits commands there even inside quotes), or more than 499 bytes (the tokenizer skips commands of 511 bytes or more).

### Shared native UI code

`fragbook-app` holds everything the GTK and WinUI apps share that isn't drawing, ported from `src/` with its behaviour and edge cases as tests. Until the Tauri app is deleted, rules that both implement (the search language, kill-feed sentences, the tag and selection rules, the RCON pings) live in TypeScript and in Rust, and a change meant for both has to land twice.

- **Pure functions**, one module per concern, each documenting its rules: `query` and `autocomplete` (the search field), `timeline`, `describe` and `players` (the details view), `selection`, `tags`, `bookmarks`, `validate`, `play`, `progress`, `list` and `batch`. Models keep byte offsets into text; `text` converts them to characters (GTK's `Editable`) and UTF-16 (WinUI), and clamps out-of-range ones. An autocomplete suggestion is the whole new query and caret, and a caret of `None` completes the last token, which is all Windows' text field allows. `describe` turns a highlight into `Segment`s that both UIs render, so each sentence is written once; it reads capture point names from `src/assets/translations/capture_points.json`.
- **`Services`** is what the native apps' screens use: the `Backend` on a multi-threaded tokio runtime of its own (`spawn` returns a `JoinHandle` any executor can await), the settings, and the RCON monitor. Changing state is published as `watch::Receiver`s. Settings changes go through one writer thread, so they apply in the order `update_settings` is called. Dropping `Services` joins that thread, so changes made are written, then shuts the runtime down without waiting, since a details-view parse can't be cancelled. Only native apps create one: inside the Tauri process it would ping TF2 with a password it doesn't have, a failed login every 5 s, and fight React over the pause.
- **Settings** (`settings.rs`): `settings.json`, or `settings-dev.json` for debug builds, in `paths::config_dir()`, with `StoreSchema`'s keys (`enableLocationOverlay` dropped) plus a `version`. The file holds the RCON password, so nothing may overwrite what it held: fields are read one by one (a bad one falls back alone, unknown keys are written back), and the file is copied aside before an invalid field or a newer version's layout is overwritten. A file that isn't a JSON object is moved aside. Copies are `settings.json.<kind>-<time>-<pid>-<n>` and never replace a file. Instances share the file, so every read-modify-write holds `settings.json.lock`. A new file carries `"firstLaunch": true` until the UI has asked about importing DemoMan's settings; the RCON monitor doesn't ping until then, since TF2 may run with DemoMan's password. `demoman_import` (Linux only) reads those from a temporary copy of WebKitGTK's localStorage, an SQLite `ItemTable` in WAL mode whose values are the stored JSON in UTF-16LE, so that SQLite creates nothing beside DemoMan's files.
- **Screens** (`screens.rs` and `screens/`): the Elm-style models of the pages and dialogs. `App` holds the stack of pages, the dialogs that belong to no page and a `Context` every page sees (settings, RCON status, pause, progress). `App::update(msg, now)` returns `Effect`s as data: `Request`s (`request.rs`), which `Services::run` turns into `Reply`s that come back as `Msg::Reply` to the page that asked, and `UiEffect`s only a toolkit can carry out (clipboard, links, folder picker, "set text and caret", toasts). Pages get IDs that are never reused, and messages and replies for a popped page are dropped; loads carry generations, so a reply to an older one is dropped too. Time is passed in, and `next_deadline` says when the debounces want a `Msg::Tick`. The toolkit pops pages itself and reports `Msg::Popped`. A change to demos on disk makes the other pages refresh (`Command::DemosChanged`). Settings changes are `SettingsChange` values.
- **`fragbook-assets`** embeds the images, in a crate of its own so that `fragbook-app`'s tests don't link 27 MB. Its build script reads them from `src/assets/`, generates a sorted thumbnail table, and cuts each kill icon out of its sprite sheets (one PNG per theme) at the places `crates/assets/kill_icons.tsv` lists. That table replaces `KillIconData.tsx` for the native apps, so a new icon goes into both. Deleting `src/` means moving `src/assets/` and updating `crates/assets/build.rs`, `crates/assets/src/lib.rs` and the `include_str!` in `describe.rs`.

### The GTK app

`crates/gtk/` draws `fragbook_app::screens` with plain gtk-rs and libadwaita (no Relm4), with GTK 4.14 and libadwaita 1.5 (GNOME 46) as the floor: newer APIs need a feature check.

- **Loop** (`app.rs`): widgets and the tasks that forward `Services`' `watch` receivers send `Msg`s on an `async-channel`. A future on GTK's main thread takes every message waiting, runs `update` for each, renders once (`ui.rs`), then carries out the effects and sets one timer for `next_deadline`. Callbacks only send messages: they never touch the app's state, which the loop holds in a `RefCell`. Debug builds trace every message under the `msg` log target, settings redacted, since they hold the RCON password. `main` takes the state back after `run` returns, so that dropping `Services` writes the settings changes still queued.
- **Layout** is Blueprint in `crates/gtk/ui/`, compiled by `build.rs` and bundled with `data/style.css` (which libadwaita loads by itself) into a GResource under `/io/github/dachshund7/Fragbook`. Each `.blp` is a composite template with a small GObject subclass; a page's `render` sets what changed. Lists, the search popover and dialog contents are built in code.
- **Pages** carry their ID as their `AdwNavigationPage` tag, so a pop by the back button, Escape or a swipe maps back to `Msg::Popped`. `Ui::render_stack` pops the pages the model dropped and pushes the new ones; the first render replaces the stack without an animation.
- **Text fields own their text and caret**: the model gets `Edited { text, caret }` (a byte offset), and only a completion sets the entry back. Search filters are coloured with Pango attributes that don't change glyph widths. The completion popover is neither focusable nor autohiding, so typing stays in the entry; a capture-phase key controller handles the arrows, Return, Tab and Escape.
- **The demo list** is a `gtk::ListView` over a `gio::ListStore` of `DemoItem`s. A new list is spliced in between the ends it shares with the old one (compared with `Arc::ptr_eq`, since the cache hands out the same `Arc<Demo>`s), which keeps the rows and the scroll position. A row follows its item's `selected` property. Don't touch the list's own widget around a row (`row.parent()`) while binding it: GTK 4.22 crashes in `gtk_widget_set_state_flags`.
- **Widgets whose state the model owns** (check and toggle buttons, the view stack's tab) are set during a render with a `rendering` flag up, which their `toggled` or `notify` handlers check, so that a render doesn't come back as a click (the tri-state "All" box of the timeline would otherwise toggle itself). Clicks on a `ListBox` row arrive as the list's `row-activated`; the row's own `activate` is only the keyboard binding.
- **Icons** that Adwaita lacks (`tag-symbolic`) are SVGs in `data/icons/`, which GTK finds under the resource path's `icons/`. So is the app icon, `data/icons/scalable/apps/io.github.dachshund7.Fragbook.svg`, which the About dialog and the window (`set_default_icon_name`, for X11) show without the app being installed, and which the tarball installs into `hicolor`. `style.css` uses colours that read on light and dark: libadwaita 1.5 has no media queries, and later releases deprecate `style-dark.css`. GTK's CSS has no `ch` unit.
- **Dialogs that may stay open** (rename, delete, add folder) are `Alert` (`alert.rs`), an `AdwDialog` laid out like an alert, not `AdwAlertDialog`: with `can-close` off, the latter attempts to close both before and after emitting a response, so Escape can't be told from a button. Dialogs follow their model: built when it opens one, closed with `force_close` when it drops it. A page's dialogs are closed before its view is dropped (`close_dialogs`), since a page can go in the same update that ends its dialog, as a delete from the details page does.
- **Window size** is kept in `window-state.json` (`window-state-dev.json` for debug builds) in the config directory, apart from the settings, and saved on the close request; GTK 4 can't place windows. Ctrl+W and Ctrl+Q close the window (`window.close`), Ctrl+, opens the settings.
- **Running it headless**: under Xvfb, with `XDG_CONFIG_HOME`, `XDG_CACHE_HOME` and `XDG_DATA_HOME` pointing at a scratch directory and `GSETTINGS_BACKEND=memory`, so that it doesn't touch the real settings or caches. Its RCON monitor still pings `localhost:27969` with the scratch settings' password, a failed login if TF2 is running there. `xwd -root` misses popovers and menus (32-bit windows, without a compositor); capture them with `xwd -id`. Symlinked demos aren't listed (`DirEntry::metadata` doesn't follow links), but a truncated copy of the fixture demo lists fine.

### Frontend conventions

- **Routing** (`src/routes/router.tsx`): a react-router data router. Filesystem paths in route params are base64url of their UTF-8 bytes: link with `demoDetailsUrl` or `demoDirUrl`, read with `decodePathParam` (all in `src/util.ts`). Plain `btoa` throws on characters above U+00FF, and its `/` would split the param. The index loader redirects to `/demos`, or straight to the details view when the app was launched with a `.dem` file argument.
- **View state lives in history**: state that must survive back/forward navigation (search query, sort, active tab, scroll position) is kept in `location.state` through `useLocationState` (re-renders) or `useLocationRef` (does not), not `useState`. `useLocationState` navigates to the same URL with `defaultShouldRevalidate: false`, so it doesn't run the route's loaders again. The dev-only "Enable location overlay" setting displays it for debugging.
- **Header**: each route renders its own header content into the shell with `<HeaderPortal center={...} right={...} />` from `src/AppShell.tsx`.
- **Settings**: `useStore(key)` over `localStorage`, typed by `StoreSchema` in `src/store.ts`. A new setting needs an entry in the schema, in `storeDefaults` and in `storeValidators`. The backend cannot read settings, so values such as the RCON password are passed as command arguments.
- **Modals**: Mantine context modals registered in `src/modals/index.tsx`. Each modal file exports an `openXModal()` helper for callers.
- **Refreshing after mutations**: the demo list refetches when its `revision` counter is bumped through `onDemosChanged`; the details route calls `revalidator.revalidate()`.
- **Styling**: CSS modules beside their components (class names are exposed camelCase-only), processed by `postcss-preset-mantine`. `@/` aliases `src/`.
- **Assets**: map thumbnails resolve by filename from `src/assets/map_thumbnails/`, dropping trailing `_suffix` segments until one matches (`cp_process_f5` → `cp_process.png`), so adding a thumbnail means adding a PNG. Kill icons are sprite sheets indexed by the coordinate table in `src/components/KillIconData.tsx`.
- `src/globalExtensions.ts` adds `Array.prototype.intersperse`, `Array.prototype.indexOfMax` and `String.prototype.splitAt` globally.

## Releases

The app version is `version` under `[workspace.package]` in the root `Cargo.toml`, which every crate inherits; the one in `package.json` is unused. Pushing to the `release` branch runs `.github/workflows/release.yml`, which builds Linux and Windows bundles and creates a draft GitHub release tagged with that version. Release notes are grouped by PR label (`changelog:highlight`, `changelog:feature`, `changelog:fix`, `changelog:hidden`).
