# Changes

All notable changes to this project will be documented in this file.

## [unreleased]

Fragbook's first release, a fork of DemoMan 2.2.0 that replaces its app with a native one for
Linux and GNOME.

### Added

- Recording part of a demo to an MP4, from a bookmark, a highlight of the timeline or the play
  menu: TF2 plays the demo and records the clip at 60 frames a second, in its window's size or
  scaled down to 1080p or 720p for a smaller file (the dialog remembers which), and the clip
  goes to `Fragbook` in your Videos folder, as `~/Videos/Fragbook`. A SourceTV demo's clip can
  follow a player. It needs TF2 running with RCON, as the play button does, and ffmpeg with
  libx264. Linux only
- A library of every demo folder you add, searched and sorted as one list, rather than one folder
  at a time. It follows the demos as they're recorded, renamed or deleted, by TF2 or a file
  manager too, and a folder on a drive that isn't plugged in keeps its demos, hidden until the
  drive is back. Each row says how long ago its demo was recorded, and which folder it's in when
  there's more than one
- A new search language: words side by side all match (`AND` says so too), `OR` takes either,
  `-` or `NOT` leaves out, and parentheses group, as in `map:upward OR map:badwater -tag:scrim`.
  Its fields are `name:`, `map:`, `server:`, `client:`, `player:` (anyone in the demo, by any
  name they had or by SteamID), `class:` (with a `player:`, the class that player played),
  `chat:` (what a player said), `tag:`, `bookmark:`, `folder:`, `recorded:` (`recorded:2026`,
  `recorded:-30d`, `recorded:<2026-06`), `length:` (`length:>20min`), `size:`, `type:` and
  `has:`, and the counts `kills:`, `deaths:`, `assists:`, `ubers:`, `headshots:`, `backstabs:`,
  `dominations:`, `airshots:` and `streak:` (the most kills in one life), as in
  `client:me streak:>=10`, and `kill:`, a kill a player made, by its weapon as the kill feed or
  the game names it, the victim's class, or `drop` or `airshot`: `kill:(backstab medic)` is one
  kill, a backstab of a Medic, and most reskins, which have the icon of the weapon they're of,
  are found by their own names, as in `kill:"festive knife"`. In `player:( … )`, which is one
  player, they're all about that player: `player:(class:sniper kills:>=30)`. `airshots:`,
  `streak:` and `kill:` leave the warm-up out, as the scoreboard does
- Completions and checks in the search field. Tab completes names and values, and opens a list
  only when there are several, so that it doesn't cover the demos while you type. A player,
  found by their name or the start of their SteamID in any form, completes to their SteamID3,
  which finds every demo of theirs whatever name they had. The field colors what it reads as
  syntax, turns red and says what's wrong with a search, with "did you mean" for a mistyped
  field, and **Search Syntax** explains it all
- Map and Player pickers beside the search, which put the map or player picked into the search,
  as `map:=cp_process_f5` or `player:=[U:1:22202]`, in place of the one it had, and take it out
  again with **Any Map** or **Any Player**, or by picking it again
- A demo opened from a search for chat, kills, airshots or streaks, such as `chat:gg`,
  `player:me kill:airshot` or `client:me streak:>=5`, opens on its timeline showing only what the
  search found: the lines, the kills, the airshots, and the kills of each streak of 5 or more.
  Turning its **Search Matches** button off shows the rest of the timeline again, with the
  matches marked, keeping the one you were at in view
- A demo opened from a search for players, such as `player:=[U:1:22202]` or `class:sniper`, shows
  the player it found on its players tab, rather than the one who recorded it: of several, the
  one the search names first, and of those that one term finds, the recorder if they're one, else
  the one with the most points
- Keys: in the library, Ctrl+F puts the cursor in the search, Ctrl+A selects every demo listed
  (or first the search's text, if it isn't all selected), Delete deletes the selected demos, and
  Escape deselects them. On a demo's timeline, Ctrl+F puts the cursor in the timeline's search
- Background analysis: demos are parsed ahead of time, at a low priority, so that their details
  open at once and the players in them can be searched for. It pauses while TF2 is running, and
  can be turned off in the settings
- A history of the demos you play from Fragbook, over RCON or with a copied command. The details
  page says how often and when each was played, `has:played` finds them, and demos can be marked
  as played or unplayed, one at a time or a selection at once. A demo keeps its history when it's
  renamed or moved
- Light and dark styles, following the system's or chosen in the settings
- On the first launch, Fragbook offers to import DemoMan's settings (its folders, RCON password
  and preferences), or else adds TF2's demo folder
- A **Copy SteamID** button for a player, in the players tab
- Sorting the players tab's tables by a column, with a click on its header, and the other way
  with another. Both teams sort by the same column, the numbers the most first and the names
  from A. Players tied on the column are listed by points, then by name, rather than in no
  particular order. Players' names sort as file names do, there, in the timeline's players menu
  and in a clip's **Follow** list: whatever their capitals, accents and styled letters, with the
  numbers in them in order
- Ubers in the timeline, under a category of their own: who deployed one, on whom, and with which
  medigun, where the demo says. Most servers tell every player of every uber; a POV demo from
  one that doesn't has those of the medics in view, and on servers in tournament mode every
  medic's
- Layouts for narrow windows, as on tiling window managers
- A tarball for Linux, `fragbook-<version>-x86_64-linux.tar.gz`, which runs from wherever it's
  unpacked, and, unpacked into `~/.local`, adds Fragbook to the menu and opens `.dem` files with
  it

### Changed

