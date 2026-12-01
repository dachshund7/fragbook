//! Tests of the library: scans, writes and searches

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use tempfile::TempDir;

use super::{Folder, KnownPlayer, Library, SearchResult};
use crate::{
    demo::{
        FileStamp, Fingerprint, SortKey,
        analyzer::{GameSummary, PlayerSummary, UserId},
        read_fingerprint,
    },
    parsed_demo_cache::ParsedDemoCache,
    plays::PlayStats,
    search::Query,
    tests::{
        make_old, make_stv_header, set_modified, test_demo_header,
        test_demo_header_with_server_name,
    },
};

const WATSON: &str = "76561197960278073";

struct Fixture {
    dir: TempDir,
    folder: String,
    library: Library,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("demos");
        fs::create_dir(&folder).unwrap();
        let library = Library::open(&dir.path().join("library.db"), dir.path()).unwrap();
        Self {
            folder: folder.to_str().unwrap().to_owned(),
            dir,
            library,
        }
    }

    /// A demo of the folder: the fixture demo's header, which is all the library reads of it
    fn demo(&self, name: &str) -> String {
        self.demo_of(name, &test_demo_header())
    }

    /// A demo of the folder that starts with `bytes`
    fn demo_of(&self, name: &str, bytes: &[u8]) -> String {
        let path = Path::new(&self.folder).join(name);
        fs::write(&path, bytes).unwrap();
        make_old(&path);
        path.to_str().unwrap().to_owned()
    }

    fn folders(&self) -> Vec<Folder> {
        vec![Folder {
            path: self.folder.clone(),
            label: "Demos".into(),
        }]
    }

    fn scan(&self) {
        self.library
            .scan(std::slice::from_ref(&self.folder))
            .unwrap();
    }

    fn search(&self, query: &str) -> SearchResult {
        self.search_with_plays(query, &HashMap::new())
    }

    fn search_with_plays(
        &self,
        query: &str,
        plays: &HashMap<Fingerprint, PlayStats>,
    ) -> SearchResult {
        self.library
            .search(
                &Query::parse(query),
                &self.folders(),
                SortKey::Name,
                false,
                0,
                &version(),
                Some(plays),
            )
            .unwrap()
    }

    /// The names of the demos `query` finds
    fn find(&self, query: &str) -> Vec<String> {
        self.find_with_plays(query, &HashMap::new())
    }

    fn find_with_plays(&self, query: &str, plays: &HashMap<Fingerprint, PlayStats>) -> Vec<String> {
        self.search_with_plays(query, plays)
            .hits
            .into_iter()
            .map(|hit| hit.demo.name.clone())
            .collect()
    }

    fn set_parsed(&self, path: &str, stamp: FileStamp, version: &str) {
        self.set_parsed_as(path, stamp, version, summary());
    }

    fn set_parsed_as(&self, path: &str, stamp: FileStamp, version: &str, summary: GameSummary) {
        self.library
            .set_parsed(
                Path::new(path),
                stamp,
                Arc::new(summary),
                version.to_owned(),
            )
            .recv()
            .unwrap();
    }
}

fn stamp(path: &str) -> FileStamp {
    FileStamp::of(&fs::metadata(path).unwrap())
}

fn version() -> String {
    ParsedDemoCache::version()
}

/// A summary of a match on a named server, in which Watson played Medic and the recorder Spy
fn summary() -> GameSummary {
    let mut medic = [0; 9];
    medic[4] = 10_000;
    let mut spy = [0; 9];
    spy[7] = 10_000;
    GameSummary {
        local_user_id: UserId::from(2u16),
        server_name: "Uncletopia | Seattle | 1".into(),
        interval_per_tick: 0.015,
        players: vec![
            PlayerSummary {
                name: "Watson".into(),
                names: vec!["Dr. Watson".into(), "Watson".into()],
                steam_id: WATSON.into(),
                user_id: UserId::from(1u16),
                time_on_class: medic,
                ..PlayerSummary::default()
            },
            PlayerSummary {
                name: "Sherlock".into(),
                names: vec!["Sherlock".into()],
                steam_id: "76561197970669109".into(),
                user_id: UserId::from(2u16),
                time_on_class: spy,
                ..PlayerSummary::default()
            },
        ],
        ..GameSummary::default()
    }
}

#[test]
fn test_a_scan_adds_changes_and_removes_demos() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    let b = fixture.demo("b.dem");
    fixture.scan();
    assert_eq!(fixture.find(""), ["a", "b"]);
    // The header's fields
    assert_eq!(fixture.find("map:process client:narcha"), ["a", "b"]);

    // A sidecar written outside the app
    fs::write(Path::new(&a).with_extension("json"), r#"{"tags":["pub"]}"#).unwrap();
    fixture.scan();
    assert_eq!(fixture.find("tag:pub"), ["a"]);

    fs::remove_file(&b).unwrap();
    fixture.scan();
    assert_eq!(fixture.find(""), ["a"]);
}

/// The killstreaks TF2 marks in a sidecar aren't searched, which `streak:` does better: only the
/// bookmarks are
#[test]
fn test_a_search_finds_bookmarks_not_killstreaks() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    let b = fixture.demo("b.dem");
    fs::write(
        Path::new(&a).with_extension("json"),
        r#"{"events":[{"name":"Bookmark","value":"Clutch","tick":5},{"name":"Killstreak","value":"6","tick":9}]}"#,
    )
    .unwrap();
    fs::write(
        Path::new(&b).with_extension("json"),
        r#"{"events":[{"name":"Killstreak","value":"6","tick":9}]}"#,
    )
    .unwrap();
    fixture.scan();
    assert_eq!(fixture.find("has:bookmarks"), ["a"]);
    assert_eq!(fixture.find("-has:bookmarks"), ["b"]);
    assert_eq!(fixture.find("bookmark:clutch"), ["a"]);
    assert_eq!(fixture.find("clutch"), ["a"]);
    // The header has no 6, so only the killstreaks could match it
    assert_eq!(fixture.find("bookmark:6"), Vec::<String>::new());
    assert_eq!(fixture.find("6"), Vec::<String>::new());
}

