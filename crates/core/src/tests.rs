use std::{
    fs, panic,
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, SystemTime},
};

use tempfile::TempDir;

use crate::{
    demo::{Demo, FileStamp, SortKey, analyzer::GameSummary, read_demo, sort_demos_by},
    game_summaries::GameSummaries,
    parsed_demo_cache::ParsedDemoCache,
};

/// The real POV demo that tests parse, relative to `crates/core/`
pub const TEST_DEMO: &str = "src/tests/data/demos/test_demo.dem";

/// What `work` gives, for work that takes far less than 10 seconds unless something's wrong with
/// it, as when it takes exponential time: it fails then, rather than hold the tests up for as long
/// as it runs, which it goes on doing meanwhile, as a thread can't be stopped. A panic of the work
/// is passed on.
pub fn soon<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = mpsc::channel();
    let thread = thread::spawn(move || send.send(work()));
    match receive.recv_timeout(Duration::from_secs(10)) {
        Ok(result) => result,
        // It ended without sending, as only a panic does
        Err(RecvTimeoutError::Disconnected) => match thread.join() {
            Err(panic) => panic::resume_unwind(panic),
            Ok(_sent) => panic!("the work ended without a result"),
        },
        Err(RecvTimeoutError::Timeout) => {
            panic!("the work took more than 10 seconds, and is left running")
        }
    }
}

/// Waits up to 30 s for `condition`
pub fn eventually(condition: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);

    while std::time::Instant::now() < deadline {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(20));
    }

    false
}

/// A search of `levels` players inside each other's terms, each of them any player with "player"
/// in a name, with `beside` or the next, and the last with `inner`
pub fn nested_players(levels: usize, beside: &str, inner: &str) -> String {
    let mut query = format!("player:player {inner}");
    for _ in 1..levels {
        query = format!("player:player ({beside} OR ({query}))");
    }
    query
}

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

/// [`test_demo_header`] with `name` as the server's name in its `svc_ServerInfo`, where the fixture
/// demo has none, as the start of a POV demo recorded on a named server has it
pub fn test_demo_header_with_server_name(name: &str) -> Vec<u8> {
    use bitbuffer::{BitRead, BitReadBuffer, BitReadStream, BitWriteStream, LittleEndian};
    use tf_demo_parser::demo::header::Header;

    use crate::demo::{HEADER_SIZE, read_server_info};

    let bytes = test_demo_header();
    let protocol = Header::read(&mut tf_demo_parser::Demo::new(&bytes).get_stream())
        .unwrap()
        .protocol;
    assert!(protocol > 15, "the replay flag follows the name");
    let (header, start) = bytes.split_at(HEADER_SIZE);
    let mut stream = tf_demo_parser::Demo::new(start).get_stream();
    let info = read_server_info(&mut stream, protocol).unwrap().unwrap();
    assert_eq!(info.server_name, "", "the fixture demo names no server");
    // The name is the message's last string, which only the replay flag follows: its terminating
    // zero byte ends one bit before the message does
    let name_start = stream.pos() - 1 - 8;

    let bits = BitReadStream::new(BitReadBuffer::new(start, LittleEndian));
    let mut spliced = Vec::new();
    let mut writer = BitWriteStream::new(&mut spliced, LittleEndian);
    writer
        .write_bits(&bits.clone().read_bits(name_start).unwrap())
        .unwrap();
    writer.write_string(name, None).unwrap();
    let mut rest = bits;
    rest.set_pos(name_start + 8).unwrap();
    writer.write_bits(&rest).unwrap();
    [header, &spliced].concat()
}

/// `header` made the header of a SourceTV demo, which SourceTV names its client in
pub fn make_stv_header(header: &mut [u8]) {
    const NICK: std::ops::Range<usize> = 8 + 4 + 4 + 260..8 + 4 + 4 + 260 + 260;

    let nick = b"SourceTV Demo";
    header[NICK].fill(0);
    header[NICK.start..NICK.start + nick.len()].copy_from_slice(nick);
}

