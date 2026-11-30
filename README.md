<p align="center">
  <img src="./crates/gtk/data/icons/scalable/apps/io.github.dachshund7.Fragbook.svg" height="128" alt="">
</p>

<h1 align="center">Fragbook</h1>

<p align="center">A demo manager for Team Fortress 2, for Linux and GNOME.</p>

<p align="center">
  <a href="https://github.com/dachshund7/fragbook/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/dachshund7/fragbook/ci.yml?branch=main&label=CI"></a>
  <a href="LICENSE.txt"><img alt="License" src="https://img.shields.io/github/license/dachshund7/fragbook"></a>
  <a href="https://claude.com/claude-code"><img alt="Claude" src="https://img.shields.io/badge/Claude-D97757?logo=claude&logoColor=fff"></a>
</p>

Fragbook keeps every demo you record in one library: what happened in each, who played in it,
your bookmarks and tags, and which ones you've watched. Search it, open a demo to see its
scoreboard and its timeline, and play it in TF2 with a click.

It's a fork of [DemoMan](https://github.com/DemomanApp/DemoMan), rewritten as a native GTK 4 and
libadwaita app. A native Windows app is planned.

# Features

- **One library of all your demo folders**, kept up to date as TF2 records demos and as you
  rename or delete them, and searched and sorted as one list
- **Search** by map, server, players, the classes they played, tags, bookmarks, folder, date,
  length and more, with `OR`, `-` to leave out, and parentheses:
  `player:76561197970669109 class:medic recorded:-30d -tag:watched`. See the
  [search syntax](https://github.com/dachshund7/fragbook/wiki/Search-syntax), which the app's
  Search Syntax page also explains
- **Scoreboards** for every player and every round, rebuilt from everything the demo holds,
  SourceTV demos included
- **A timeline** of kills, airshots, drops, killstreaks, captures, chat and more, which can be
  narrowed to some players
- **Bookmarks** to add, edit and delete, beside the ones TF2 records
- **Tags**, on one demo or on a selection of them
- **Playing demos** in a running TF2 over RCON, or by copying the `playdemo` command, and a
  history of the demos you've played, which you can search and mark as you go
- **Background analysis**, which reads your demos ahead of time at a low priority, so that their
  details open at once, and which pauses while TF2 runs
- **Light and dark styles**, and layouts for narrow windows

# Screenshots

![The library: every demo of the folders you added, in one list](crates/gtk/data/screenshots/library.png)

*The library, with every demo of your folders in one list*

![A demo's details page, on the Players tab, with both teams' scoreboards](crates/gtk/data/screenshots/details-players.png)

*A demo's details: the teams' scoreboards*

![A demo's details page, on the Timeline tab, with kills, an airshot and a capture](crates/gtk/data/screenshots/details-timeline.png)

*The timeline of kills, airshots, captures and more, filtered by kind or by player*

# Installation

Fragbook needs GTK 4.14 and libadwaita 1.5 or later, as in GNOME 46 and later: Ubuntu 24.04,
Fedora 40, Debian 13 and newer.

Download `fragbook-<version>-x86_64-linux.tar.gz` from the
[latest release](https://github.com/dachshund7/fragbook/releases/latest). It runs from wherever you
unpack it:

```sh
tar -xzf fragbook-*-x86_64-linux.tar.gz
fragbook-*/bin/fragbook
```

To add it to the menu and open `.dem` files with it, unpack it into `~/.local` instead:

```sh
tar -xzf fragbook-*-x86_64-linux.tar.gz -C ~/.local --strip-components=1
update-mime-database ~/.local/share/mime
update-desktop-database ~/.local/share/applications
```

## Coming from DemoMan

On its first launch, Fragbook offers to import DemoMan's settings: your demo folders, the RCON
password and your preferences. It keeps its own settings, library and caches, so DemoMan keeps
working beside it. Tags and bookmarks live in the `.json` next to each demo, as TF2 and DemoMan
keep them, so both apps see the same ones.

## Playing demos over RCON

To play a demo with a click, TF2 has to accept RCON from Fragbook. Set Up RCON, in the main menu,
gives the launch options to add to TF2 in Steam
(`-usercon +rcon_password … +sv_rcon_whitelist_address 127.0.0.1 +ip 0.0.0.0 +hostport 27969
+net_start`) and tests the connection. The whitelist keeps TF2 from blocking RCON from your
computer after failed logins, as with a mistyped password, until it restarts.
Without them, Fragbook can copy the `playdemo` command for TF2's console instead. The wiki's
[Playing demos over RCON](https://github.com/dachshund7/fragbook/wiki/Playing-demos-over-RCON)
explains the options, and what to do when the connection fails.

# Building

You need [Rust](https://rustup.rs/) (the current stable release), GTK 4.14 and libadwaita 1.5 or
later with their development files, and
[blueprint-compiler](https://gitlab.gnome.org/GNOME/blueprint-compiler) 0.22.2 exactly (set
`BLUEPRINT_COMPILER` to use a copy that isn't on the `PATH`). Then:

```sh
cargo run -p fragbook-gtk              # run the app
cargo run -p fragbook-gtk -- demo.dem  # open a demo's details
cargo test                             # run the tests
```

Before committing, run the checks that CI runs:

```sh
cargo fmt --check && cargo clippy --all-features --all-targets -- -D warnings && typos
```

`AGENTS.md` describes how the code is laid out and the rules it keeps, and `RELEASING.md` how a
release is made.

# Contributing

Bug reports and ideas are welcome in the [issues](https://github.com/dachshund7/fragbook/issues).

A map without a thumbnail shows a placeholder. To add one, put a 320×180 PNG named after the map,
such as `cp_process.png`, in `crates/assets/map_thumbnails/`; it's used for the map's versions
too, such as `cp_process_f12`. The wiki's
[Contributing a map thumbnail](https://github.com/dachshund7/fragbook/wiki/Contributing-a-map-thumbnail)
has the details.

# Acknowledgements

Fragbook is built on [DemoMan](https://github.com/DemomanApp/DemoMan) and its contributors' work,
whose map thumbnails and icons it uses, and on
[demostf/parser](https://codeberg.org/demostf/parser/), which reads the demos.

# License

Fragbook is [free software](https://www.gnu.org/philosophy/free-sw.html) released under the
[GNU GPLv3](LICENSE.txt), as DemoMan is.