#[test]
fn test_an_unavailable_folder_keeps_its_demos_hidden() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();

    // As a drive that isn't mounted
    let moved = fixture.dir.path().join("moved");
    fs::rename(&fixture.folder, &moved).unwrap();
    fixture.scan();
    assert_eq!(fixture.find(""), Vec::<String>::new());
    fs::rename(&moved, &fixture.folder).unwrap();
    fixture.scan();
    assert_eq!(fixture.find(""), ["a"]);

    // As the mount point of one
    fs::remove_file(&a).unwrap();
    fixture.scan();
    assert_eq!(fixture.find(""), Vec::<String>::new());
    // Its demos come back with it, and only then are the gone ones removed
    fixture.demo("b.dem");
    fixture.scan();
    assert_eq!(fixture.find(""), ["b"]);
}

#[test]
fn test_removing_a_folder_removes_its_demos() {
    let fixture = Fixture::new();
    fixture.demo("a.dem");
    fixture.scan();
    fixture.library.remove_folder(&fixture.folder);
    fixture.library.sync();
    let rows: i64 = fixture
        .library
        .read(|connection| connection.query_row("SELECT count(*) FROM demos", [], |row| row.get(0)))
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn test_only_the_folders_searched_show() {
    let fixture = Fixture::new();
    fixture.demo("a.dem");
    fixture.scan();
    let result = fixture
        .library
        .search(
            &Query::parse(""),
            &[],
            SortKey::Name,
            false,
            0,
            &version(),
            None,
        )
        .unwrap();
    assert_eq!(result.hits, []);
}

/// The play history of the demos at `paths`, each played once
fn played(paths: &[&str]) -> HashMap<Fingerprint, PlayStats> {
    paths
        .iter()
        .map(|path| {
            let stats = PlayStats {
                count: 1,
                last: Some(100),
                marked: false,
            };
            (read_fingerprint(path).unwrap(), stats)
        })
        .collect()
}

/// A demo whose first bytes differ from the fixture demo's, as another recording's would
fn other_recording(path: &str) {
    let mut bytes = fs::read(path).unwrap();
    bytes.extend_from_slice(b"another recording");
    fs::write(path, bytes).unwrap();
    make_old(Path::new(path));
}

#[test]
fn test_played_demos() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    let b = fixture.demo("b.dem");
    other_recording(&b);
    fixture.scan();
    let plays = played(&[&a]);

    let result = fixture.search_with_plays("has:played", &plays);
    let names: Vec<_> = result
        .hits
        .iter()
        .map(|hit| hit.demo.name.as_str())
        .collect();
    assert_eq!(names, ["a"]);
    assert_eq!(result.hits[0].plays, plays[&read_fingerprint(&a).unwrap()]);
    assert_eq!(
        fixture.search_with_plays("-has:played", &plays).hits.len(),
        1
    );
    // Every hit has its stats, whatever the query
    let all = fixture.search_with_plays("", &plays);
    assert!(all.hits[0].plays.is_played());
    assert!(!all.hits[1].plays.is_played());

    // Without the play history, nothing is played
    let without = fixture
        .library
        .search(
            &Query::parse("has:played"),
            &fixture.folders(),
            SortKey::Name,
            false,
            0,
            &version(),
            None,
        )
        .unwrap();
    assert_eq!(without.hits, []);
}

/// Plays follow a demo's content, not its path
#[test]
fn test_plays_follow_the_demo() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();
    let plays = played(&[&a]);

    // Renamed or moved outside the app
    let moved = Path::new(&fixture.folder).join("moved.dem");
    fs::rename(&a, &moved).unwrap();
    fixture.scan();
    assert_eq!(fixture.find_with_plays("has:played", &plays), ["moved"]);

    // A new recording under the name of a played one
    fs::rename(&moved, &a).unwrap();
    other_recording(&a);
    fixture.scan();
    assert_eq!(
        fixture.find_with_plays("has:played", &plays),
        Vec::<String>::new()
    );
}

#[test]
fn test_players_need_the_stamp_of_the_demo() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();

    // Before any analysis, the search may find it later
    let result = fixture.search("player:watson");
    assert_eq!((result.hits.len(), result.unanalyzed), (0, 1));

    // Of another file than the library has
    let mut other = stamp(&a);
    other.file_size += 1;
    fixture.set_parsed(&a, other, &version());
    assert_eq!(fixture.find("player:watson"), Vec::<String>::new());

    fixture.set_parsed(&a, stamp(&a), &version());
    for query in [
        "player:watson",
        "player:\"dr. watson\"",
        "player:[U:1:12345]",
        "player:watson class:medic",
        "client:narcha class:spy",
        "server:uncletopia",
    ] {
        assert_eq!(fixture.find(query), ["a"], "{query}");
    }
    assert_eq!(
        fixture.find("player:watson class:spy"),
        Vec::<String>::new()
    );
    assert_eq!(fixture.search("player:nobody").unanalyzed, 0);
}