/// `demo`, which starts as [`test_demo_header`] does, made the start of a demo a player recorded
/// while watching a SourceTV relay: a POV demo's header, and a `svc_ServerInfo` flagged as a
/// SourceTV server's, which names the relay
pub fn make_relay_server_info(demo: &mut [u8]) {
    use bitbuffer::BitRead;
    use tf_demo_parser::demo::{header::Header, message::ServerInfoMessage};

    use crate::demo::{HEADER_SIZE, read_server_info};

    let protocol = Header::read(&mut tf_demo_parser::Demo::new(demo).get_stream())
        .unwrap()
        .protocol;
    let info = |demo: &[u8]| {
        let mut stream = tf_demo_parser::Demo::new(demo.get(HEADER_SIZE..).unwrap()).get_stream();
        let info = read_server_info(&mut stream, protocol).unwrap().unwrap();
        (info, stream.pos())
    };
    let (pov, end) = info(demo);
    assert!(!pov.stv, "the fixture demo is a POV demo");
    // Counted back from the message's end: the replay flag, the null-terminated strings, the
    // one-byte platform, the rest of the second part (the tick interval, the player count and the
    // slot), the map's hash, then the first part's fields after the flag (`max_classes`,
    // `max_crc`, `dedicated`) and the flag itself
    let strings: usize = [&pov.game, &pov.map, &pov.skybox, &pov.server_name]
        .iter()
        .map(|text| (text.len() + 1) * 8)
        .sum();
    let hash = if protocol > 17 { 16 * 8 } else { 4 * 8 };
    let flag =
        end - usize::from(protocol > 15) - strings - 8 - (8 + 8 + 32) - hash - (1 + 32 + 16) - 1;
    *demo.get_mut(HEADER_SIZE + flag / 8).unwrap() |= 1 << (flag % 8);
    assert_eq!(
        info(demo).0,
        ServerInfoMessage { stv: true, ..pov },
        "only the flag changed"
    );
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

/// A demo has the header of a copy of it, by another name, stamp and sidecar, or of more of it,
/// and not that of another recording
#[test]
fn test_same_header() {
    let demo = read_demo(TEST_DEMO).unwrap();

    let mut copy = demo.clone();
    copy.name = "copy".into();
    copy.path = "/elsewhere/copy.dem".into();
    copy.filesize += 1;
    copy.stamp.file_size += 1;
    copy.events.clear();
    copy.tags.clear();
    assert!(demo.same_header(&copy));

    for other in [
        |demo: &mut Demo| demo.num_ticks += 1,
        |demo: &mut Demo| demo.playback_time += 0.015,
        |demo: &mut Demo| demo.map_name = "cp_gullywash_f9".into(),
        |demo: &mut Demo| demo.server_name = "127.0.0.1:27015".into(),
        |demo: &mut Demo| demo.client_name = "Other".into(),
        |demo: &mut Demo| demo.is_stv = true,
    ] {
        let mut another = demo.clone();
        other(&mut another);
        assert!(!demo.same_header(&another), "{another:?}");
    }
}

/// The paths of `demos` sorted by `key`, from either order to begin with
fn sorted_paths<'a>(key: SortKey, reverse: bool, demos: &[&'a Demo]) -> Vec<&'a str> {
    let sort = |mut demos: Vec<&'a Demo>| {
        sort_demos_by(&mut demos, key, reverse, |demo| *demo);
        demos
            .into_iter()
            .map(|demo| demo.path.as_str())
            .collect::<Vec<_>>()
    };
    let paths = sort(demos.to_vec());
    assert_eq!(sort(demos.iter().rev().copied().collect()), paths);
    paths
}

/// Sorted by the number of bookmarks, the killstreaks TF2 marked don't count, as a row's count
/// leaves them out
#[test]
fn test_sort_by_bookmarks() {
    use crate::demo::{DemoEvent, DemoEventType};

    let event = |name, tick| DemoEvent {
        name,
        value: String::new(),
        tick,
    };
    let demo = read_demo(TEST_DEMO).unwrap();

    // Five killstreaks, and two bookmarks: the second has more. Their paths, which order demos
    // with as many, are the other way round, so that only the counts give this order.
    let mut killstreaks = demo.clone();
    killstreaks.path = "/demos/b.dem".into();
    killstreaks.events = (0..5)
        .map(|tick| event(DemoEventType::Killstreak, tick))
        .collect();
    let mut bookmarks = demo;
    bookmarks.path = "/demos/a.dem".into();
    bookmarks.events = (0..2)
        .map(|tick| event(DemoEventType::Bookmark, tick))
        .collect();

    let sort = |reverse| sorted_paths(SortKey::BookmarkCount, reverse, &[&killstreaks, &bookmarks]);
    assert_eq!(sort(false), ["/demos/b.dem", "/demos/a.dem"]);
    assert_eq!(sort(true), ["/demos/a.dem", "/demos/b.dem"]);
}

