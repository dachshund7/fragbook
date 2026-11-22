use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use tempfile::TempDir;

use crate::{
    demo::{Demo, FileStamp, analyser::GameSummary, read_demo},
    game_summaries::GameSummaries,
    parsed_demo_cache::ParsedDemoCache,
};

/// The real POV demo that tests parse, relative to `crates/core/`
pub const TEST_DEMO: &str = "src/tests/data/demos/test_demo.dem";

/// The first 4096 bytes of [`TEST_DEMO`], which hold its header: all that a listing, the library
/// and a fingerprint read of a demo
pub fn test_demo_header() -> Vec<u8> {
    use std::io::Read;

    let mut header = vec![0; 4096];
    fs::File::open(TEST_DEMO)
        .unwrap()
        .read_exact(&mut header)
        .unwrap();
    header
}

/// How old the demos of a [`SummariesFixture`] are: old enough for background analysis
pub const DEMO_AGE: Duration = Duration::from_hours(1);

/// [`GameSummaries`] with its cache in a temporary directory, and a folder for demos in another
pub struct SummariesFixture {
    pub summaries: Arc<GameSummaries>,
    pub demo_dir: TempDir,
    pub cache_dir: TempDir,
}

impl SummariesFixture {
    pub fn new() -> Self {
        let cache_dir = tempfile::tempdir().unwrap();

        Self {
            summaries: Arc::new(GameSummaries::new(ParsedDemoCache::new(
                cache_dir.path().to_owned(),
            ))),
            demo_dir: tempfile::tempdir().unwrap(),
            cache_dir,
        }
    }

    pub fn cache(&self) -> &ParsedDemoCache {
        self.summaries.cache()
    }

    /// A copy of the test demo
    pub fn demo(&self, name: &str) -> PathBuf {
        let path = self.demo_dir.path().join(name);
        fs::copy(TEST_DEMO, &path).unwrap();
        make_old(&path);
        path
    }

    /// A file that isn't a demo, so parsing it fails
    pub fn not_a_demo(&self, name: &str) -> PathBuf {
        let path = self.demo_dir.path().join(name);
        fs::write(&path, "not a demo").unwrap();
        make_old(&path);
        path
    }

    /// A file that isn't a demo, with an empty summary in the cache, so it loads only from the
    /// cache
    pub fn cached_demo(&self, name: &str) -> PathBuf {
        let path = self.not_a_demo(name);
        let stamp = FileStamp::of(&fs::metadata(&path).unwrap());

        self.summaries
            .cache()
            .insert(&path, stamp, &GameSummary::default())
            .unwrap();

        path
    }
}

/// A runtime like the one Tauri runs commands on: multi-threaded, with timers
pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_time()
        .build()
        .unwrap()
}

pub fn make_old(path: &Path) {
    set_modified(path, SystemTime::now() - DEMO_AGE);
}

pub fn set_modified(path: &Path, time: SystemTime) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

#[test]
fn test_demo_loading() {
    use crate::demo::{DemoEvent, DemoEventType, read_demo_paths_in_directory};

    let demo_paths =
        read_demo_paths_in_directory("src/tests/data/demos").expect("Failed to read directory");

    // Out of the four directory entries with the `.dem` extension,
    // one is a directory and should be ignored.
    assert_eq!(demo_paths.len(), 3);

    let demos = demo_paths
        .iter()
        .filter_map(|(demo_path, _stamp)| read_demo(demo_path).ok())
        .collect::<Vec<Demo>>();

    // Only one of the four entries in the directory is a valid demo.
    // The other entries should not end up in `demos`,
    // and they should only produce a warn message and no panic.
    // Note: The logger is not initialized in the test environment and thus no message is logged.
    assert_eq!(demos.len(), 1);

    let demo = &demos[0];

    assert_eq!(demo.name, "test_demo");
    assert_eq!(demo.filesize, 56_583_563);
    assert_eq!(demo.server_name, "kroket.fakkelbrigade.eu:27115".to_owned());
    assert_eq!(demo.client_name, "Narcha".to_owned());
    assert_eq!(demo.map_name, "cp_process_f5".to_owned());
    assert_eq!(demo.num_ticks, 182_206);
    assert_eq!(
        demo.events,
        vec![DemoEvent {
            name: DemoEventType::Bookmark,
            value: "New bookmark".to_owned(),
            tick: 0,
        }]
    );
    assert_eq!(demo.tags, vec!["test"]);
}

/// The fingerprint of the fixture demo. NEVER change this constant: play history keeps demos by
/// their fingerprints, so a fingerprint made another way makes every demo unplayed. If this test
/// fails, change the code back.
#[test]
fn test_fingerprint_is_stable() {
    use std::fmt::Write;

    let fingerprint = crate::demo::read_fingerprint(TEST_DEMO).unwrap();
    let hex = fingerprint
        .as_bytes()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
    // `hashlib.sha256(struct.pack("<Q", size) + first_1072_bytes)` gives the same
    assert_eq!(
        hex,
        "64bfba15a8a5e88be60e7441460cd8140998636e3f24b0df9e98f925ad69d02f"
    );
}