#[test]
fn test_a_scan_keeps_the_players_of_a_demo_that_didnt_change() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();
    fixture.set_parsed(&a, stamp(&a), &version());

    fs::write(Path::new(&a).with_extension("json"), r#"{"tags":["x"]}"#).unwrap();
    fixture.scan();
    assert_eq!(fixture.find("tag:x player:watson"), ["a"]);
    // The fixture's start names no server, and the parse's name stays
    assert_eq!(fixture.find("tag:x server:uncletopia"), ["a"]);

    // A demo that changed has the players and the server of another file
    set_modified(Path::new(&a), SystemTime::now() - Duration::from_hours(2));
    fixture.scan();
    for query in ["player:watson", "server:uncletopia"] {
        let result = fixture.search(query);
        assert_eq!((result.hits.len(), result.unanalyzed), (0, 1), "{query}");
    }
}

#[test]
fn test_a_scan_reads_the_server_of_a_pov_demo() {
    let fixture = Fixture::new();
    let a = fixture.demo_of(
        "a.dem",
        &test_demo_header_with_server_name("Uncletopia | Chicago | 4"),
    );
    fixture.demo_of(
        "b.dem",
        &test_demo_header_with_server_name("Valve Matchmaking Server (Atlanta)"),
    );
    // Names no server, and one cut short of the name
    fixture.demo("c.dem");
    fixture.demo_of("d.dem", test_demo_header().get(..1072).unwrap());
    fixture.scan();

    // Without analysis, but for the two whose start names no server
    for (query, found) in [
        ("server:uncletopia", "a"),
        ("-server:uncletopia", "b"),
        ("server:\"matchmaking server\"", "b"),
    ] {
        assert_eq!(fixture.find(query), [found], "{query}");
        assert_eq!(fixture.search(query).unanalyzed, 2, "{query}");
    }
    // The header's address is searched as before
    assert_eq!(fixture.find("server:kroket"), ["a", "b", "c", "d"]);
    assert!(
        fixture
            .library
            .known_values(std::slice::from_ref(&fixture.folder))
            .unwrap()
            .servers
            .contains(&"Uncletopia | Chicago | 4".to_owned())
    );

    // The parse has the same name as the start: it fills in only a missing one
    fixture.set_parsed(&a, stamp(&a), &version());
    assert_eq!(fixture.find("server:chicago"), ["a"]);
    assert_eq!(fixture.find("server:seattle"), Vec::<String>::new());
}

/// A SourceTV demo's header names the server, and its parse names the SourceTV relay, which isn't
/// searched
#[test]
fn test_a_sourcetv_demo_is_searched_by_its_header() {
    let fixture = Fixture::new();
    let mut header = test_demo_header_with_server_name("SourceTV");
    make_stv_header(&mut header);
    let a = fixture.demo_of("a.dem", &header);
    fixture.scan();
    let stv = GameSummary {
        is_stv: true,
        server_name: "Uncletopia | Seattle | 1 | STV".into(),
        ..summary()
    };
    fixture.set_parsed_as(&a, stamp(&a), &version(), stv);
    assert_eq!(fixture.find("server:kroket"), ["a"]);
    for query in ["server:sourcetv", "server:uncletopia"] {
        let result = fixture.search(query);
        assert_eq!((result.hits.len(), result.unanalyzed), (0, 0), "{query}");
    }
}

#[test]
fn test_what_needs_analyzing() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    let b = fixture.demo("b.dem");
    set_modified(Path::new(&b), SystemTime::now() - Duration::from_mins(30));
    let c = fixture.demo("c.dem");
    fixture.scan();
    let folders = [fixture.folder.clone()];
    let names = |library: &Library| -> Vec<String> {
        library
            .to_analyze(&folders, &version())
            .unwrap()
            .into_iter()
            .map(|(path, _)| path.file_stem().unwrap().to_string_lossy().into_owned())
            .collect()
    };
    // The newest first
    assert_eq!(names(&fixture.library)[0], "b");

    fixture.set_parsed(&a, stamp(&a), &version());
    // By another version: still searchable, but analyzed again
    fixture.set_parsed(&b, stamp(&b), "older");
    fixture
        .library
        .set_failed(Path::new(&c), stamp(&c), version())
        .recv()
        .unwrap();
    assert_eq!(names(&fixture.library), ["b"]);
    assert_eq!(fixture.find("player:watson"), ["a", "b"]);
    assert!(
        fixture
            .library
            .is_analyzed(Path::new(&a), stamp(&a), &version())
    );
    assert!(
        !fixture
            .library
            .is_analyzed(Path::new(&b), stamp(&b), &version())
    );
    // A failed parse isn't tried again, nor counted as one to come
    assert!(
        fixture
            .library
            .is_analyzed(Path::new(&c), stamp(&c), &version())
    );
    let result = fixture.search("player:x");
    assert_eq!((result.unanalyzed, result.failed), (0, 1));
}

/// A parse that failed by another version, as before an update, is tried again, so a search counts
/// the demo as one to come rather than one that failed
#[test]
fn test_a_parse_failed_by_another_version_is_still_to_come() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();
    fixture
        .library
        .set_failed(Path::new(&a), stamp(&a), "older".into())
        .recv()
        .unwrap();
    let folders = [fixture.folder.clone()];
    assert_eq!(
        fixture
            .library
            .to_analyze(&folders, &version())
            .unwrap()
            .len(),
        1
    );
    let result = fixture.search("player:x");
    assert_eq!((result.unanalyzed, result.failed), (1, 0));
}

/// A parse that fails by this version leaves the players an earlier one found, so every search
/// knows the demo as analyzed, whether or not it reads the players
#[test]
fn test_a_failed_parse_keeps_what_an_earlier_one_found() {
    let fixture = Fixture::new();
    // A POV demo whose start doesn't name the server, nor did its parse
    let a = fixture.demo("a.dem");
    fixture.scan();
    let nameless = GameSummary {
        server_name: String::new(),
        ..summary()
    };
    fixture.set_parsed_as(&a, stamp(&a), "older", nameless);
    fixture
        .library
        .set_failed(Path::new(&a), stamp(&a), version())
        .recv()
        .unwrap();

    assert_eq!(fixture.find("player:watson"), ["a"]);
    for query in ["player:moriarty", "server:seattle"] {
        let result = fixture.search(query);
        assert_eq!(
            (result.hits.len(), result.unanalyzed, result.failed),
            (0, 0, 0),
            "{query}"
        );
    }
}