/// Sorted by file name or map name, capitals and accents don't set names apart, as they don't for
/// the search, and the numbers in them go in order
#[test]
fn test_sort_by_name() {
    // In order, which isn't their bytes': those have "Zeta" before "alpha", "borneo" before
    // "bädwater" and "alpha10" before "alpha2"
    const NAMES: [&str; 11] = [
        "2025-12-31_23-59-59",
        "2026-01-01_00-00-00",
        // Names that fold alike, by their bytes
        "Alpha",
        "alpha",
        // One number written two ways, by its text
        "alpha02",
        "alpha2",
        "Alpha10",
        "alpha0100",
        "bädwater",
        "borneo",
        "Zeta",
    ];
    let demo = read_demo(TEST_DEMO).unwrap();
    let named = |name: &str, path: String| {
        let mut demo = demo.clone();
        demo.name = name.into();
        demo.map_name = name.into();
        demo.path = path;
        demo
    };
    // The paths are in the other order, so that the names' order doesn't come from them
    let demos: Vec<Demo> = (0..NAMES.len())
        .rev()
        .zip(NAMES)
        .map(|(number, name)| named(name, format!("/demos/{number:02}.dem")))
        .collect();
    let in_order: Vec<&str> = demos.iter().map(|demo| demo.path.as_str()).collect();
    let reversed: Vec<&str> = in_order.iter().rev().copied().collect();
    // From another order than either expected
    let mut shuffled: Vec<&Demo> = demos.iter().collect();
    shuffled.rotate_left(4);
    shuffled.swap(0, 5);
    for key in [SortKey::Name, SortKey::MapName] {
        assert_eq!(sorted_paths(key, false, &shuffled), in_order, "{key:?}");
        assert_eq!(sorted_paths(key, true, &shuffled), reversed, "{key:?}");
    }

    // The same name, by path
    let a = named("alpha", "/demos/a.dem".into());
    let b = named("alpha", "/demos/b.dem".into());
    assert_eq!(
        sorted_paths(SortKey::Name, false, &[&b, &a]),
        ["/demos/a.dem", "/demos/b.dem"]
    );
}

#[test]
fn test_natural_order() {
    use std::cmp::Ordering::{Equal, Greater, Less};

    use crate::demo::natural_order;

    /// What the random texts are made of
    const ALPHABET: [&str; 12] = ["0", "00", "1", "2", "9", "10", "a", "B", "_", "-", " ", "é"];

    for (a, b, ordering) in [
        ("demo2", "demo10", Less),
        ("cp_process_f12", "cp_process_f5", Greater),
        ("demo", "demo1", Less),
        ("", "0", Less),
        ("", "", Equal),
        // The zeros a number starts with don't count
        ("demo02", "demo2", Equal),
        ("demo002x", "demo2a", Greater),
        ("0", "000", Equal),
        ("00", "1", Less),
        // Each number of a name
        ("1.9.3", "1.10.2", Less),
        ("match2-round10", "match2-round9", Greater),
        // Longer than any integer
        (
            "99999999999999999999999999999999999999998",
            "99999999999999999999999999999999999999999",
            Less,
        ),
        (
            "100000000000000000000000000000000000000000",
            "99999999999999999999999999999999999999999",
            Greater,
        ),
        // A digit and another character, by their bytes
        ("a1", "aa", Less),
        ("a1", "a-", Greater),
        ("ä1", "ä", Greater),
    ] {
        assert_eq!(natural_order(a, b), ordering, "{a:?} and {b:?}");
        assert_eq!(natural_order(b, a), ordering.reverse(), "{b:?} and {a:?}");
    }

    // It's an order: sorted by it, every text is before each that follows it. Texts no pair of
    // which it could order that way, as it could none of a < b < c < a, would fail here.
    let mut rng = fastrand::Rng::with_seed(0x0050_27ed);
    let mut texts: Vec<String> = (0..1500)
        .map(|_| {
            let len = rng.usize(0..8);
            (0..len)
                .map(|_| ALPHABET[rng.usize(0..ALPHABET.len())])
                .collect()
        })
        .collect();
    texts.sort_by(|a, b| natural_order(a, b));
    for (index, a) in texts.iter().enumerate() {
        for b in &texts[index..] {
            assert_ne!(natural_order(a, b), Greater, "{a:?} and {b:?}");
            assert_ne!(natural_order(b, a), Less, "{b:?} and {a:?}");
        }
    }
}