/// A demo's fingerprint is of its content: not its name, folder or mtime
#[test]
fn test_fingerprint_is_of_the_content() {
    use crate::demo::read_fingerprint;

    let dir = tempfile::tempdir().unwrap();
    let mut header = test_demo_header();
    let a = dir.path().join("a.dem");
    fs::create_dir(dir.path().join("elsewhere")).unwrap();
    let b = dir.path().join("elsewhere").join("b.dem");
    fs::write(&a, &header).unwrap();
    fs::write(&b, &header).unwrap();
    make_old(&a);
    let fingerprint = |path: &Path| read_fingerprint(path.to_str().unwrap()).unwrap();
    assert_eq!(fingerprint(&a), fingerprint(&b));

    // Another size, with the same header
    header.push(0);
    fs::write(&b, &header).unwrap();
    assert_ne!(fingerprint(&a), fingerprint(&b));
}

#[test]
fn test_json_read_and_write() {
    use crate::demo::{read_events_and_tags, write_events_and_tags};
    use std::path::Path;

    let json_path_old = Path::new("src/tests/data/demos/test_demo.json");
    let json_path_new = Path::new("src/tests/data/demos/tmp_out.json");

    let (events, tags) = read_events_and_tags(json_path_old);
    write_events_and_tags(json_path_new, &events, &tags).expect("Writing JSON file failed");

    let old_file_content = std::fs::read(json_path_old).expect("Failed to read old file");
    let new_file_content = std::fs::read(json_path_new).expect("Failed to read new file");

    assert_eq!(old_file_content, new_file_content);

    std::fs::remove_file(json_path_new).unwrap();
}

#[test]
fn test_demo_paths_keep_dots_in_names() {
    use crate::demo::read_demo_paths_in_directory;

    let dir = tempfile::tempdir().unwrap();
    for name in ["match v1.2.dem", "plain.dem", "notes.txt"] {
        std::fs::write(dir.path().join(name), b"").unwrap();
    }
    std::fs::create_dir(dir.path().join("folder.dem")).unwrap();

    let mut demo_paths: Vec<_> = read_demo_paths_in_directory(dir.path().to_str().unwrap())
        .unwrap()
        .into_iter()
        .map(|(path, _stamp)| path)
        .collect();
    demo_paths.sort();

    let expected = ["match v1.2.dem", "plain.dem"].map(|name| {
        let path = dir.path().join(name);
        path.into_os_string().into_string().unwrap()
    });
    assert_eq!(demo_paths, expected);
}

/// Filters of one kind are OR-ed, different kinds AND-ed, `Not` excludes, and case doesn't matter
#[test]
fn test_filters() {
    use crate::demo::{Demo, DemoEvent, DemoEventType, Filter, filter_demos};

    let demo = |name: &str, map: &str, client: &str, tags: &[&str], events: &[&str]| {
        Arc::new(Demo {
            name: name.into(),
            path: format!("/demos/{name}.dem"),
            birthtime: 0,
            filesize: 0,
            events: events
                .iter()
                .map(|&value| DemoEvent {
                    name: DemoEventType::Bookmark,
                    value: value.into(),
                    tick: 0,
                })
                .collect(),
            tags: tags.iter().map(|&tag| tag.into()).collect(),
            server_name: "Uncletopia | Chicago".into(),
            client_name: client.into(),
            map_name: map.into(),
            playback_time: 0.0,
            num_ticks: 0,
            is_stv: client == "SourceTV Demo",
        })
    };
    let demos = [
        demo("pier", "pl_pier", "Sherlock", &["good"], &["Killstreak 5"]),
        demo("upward", "pl_upward", "SourceTV Demo", &[], &[]),
        demo(
            "process",
            "cp_process_f12",
            "Sherlock",
            &["Good", "comp"],
            &[],
        ),
    ];
    let names = |filters: &[Filter]| -> Vec<String> {
        filter_demos(&demos, filters)
            .iter()
            .map(|demo| demo.name.clone())
            .collect()
    };
    let text = String::from;

    assert_eq!(names(&[]), ["pier", "upward", "process"]);
    assert_eq!(names(&[Filter::MapName(text("PL_"))]), ["pier", "upward"]);
    assert_eq!(
        names(&[
            Filter::MapName(text("pier")),
            Filter::MapName(text("process"))
        ]),
        ["pier", "process"]
    );
    assert_eq!(
        names(&[
            Filter::MapName(text("pl_")),
            Filter::PlayerName(text("sherlock"))
        ]),
        ["pier"]
    );
    assert_eq!(
        names(&[Filter::Not(Box::new(Filter::TagName(text("good"))))]),
        ["upward"]
    );
    assert_eq!(names(&[Filter::DemoType(text("stv"))]), ["upward"]);
    assert_eq!(names(&[Filter::DemoType(text("pov"))]), ["pier", "process"]);
    assert_eq!(names(&[Filter::Event(text("killstreak"))]), ["pier"]);
    assert_eq!(names(&[Filter::Has(text("tags"))]), ["pier", "process"]);
    assert_eq!(names(&[Filter::Has(text("events"))]), ["pier"]);
    assert_eq!(names(&[Filter::FileName(text("UP"))]), ["upward"]);
    // Free text looks at the names, the server, the map, the events and the tags
    assert_eq!(
        names(&[Filter::FreeText(text("chicago"))]),
        ["pier", "upward", "process"]
    );
    assert_eq!(names(&[Filter::FreeText(text("comp"))]), ["process"]);
    assert_eq!(names(&[Filter::FreeText(text("streak"))]), ["pier"]);
}