#[test]
fn test_renames_and_deletes() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();
    fixture.set_parsed(&a, stamp(&a), &version());

    let renamed = Path::new(&fixture.folder).join("renamed.dem");
    fs::rename(&a, &renamed).unwrap();
    let renamed = renamed.to_str().unwrap();
    fixture.library.renamed(&a, renamed).recv().unwrap();
    assert_eq!(fixture.find("player:watson"), ["renamed"]);

    fs::remove_file(renamed).unwrap();
    fixture.library.deleted(renamed).recv().unwrap();
    assert_eq!(fixture.find(""), Vec::<String>::new());
}

#[test]
fn test_a_refresh_reads_the_sidecar_again() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();
    fs::write(Path::new(&a).with_extension("json"), r#"{"tags":["new"]}"#).unwrap();
    fixture.library.refresh(&a).recv().unwrap();
    // Not one the library doesn't have
    fixture
        .library
        .refresh(&fixture.demo("b.dem"))
        .recv()
        .unwrap();
    assert_eq!(fixture.find("tag:new"), ["a"]);
    assert_eq!(fixture.find(""), ["a"]);
}

#[test]
fn test_the_revision_goes_up_with_each_change() {
    let fixture = Fixture::new();
    let revision = fixture.library.revision();
    let before = *revision.borrow();
    fixture.demo("a.dem");
    fixture.scan();
    let after = *revision.borrow();
    assert!(after > before);
    // Nothing changed
    fixture.scan();
    assert_eq!(*revision.borrow(), after);
}

#[test]
fn test_an_analysis_kept_again_changes_nothing() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();
    let revision = fixture.library.revision();
    fixture.set_parsed(&a, stamp(&a), &version());
    // The revision goes up after a job tells it's done, and before the next job runs
    fixture.library.sync();
    let after = *revision.borrow();

    // As opening the demo's details again does
    fixture.set_parsed(&a, stamp(&a), &version());
    fixture.library.sync();
    assert_eq!(*revision.borrow(), after);
    assert_eq!(fixture.find("player:watson"), ["a"]);
    // By another version, it's written
    fixture.set_parsed(&a, stamp(&a), "older");
    fixture.library.sync();
    assert!(*revision.borrow() > after);
}

#[test]
fn test_known_values() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fs::write(
        Path::new(&a).with_extension("json"),
        r#"{"tags":["pub"],"events":[{"name":"Bookmark","value":"general","tick":5},{"name":"Killstreak","value":"6","tick":9}]}"#,
    )
    .unwrap();
    fixture.scan();
    fixture.set_parsed(&a, stamp(&a), &version());

    let known = fixture
        .library
        .known_values(std::slice::from_ref(&fixture.folder))
        .unwrap();
    assert_eq!(known.maps, ["cp_process_f5"]);
    assert_eq!(known.tags, ["pub"]);
    assert_eq!(
        fixture
            .library
            .known_tags(std::slice::from_ref(&fixture.folder))
            .unwrap(),
        ["pub"]
    );
    // Not the killstreak's
    assert_eq!(known.bookmarks, ["general"]);
    assert!(
        known
            .servers
            .contains(&"Uncletopia | Seattle | 1".to_owned())
    );
    assert_eq!(
        known.players,
        [
            KnownPlayer {
                name: "Sherlock".into(),
                steam_id: 76_561_197_970_669_109,
            },
            KnownPlayer {
                name: "Watson".into(),
                steam_id: 76_561_197_960_278_073,
            },
        ]
    );
}

#[test]
fn test_a_second_instance_sees_the_first_ones_writes() {
    let fixture = Fixture::new();
    fixture.demo("a.dem");
    let second = Library::open(&fixture.dir.path().join("library.db"), fixture.dir.path()).unwrap();
    fixture.scan();
    let result = second
        .search(
            &Query::parse(""),
            &fixture.folders(),
            SortKey::Name,
            false,
            0,
            &version(),
            None,
        )
        .unwrap();
    assert_eq!(result.hits.len(), 1);
}

#[test]
fn test_a_library_that_cant_be_opened_falls_back_to_one_file() {
    let dir = tempfile::tempdir().unwrap();
    // A file where its folder should be
    let file = dir.path().join("file");
    fs::write(&file, "").unwrap();
    let library = Library::open(&file.join("library-dev.db"), dir.path()).unwrap();
    let fallback: PathBuf = dir.path().join("library-dev-fallback.db");
    assert_eq!(library.path, fallback);
    // Every session that falls back shares it, so they don't pile up
    let second = Library::open(&file.join("library-dev.db"), dir.path()).unwrap();
    assert_eq!(second.path, fallback);
}

#[test]
fn test_a_search_with_an_error_says_the_library_cant_be_read() {
    let fixture = Fixture::new();
    fixture.demo("a.dem");
    fixture.scan();
    assert_eq!(fixture.find("").len(), 1);
    assert_eq!(fixture.find("recorded:abc map:x"), Vec::<String>::new());

    // As another program might
    let connection = rusqlite::Connection::open(fixture.dir.path().join("library.db")).unwrap();
    connection
        .execute_batch("DROP TABLE players; DROP TABLE demos;")
        .unwrap();
    for query in ["", "recorded:abc map:x"] {
        let result = fixture.library.search(
            &Query::parse(query),
            &fixture.folders(),
            SortKey::Name,
            false,
            0,
            &version(),
            None,
        );
        assert!(result.is_err(), "{query}");
    }
}