/// The name of the server a POV demo was recorded on is read from its start, as its parse has it
#[test]
fn test_the_server_name_is_read_from_the_start() {
    use crate::demo::{read_demo_details, read_demo_start};

    let start = |path: &Path| read_demo_start(path.to_str().unwrap()).unwrap();
    // The fixture demo names none
    let (_header, fingerprint, hostname) = start(Path::new(TEST_DEMO));
    assert_eq!(hostname, None);
    let (summary, _stamp) = read_demo_details(Path::new(TEST_DEMO), &|| false).unwrap();
    assert_eq!(summary.server_name, "");
    assert_eq!(
        fingerprint,
        crate::demo::read_fingerprint(TEST_DEMO).unwrap()
    );

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.dem");
    let named = test_demo_header_with_server_name("Uncletopia | Chicago | 4 | All Maps+");
    fs::write(&path, &named).unwrap();
    assert_eq!(
        start(&path).2.as_deref(),
        Some("Uncletopia | Chicago | 4 | All Maps+")
    );

    // A demo cut short of the name has none, but its header reads
    for len in [crate::demo::HEADER_SIZE, 1200] {
        fs::write(&path, named.get(..len).unwrap()).unwrap();
        let (header, _fingerprint, hostname) = start(&path);
        assert_eq!(
            (header.map.as_str(), hostname),
            ("cp_process_f5", None),
            "{len}"
        );
    }

    // A first packet that says it ends before the message does has none: the bytes after it
    // aren't its. One that ends with it has it.
    let (length_at, message_len) = {
        use bitbuffer::BitRead;
        use tf_demo_parser::demo::{
            header::Header,
            packet::{PacketType, message::MessagePacketMeta},
        };

        use crate::demo::{HEADER_SIZE, read_server_info};

        let bytes = &named[HEADER_SIZE..];
        let mut stream = tf_demo_parser::Demo::new(bytes).get_stream();
        PacketType::read(&mut stream).unwrap();
        let _tick: u32 = stream.read().unwrap();
        let _meta: MessagePacketMeta = stream.read().unwrap();
        // The packet's fields before its length are whole bytes
        let length_at = stream.pos() / 8;
        let protocol = Header::read(&mut tf_demo_parser::Demo::new(&named).get_stream())
            .unwrap()
            .protocol;
        let mut stream = tf_demo_parser::Demo::new(bytes).get_stream();
        read_server_info(&mut stream, protocol).unwrap().unwrap();
        let message_end = stream.pos().div_ceil(8);
        (HEADER_SIZE + length_at, message_end - (length_at + 4))
    };
    for (len, hostname) in [
        (message_len - 1, None),
        (message_len, Some("Uncletopia | Chicago | 4 | All Maps+")),
    ] {
        let mut packet = named.clone();
        packet[length_at..length_at + 4]
            .copy_from_slice(&u32::try_from(len).unwrap().to_le_bytes());
        fs::write(&path, &packet).unwrap();
        assert_eq!(start(&path).2.as_deref(), hostname, "{len}");
    }

    // A SourceTV demo's names its relay, not the server
    let mut stv = named.clone();
    make_stv_header(&mut stv);
    fs::write(&path, &stv).unwrap();
    assert_eq!(start(&path).2, None);
    // So does that of a demo recorded on a relay, whose header is a POV demo's
    let mut relay = named;
    make_relay_server_info(&mut relay);
    fs::write(&path, &relay).unwrap();
    assert_eq!(start(&path).2, None);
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