- Fragbook is a native GTK 4 and libadwaita app, rather than DemoMan's web view. It needs GTK 4.14
  and libadwaita 1.5 or later, as in GNOME 46. It keeps its settings, library and caches apart
  from DemoMan's, in `~/.config/fragbook`, `~/.local/share/fragbook` and `~/.cache/fragbook`, so
  that the two can be used side by side
- Scoreboards are rebuilt from every source a demo has, following the game's own counting rules.
  SourceTV demos, which showed zeros, have every stat, and in POV demos the other players' stats
  are current rather than as of when they were last in view. Late joiners get their own stats
  rather than those of whoever left their slot, a player who reconnects keeps the kills and
  deaths they made, which some servers set to hundreds as they rejoin, a death right before
  leaving and the last kill before the recording ends count, pushing the payload counts as
  captures, sudden death is part of its round, warm-ups aren't rounds, arena rounds count, and
  class and team playtime count the lives spent out of view. Checked against the server's own
  values for the recording player in 50 POV demos, every stat matches but one damage value
- Drops are judged as the game judges them, only for medics with a full charge or a Vaccinator
  chunk, and most of those DemoMan missed are found. Dead Ringer feign deaths are marked in the
  timeline, and don't end the spy's life
- The timeline's search finds any highlight, not only chat, by what it says: its players, chat,
  capture points, and for a kill its weapon, as `kill:` names them, and the victim's class, as in
  `scattergun medic`. Its categories are in one menu rather than a row of checkboxes, and when
  the filters leave nothing, **Reset Filters** shows everything again
- The timeline's players menu lists the players by team, with their classes, and has a search for
  a long list. Its button names the player picked, and **All Players** takes every pick out. Both
  of the timeline's menu buttons are filled while they leave highlights out, and keep their
  width, so their menus stay put under the pointer
- A row's count of bookmarks, its tooltip and the sort by it, **Number of bookmarks** (**Number
  of events** before), leave out the killstreaks TF2 marks, as `has:bookmarks` does. The demo's
  **Bookmarks** tab still lists them
- Demos parse about twice as fast
- Tag and bookmark changes are made to the demo's `.json` as it is when they're saved, so that
  bookmarks TF2 or another window added in the meantime stay, and a demo's page shows those
  changes as they're made
- A play over RCON is recorded only once TF2 says it started the demo
- The settings, which hold the RCON password, can be read by your account only
- An RCON password typed in the settings can have only letters, digits, `-`, `_` and `.`, and
  can't start with `-`, since the launch options **Set Up RCON** gives hold it as it is, and a
  space, a `;` or a `"` broke them. One imported from DemoMan is kept as it was

### Fixed

- Tagging a demo, or editing its bookmarks, could delete the bookmarks TF2 wrote while recording
  it
- Renaming a demo to the name of another replaced that demo. The rename fails now, and one whose
  `.json` can't follow the demo is undone
- Demos with a dot in their names, such as `match v1.2.dem`, were left out of the list or showed
  another demo
- Sorted by file name or map name, every name that starts with a capital letter came before the
  others, and `demo10` before `demo2`. Names sort as the search reads them now, whatever their
  capitals and accents, with the numbers in them in order. So do the search's completions, the
  Map picker and the tag lists, which put `koth_product_rc10` before `koth_product_rc8`
- A folder with letters beyond Latin-1 in its path, such as `/home/иван/demos`, crashed the
  folder list
- Clearing the tags of a demo without a `.json` failed
- A demo's last round, still running when the recording ended, had no tab
- A player who left where the demo has no disconnect event for them had a round tab, all zeros,
  for each round after
- A `.json` half written, as when the app crashed while saving it, blocked every later change of
  the demo's tags and bookmarks; it's written in full or not at all now
- A path too long for TF2's console, which TF2 ignored, is refused with a message
- A name change showed in the timeline as a chat line from the old name, "old: new". It reads
  "old changed name to new" now, with the player joins, and the timeline also shows the changes
  the chat doesn't announce: a server renaming a player, and a reconnect under another name
- In POV demos, kills of players who had blast jumped out of view and landed could be marked as
  airshots
- The time of a life that ended in a respawn rather than a death, as changing class or loadout in
  a respawn room does, wasn't counted: the players tab could leave out a class someone played, or
  put them on the wrong team, and `class:` miss the demo
- Deleting a demo moved a folder named like its `.json` to the trash with it, or failed once the
  demo was gone, and left a `.json` that was a broken link behind
- With a wrong RCON password, the connection check got TF2 to block RCON from your computer
  20 seconds in, until TF2 restarted, even once the password was right, and for every other
  tool using RCON too. The launch options **Set Up RCON** gives now exempt your computer
  (`+sv_rcon_whitelist_address 127.0.0.1`): copy them into TF2's again. With the launch options
  set up before, Fragbook tries a password TF2 refused once, and again when TF2 restarts, when
  the password changes, or once **Test Connection** gets in with it, as after setting it in
  TF2's console, and when TF2 has blocked it, it says how to lift that

### Removed

- DemoMan's packages, the Debian package, the AppImage and the Windows installer: Fragbook comes
  as a tarball for Linux, and a native Windows app is planned
- DemoMan's search language, such as `!tag:scrim`, which the new one replaces (`-tag:scrim`). Its
  `event:` is `bookmark:`, and its `has:events` is `has:bookmarks`, which leave out the
  killstreaks TF2 marks in a demo's `.json`, as the search does everywhere: `streak:` finds
  streaks, any player's
- Automatic updates