#[test]
fn test_this_instances_writes_dont_count_twice() {
    let fixture = Fixture::new();
    let revision = fixture.library.revision();
    fixture.demo("a.dem");
    fixture.scan();
    let after = *revision.borrow();
    // Past the writer's look at the data version
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(*revision.borrow(), after);

    // Another instance's do
    let second = Library::open(&fixture.dir.path().join("library.db"), fixture.dir.path()).unwrap();
    second.remove_folder(&fixture.folder);
    second.sync();
    std::thread::sleep(Duration::from_millis(2500));
    assert!(*revision.borrow() > after);
}

#[test]
fn test_a_rename_a_scan_already_saw() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();
    let b = Path::new(&fixture.folder).join("b.dem");
    fs::rename(&a, &b).unwrap();
    // The scan sees the demo at its new name before the app tells the library
    fixture.scan();
    fixture
        .library
        .renamed(&a, b.to_str().unwrap())
        .recv()
        .unwrap();
    assert_eq!(fixture.find(""), ["b"]);
}

#[test]
fn test_a_file_that_replaced_a_demo_unreadably() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();
    // As a recording that crashed under the same name
    fs::write(&a, "not a demo").unwrap();
    make_old(Path::new(&a));
    fixture.scan();
    assert_eq!(fixture.find(""), Vec::<String>::new());
}

/// A folder in a demo's place is no demo, as the listing has it
#[test]
fn test_a_folder_that_replaced_a_demo() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.demo("b.dem");
    fixture.scan();

    fs::remove_file(&a).unwrap();
    fs::create_dir(&a).unwrap();
    fixture.scan();

    assert_eq!(fixture.find(""), ["b"]);
}

/// Nor is a link in a demo's place, even to a demo
#[cfg(unix)]
#[test]
fn test_a_link_that_replaced_a_demo() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    fixture.scan();

    fs::remove_file(&a).unwrap();
    std::os::unix::fs::symlink(fixture.demo("b.dem"), &a).unwrap();
    fixture.scan();

    assert_eq!(fixture.find(""), ["b"]);
}

