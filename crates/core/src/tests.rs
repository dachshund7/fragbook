use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use tempfile::TempDir;

use crate::{
    demo::{FileStamp, analyzer::GameSummary, read_demo},
    game_summaries::GameSummaries,
    parsed_demo_cache::ParsedDemoCache,
};

/// The real POV demo that tests parse, relative to `crates/core/`
pub const TEST_DEMO: &str = "src/tests/data/demos/test_demo.dem";

/// The first 4096 bytes of [`TEST_DEMO`], which hold its header: all that the library and a
/// fingerprint read of a demo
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

/// A runtime like the apps' own: multi-threaded, with timers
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
    use crate::demo::{DemoEvent, DemoEventType};

    // The fixtures that aren't demos fail, without a panic
    for invalid in ["empty.dem", "random.dem", "directory.dem"] {
        let path = format!("src/tests/data/demos/{invalid}");
        assert!(read_demo(&path).is_err(), "{path}");
    }

    let demo = read_demo(TEST_DEMO).unwrap();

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