/// A sidecar that's a link is read through it, and so is it stamped, so that a change to the file
/// it names is seen
#[cfg(unix)]
#[test]
fn test_a_linked_sidecar() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    let target = fixture.dir.path().join("tags.json");
    fs::write(&target, r#"{"tags":["pub"]}"#).unwrap();
    std::os::unix::fs::symlink(&target, Path::new(&a).with_extension("json")).unwrap();
    fixture.scan();
    assert_eq!(fixture.find("tag:pub"), ["a"]);

    fs::write(&target, r#"{"tags":["scrim"]}"#).unwrap();
    fixture.scan();
    assert_eq!(fixture.find("tag:scrim"), ["a"]);
    assert_eq!(fixture.find("tag:pub"), Vec::<String>::new());
}

#[test]
fn test_unavailable_folders_arent_analyzed() {
    let fixture = Fixture::new();
    fixture.demo("a.dem");
    fixture.scan();
    let folders = [fixture.folder.clone()];
    assert_eq!(
        fixture
            .library
            .to_analyze(&folders, &version())
            .unwrap()
            .len(),
        1
    );
    fs::rename(&fixture.folder, fixture.dir.path().join("moved")).unwrap();
    fixture.scan();
    assert_eq!(
        fixture
            .library
            .to_analyze(&folders, &version())
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn test_warming_lists_what_was_analyzed_too() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    let b = fixture.demo("b.dem");
    fixture.scan();
    fixture.set_parsed(&a, stamp(&a), &version());
    fixture
        .library
        .set_failed(Path::new(&b), stamp(&b), version())
        .recv()
        .unwrap();
    let folders = [fixture.folder.clone()];
    let warm = fixture.library.to_warm(&folders, &version()).unwrap();
    assert_eq!(warm.len(), 1);
    assert!(warm[0].0.ends_with("a.dem"));
}

/// The summary, in which Watson killed Sherlock three times in a life, got 30 kills on the
/// scoreboard and said "good game", and Sherlock, under the user ID he had before reconnecting,
/// said "gg"
fn summary_with_highlights() -> GameSummary {
    use crate::demo::analyzer::{Highlight, HighlightEvent, HighlightPlayerSnapshot, Team};

    let snapshot = |user_id: u16| HighlightPlayerSnapshot {
        user_id: user_id.into(),
        name: String::new(),
        team: Team::Red,
    };
    let kill = || Highlight::Kill {
        killer: snapshot(1),
        assister: None,
        victim: snapshot(2),
        weapon: "knife".into(),
        kill_icon: "backstab".into(),
        streak: 0,
        drop: false,
        airshot: false,
        feign: false,
        victim_class: 8,
        item: None,
        weapon_id: 0,
        killer_life: 0,
    };
    let chat = |sender, text: &str| Highlight::ChatMessage {
        sender: snapshot(sender),
        text: text.into(),
    };
    let mut summary = summary();
    summary.players[0].scoreboard.kills = 30;
    summary
        .aliases
        .insert(UserId::from(5u16), UserId::from(2u16));
    summary.highlights = [kill(), kill(), kill(), chat(1, "Good game"), chat(5, "gg")]
        .into_iter()
        .map(|event| HighlightEvent {
            tick: 0u32.into(),
            event,
        })
        .collect();
    summary
}

#[test]
fn test_what_the_players_did_and_said() {
    let fixture = Fixture::new();
    let a = fixture.demo("a.dem");
    let b = fixture.demo("b.dem");
    fixture.scan();
    fixture.set_parsed_as(&a, stamp(&a), &version(), summary_with_highlights());
    fixture.set_parsed(&b, stamp(&b), &version());

    for (query, found) in [
        ("kills:30", vec!["a"]),
        ("player:watson kills:>=30", vec!["a"]),
        ("player:sherlock kills:>=30", vec![]),
        ("player:(class:medic streak:3)", vec!["a"]),
        ("chat:\"good game\"", vec!["a"]),
        ("player:watson chat:good", vec!["a"]),
        // Sherlock's line, under the user ID he had before
        ("client:narcha chat:gg", vec!["a"]),
        ("chat:(good gg)", vec![]),
        ("-chat:good", vec!["b"]),
        ("player:watson -kills:0", vec!["a"]),
        // Watson backstabbed Sherlock, a Spy
        ("kill:(backstab spy)", vec!["a"]),
        ("player:watson kill:knife", vec!["a"]),
        ("player:sherlock kill:backstab", vec![]),
        ("kill:(backstab medic)", vec![]),
        ("kill:backstab chat:gg", vec!["a"]),
    ] {
        assert_eq!(fixture.find(query), found, "{query}");
    }

    let player_texts = || -> i64 {
        fixture
            .library
            .read(|connection| {
                connection.query_row("SELECT count(*) FROM player_text", [], |row| row.get(0))
            })
            .unwrap()
    };
    assert_eq!(player_texts(), 2);

    // A rename keeps them, and another analysis replaces them
    let renamed = Path::new(&fixture.folder).join("renamed.dem");
    fs::rename(&a, &renamed).unwrap();
    let renamed = renamed.to_str().unwrap();
    fixture.library.renamed(&a, renamed).recv().unwrap();
    assert_eq!(fixture.find("chat:gg"), ["renamed"]);
    fixture.set_parsed_as(
        renamed,
        stamp(renamed),
        "another",
        summary_with_highlights(),
    );
    assert_eq!(fixture.find("chat:gg"), ["renamed"]);
    assert_eq!(player_texts(), 2);

    // And a delete removes them
    fs::remove_file(renamed).unwrap();
    fixture.library.deleted(renamed).recv().unwrap();
    assert_eq!(player_texts(), 0);
}

mod found_highlights {
    //! What the details view's timeline shows of a search: the highlights it found

    use std::{
        collections::HashMap,
        time::{Duration, UNIX_EPOCH},
    };

    use super::super::{
        Folder, Listing, ParsedPlayers, found_highlights, found_players,
        records::tests::{chat, snapshot},
    };
    use crate::{
        demo::{
            Demo, FileStamp,
            analyzer::{GameSummary, Highlight, HighlightEvent, PlayerSummary, UserId},
        },
        search::Query,
        tests::{nested_players, soon},
    };

    /// A kill with the kill icon `icon`, of a victim of the class numbered `victim_class`
    fn kill(killer: u16, victim: u16, icon: &str, victim_class: u8) -> Highlight {
        Highlight::Kill {
            killer: snapshot(killer),
            assister: None,
            victim: snapshot(victim),
            weapon: icon.into(),
            kill_icon: icon.into(),
            streak: 0,
            drop: false,
            airshot: false,
            feign: false,
            victim_class,
            item: None,
            weapon_id: 0,
            killer_life: 0,
        }
    }

    /// Players Alice (1), Bob (2) and the recorder, Me (3), who had the user ID 9 before
    /// reconnecting, with these highlights
    fn summary(highlights: Vec<Highlight>) -> GameSummary {
        let player = |user_id: u16, name: &str| PlayerSummary {
            user_id: user_id.into(),
            name: name.into(),
            names: vec![name.into()],
            steam_id: format!("7656119800000000{user_id}"),
            ..PlayerSummary::default()
        };
        GameSummary {
            local_user_id: UserId::from(3u16),
            players: vec![player(1, "Alice"), player(2, "Bob"), player(3, "Me")],
            highlights: highlights
                .into_iter()
                .map(|event| HighlightEvent {
                    tick: 0u32.into(),
                    event,
                })
                .collect(),
            aliases: HashMap::from([(UserId::from(9u16), UserId::from(3u16))]),
            ..GameSummary::default()
        }
    }

    /// A POV demo of Me's on badwater
    fn demo() -> Demo {
        Demo {
            name: "match".into(),
            path: "/demos/match.dem".into(),
            birthtime: 1_700_000_000,
            filesize: 1000,
            events: Vec::new(),
            tags: Vec::new(),
            server_name: "127.0.0.1:27015".into(),
            client_name: "Me".into(),
            map_name: "pl_badwater".into(),
            playback_time: 600.0,
            num_ticks: 40_000,
            is_stv: false,
            stamp: FileStamp {
                modified_time: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
                file_size: 1000,
            },
        }
    }

    /// `query` as the library listed the demo with it: in the folder Demos, at `/demos`, and
    /// `played` or not
    fn listing(query: &str, played: bool) -> Listing {
        Listing {
            query: Query::parse(query),
            folder: Folder {
                path: "/demos".into(),
                label: "Demos".into(),
            },
            played,
        }
    }

    /// What `query` found, in a demo that wasn't played
    fn found(query: &str, summary: &GameSummary) -> Vec<usize> {
        let players = ParsedPlayers::new(summary);
        found_highlights(&listing(query, false), &demo(), &players, 1_800_000_000)
    }

    /// The highlights of the tests
    fn highlights() -> GameSummary {
        summary(vec![
            chat(1, "gg"),
            chat(2, "GG wp"),
            kill(1, 2, "backstab", 5),
            kill(2, 1, "tf_projectile_rocket", 8),
            chat(1, "gg"),
            // The recorder, under the user ID they had before reconnecting
            chat(9, "gg everyone"),
            kill(1, 3, "backstab", 8),
            // Nobody in the summary
            chat(7, "gg"),
        ])
    }

    #[test]
    fn test_the_lines_and_kills_found() {
        let summary = highlights();
        // Each line that has it, said again or by a player who reconnected
        assert_eq!(found("chat:gg", &summary), [0, 1, 4, 5]);
        assert_eq!(found("kill:backstab", &summary), [2, 6]);
        // One kill that's both
        assert_eq!(found("kill:(backstab medic)", &summary), [2]);
        assert_eq!(found("kill:backstab kill:rocket", &summary), [2, 3, 6]);
        assert_eq!(found("chat:(gg -wp)", &summary), [0, 4, 5]);
        assert_eq!(found("chat:nothing", &summary), Vec::<usize>::new());
    }

    #[test]
    fn test_only_of_the_players_the_search_is_about() {
        let summary = highlights();
        assert_eq!(found("player:alice chat:gg", &summary), [0, 4]);
        assert_eq!(
            found("player:alice (chat:gg OR kill:medic)", &summary),
            [0, 2, 4]
        );
        // The recorder, as the header names them
        assert_eq!(found("client:me chat:gg", &summary), [5]);
        // Not a player the attributes are about
        assert_eq!(
            found("player:bob kill:backstab", &summary),
            Vec::<usize>::new()
        );
        // A player of their own inside another's terms
        assert_eq!(
            found("player:alice (chat:zzz OR player:(bob chat:wp))", &summary),
            [1]
        );
    }

    #[test]
    fn test_only_in_what_the_demo_holds() {
        let summary = highlights();
        assert_eq!(found("chat:gg OR map:nowhere", &summary), [0, 1, 4, 5]);
        assert_eq!(found("chat:gg map:badwater", &summary), [0, 1, 4, 5]);
        assert_eq!(found("chat:gg map:nowhere", &summary), Vec::<usize>::new());
        // Only in the branch the demo holds
        assert_eq!(
            found(
                "(map:nowhere player:alice chat:gg) OR (map:badwater player:bob chat:gg)",
                &summary
            ),
            [1]
        );
        // Inside a player's too
        assert_eq!(
            found("player:alice (map:badwater OR class:spy) chat:gg", &summary),
            [0, 4]
        );
        assert_eq!(
            found("player:alice (map:nowhere OR class:spy) chat:gg", &summary),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn test_the_folder_and_plays_are_the_listings() {
        let summary = highlights();
        for query in [
            "chat:gg folder:demos",
            "chat:gg -folder:x",
            "chat:gg -has:played",
            "(chat:gg folder:demos) OR kill:nothing",
        ] {
            assert_eq!(found(query, &summary), [0, 1, 4, 5], "{query}");
        }
        for query in ["chat:gg folder:x", "chat:gg has:played"] {
            assert_eq!(found(query, &summary), Vec::<usize>::new(), "{query}");
        }
        // Only in the branch the library found the demo by
        let query = "(has:played chat:gg) OR kill:backstab";
        assert_eq!(found(query, &summary), [2, 6]);
        assert_eq!(
            found_highlights(
                &listing(query, true),
                &demo(),
                &ParsedPlayers::new(&summary),
                1_800_000_000
            ),
            [0, 1, 2, 4, 5, 6]
        );
        assert_eq!(
            found("player:alice (folder:demos OR class:spy) chat:gg", &summary),
            [0, 4]
        );
        assert_eq!(
            found("player:alice (folder:x OR class:spy) chat:gg", &summary),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn test_players_inside_each_others_are_looked_into_once() {
        // 16 players, who each said "gg"
        let players = (1..=16_u16)
            .map(|user_id| PlayerSummary {
                user_id: user_id.into(),
                name: format!("Player {user_id}"),
                names: vec![format!("Player {user_id}")],
                ..PlayerSummary::default()
            })
            .collect();
        let summary = GameSummary {
            players,
            highlights: (1..=16)
                .map(|user_id| HighlightEvent {
                    tick: 0_u32.into(),
                    event: chat(user_id, "gg"),
                })
                .collect(),
            ..GameSummary::default()
        };
        // Each level holds for each player, and each player's would be looked into for each
        // player around it: 16 to the 9th times the innermost
        let all: Vec<usize> = (0..16).collect();
        assert_eq!(
            soon(move || found(&nested_players(10, "kills:>=0", "chat:gg"), &summary)),
            all
        );
    }

    #[test]
    fn test_nothing_is_found_where_nothing_is_looked_for() {
        let summary = highlights();
        for query in [
            "",
            "-chat:gg",
            "NOT kill:backstab",
            "-(chat:gg map:x)",
            "player:alice",
            "-streak:>=1",
            // The scoreboard's counts, which the players show
            "kills:0",
            "headshots:<=1 class:spy",
            "ubers:0",
            // An error matches nothing
            "chat:gg recorded:abc",
        ] {
            assert!(!Query::parse(query).finds_highlights(), "{query}");
            assert_eq!(found(query, &summary), Vec::<usize>::new(), "{query}");
        }
        assert!(Query::parse("map:x (chat:gg OR -kill:y)").finds_highlights());
    }

    /// A kill in which `assister` helped
    fn assisted(mut highlight: Highlight, by: u16) -> Highlight {
        if let Highlight::Kill { assister, .. } = &mut highlight {
            *assister = Some(snapshot(by));
        }
        highlight
    }

    /// Alice's streaks of 3, 1 and 2, Bob's of 1, and the recorder's assist, airshot and
    /// suicide, with the scoreboards to match
    fn counted() -> GameSummary {
        let mut summary = summary(vec![
            kill(1, 2, "backstab", 5),
            kill(1, 3, "headshot", 2),
            kill(1, 2, "tf_projectile_rocket", 5),
            assisted(kill(2, 1, "scattergun", 3), 9),
            // Alice's death ended her streak
            kill(1, 2, "backstab", 5),
            Highlight::Airshot {
                attacker: snapshot(9),
                victim: snapshot(1),
            },
            Highlight::RoundStart { full_reset: false },
            kill(1, 3, "headshot", 2),
            kill(1, 2, "huntsman_headshot", 5),
            kill(3, 3, "#suicide", 2),
        ]);
        for (player, (kills, deaths, assists, headshots, backstabs)) in summary
            .players
            .iter_mut()
            .zip([(6, 1, 0, 3, 2), (1, 4, 0, 0, 0), (0, 3, 1, 0, 0)])
        {
            let scoreboard = &mut player.scoreboard;
            scoreboard.kills = kills;
            scoreboard.deaths = deaths;
            scoreboard.assists = assists;
            scoreboard.headshots = headshots;
            scoreboard.backstabs = backstabs;
        }
        summary
    }

    #[test]
    fn test_the_airshots_found() {
        let summary = counted();
        assert_eq!(found("airshots:1", &summary), [5]);
        assert_eq!(found("player:me airshots:>=1", &summary), [5]);
        assert_eq!(
            found("player:alice airshots:>=1", &summary),
            Vec::<usize>::new()
        );
        // Not the scoreboard's counts, which the players show
        for query in [
            "player:alice kills:>=5",
            "deaths:>=4",
            "assists:1",
            "headshots:>=1",
            "backstabs:2",
        ] {
            assert!(!Query::parse(query).finds_highlights(), "{query}");
            assert_eq!(found(query, &summary), Vec::<usize>::new(), "{query}");
        }
        // Beside what's found
        assert_eq!(
            found("player:alice backstabs:2 kill:huntsman", &summary),
            [8]
        );
        assert_eq!(found("airshots:1 OR kills:>=5", &summary), [5]);
    }

    #[test]
    fn test_each_streak_the_search_is_for() {
        let summary = counted();
        // Not only the longest
        assert_eq!(found("streak:>=2", &summary), [0, 1, 2, 7, 8]);
        assert_eq!(found("streak:3", &summary), [0, 1, 2]);
        // Bob's, as Alice's longest is longer
        assert_eq!(found("streak:1", &summary), [3]);
        assert_eq!(found("streak:<=2", &summary), [3]);
        assert_eq!(found("streak:2..3", &summary), [0, 1, 2, 7, 8]);
        assert_eq!(found("streak:>=4", &summary), Vec::<usize>::new());
        assert_eq!(found("kill:huntsman streak:3", &summary), [0, 1, 2, 8]);
    }

    /// The players `query` is about first, by index, in a demo that wasn't played
    fn players_found(query: &str, summary: &GameSummary) -> Vec<usize> {
        let players = ParsedPlayers::new(summary);
        found_players(&listing(query, false), &demo(), &players, 1_800_000_000)
    }

    #[test]
    fn test_the_players_found() {
        let summary = counted();
        // By a name, each player who had it, or by a SteamID
        assert_eq!(players_found("player:alice", &summary), [0]);
        assert_eq!(players_found("player:e", &summary), [0, 2]);
        assert_eq!(players_found("player:76561198000000002", &summary), [1]);
        assert_eq!(players_found("76561198000000002", &summary), [1]);
        // Of the first term about players, in the search's order
        assert_eq!(players_found("player:bob player:alice", &summary), [1]);
        assert_eq!(players_found("player:bob OR player:alice", &summary), [1]);
        // Before a group, whose players are bound before those beside it
        assert_eq!(
            players_found("player:alice (player:bob kills:>=1)", &summary),
            [0]
        );
        // In the branches the demo holds
        assert_eq!(
            players_found("player:nobody OR player:alice", &summary),
            [0]
        );
        assert_eq!(players_found("map:badwater OR player:alice", &summary), [0]);
        assert_eq!(
            players_found("(map:nowhere player:bob) OR player:alice", &summary),
            [0]
        );
        // Not one a NOT leaves out
        assert_eq!(players_found("-player:nobody player:bob", &summary), [1]);
        // With what describes them, beside them or in their group
        assert_eq!(players_found("player:e kills:>=1", &summary), [0]);
        assert_eq!(
            players_found("player:(kills:>=1 deaths:>=4)", &summary),
            [1]
        );
        assert_eq!(players_found("client:me deaths:3", &summary), [2]);
        // What describes a player alone is about whoever it describes
        assert_eq!(players_found("kills:>=1", &summary), [0, 1]);
        assert_eq!(players_found("map:badwater assists:1", &summary), [2]);

        // Searches that are about nobody
        for query in [
            "",
            "map:badwater",
            // A test of the header
            "client:me",
            "-player:alice",
            "NOT (player:bob kills:1)",
            // An error matches nothing
            "player:alice recorded:abc",
        ] {
            assert!(!Query::parse(query).finds_players(), "{query}");
            assert_eq!(
                players_found(query, &summary),
                Vec::<usize>::new(),
                "{query}"
            );
        }
        // Searches about players who aren't there
        for query in ["player:nobody", "player:alice map:nowhere", "kills:>=99"] {
            assert!(Query::parse(query).finds_players(), "{query}");
            assert_eq!(
                players_found(query, &summary),
                Vec::<usize>::new(),
                "{query}"
            );
        }
        // Each search that finds highlights is about players
        assert!(Query::parse("map:x (chat:gg OR -kill:y)").finds_players());
    }
}
