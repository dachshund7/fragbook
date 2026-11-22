use std::{
    cmp::Ordering,
    ffi::OsStr,
    fs::{self, File, read_dir},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use bitbuffer::BitRead;
use log::warn;
use serde::{Deserialize, Serialize};

use crate::{demo_cache::DemoMetadataCache, disk_cache::write_atomically};

use self::{
    analyser::{GameDetailsAnalyser, GameSummary},
    error::Result,
};

pub use self::error::Error;

pub mod analyser;
pub mod error;

pub(crate) const HEADER_SIZE: usize = 8 + 4 + 4 + 260 + 260 + 260 + 260 + 4 + 4 + 4 + 4;

/// The bytes at the start of a demo that its [`Fingerprint`] covers: the header as TF2 writes it.
/// Not [`HEADER_SIZE`], which is what the parser reads: this one never changes.
const FINGERPRINT_HEADER_LEN: usize = 1072;

const _: () = assert!(
    HEADER_SIZE >= FINGERPRINT_HEADER_LEN,
    "the header read must hold what the fingerprint covers"
);

/// What tells a demo apart from every other, whatever its name, folder or mtime: SHA-256 of the
/// file's size, as 8 little-endian bytes, then its first 1072 bytes. The header holds the server,
/// the client, the map, the duration and the counts of ticks, frames and signon bytes, so two
/// recordings with the same fingerprint are in practice the same recording.
///
/// NEVER change how it's made: play history keeps demos by it, so a change makes every demo
/// unplayed. `test_fingerprint_is_stable` pins it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    fn of(file_size: u64, header: &[u8; FINGERPRINT_HEADER_LEN]) -> Self {
        use sha2::{Digest, Sha256};

        let mut hasher = Sha256::new();
        hasher.update(file_size.to_le_bytes());
        hasher.update(header);
        Self(hasher.finalize().into())
    }

    #[must_use]
    pub(crate) fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The fingerprint kept as these bytes, if they're one
    #[must_use]
    pub(crate) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        bytes.try_into().ok().map(Self)
    }
}

impl std::fmt::Debug for Fingerprint {
    /// The first 8 bytes, in hex: enough to tell demos apart in a log
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for byte in self.0.iter().take(8) {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DemoEventType {
    Bookmark,
    Killstreak,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DemoEvent {
    pub name: DemoEventType,
    pub value: String,
    pub tick: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Demo {
    pub name: String,
    pub path: String,
    pub birthtime: u64,
    pub filesize: u64,
    pub events: Vec<DemoEvent>,
    pub tags: Vec<String>,
    pub server_name: String,
    pub client_name: String,
    pub map_name: String,
    pub playback_time: f32,
    pub num_ticks: u32,
    pub is_stv: bool,
}

impl Demo {
    pub(crate) fn new(
        name: String,
        path: String,
        header: tf_demo_parser::demo::header::Header,
        events: Vec<DemoEvent>,
        tags: Vec<String>,
        metadata: &fs::Metadata,
    ) -> Self {
        let is_stv = is_stv_header(&header);

        Self {
            name,
            path,
            birthtime: metadata
                .modified()
                .unwrap_or(UNIX_EPOCH)
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            filesize: metadata.len(),
            events,
            tags,
            server_name: header.server,
            client_name: header.nick,
            map_name: header.map,
            playback_time: header.duration,
            num_ticks: header.ticks,
            is_stv,
        }
    }

    pub(crate) fn json_path(&self) -> PathBuf {
        Path::new(&self.path).with_extension("json")
    }
}

// This uses `&'a Vec` instead of just `Vec` so we don't have to copy
// the entire Vector to serialize it
#[derive(Serialize)]
pub(crate) struct DemoJsonFileSer<'a> {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: &'a Vec<DemoEvent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: &'a Vec<String>,
}

// Since deserializing a struct with lifetimes is not supported,
// we have to do a bit of code duplication here and make a second
// struct for deserializing
#[derive(Deserialize)]
pub(crate) struct DemoJsonFileDe {
    pub events: Option<Vec<DemoEvent>>,
    pub tags: Option<Vec<String>>,
}

/// Whether a demo was recorded by SourceTV, judging by its header.
///
/// SourceTV writes the fixed client name "SourceTV Demo". Its server field holds the server's
/// name, which is empty only in some older demos.
pub(crate) fn is_stv_header(header: &tf_demo_parser::demo::header::Header) -> bool {
    header.nick == "SourceTV Demo" || header.server.is_empty()
}

/// Read the header of the demo file at `path`.
///
/// # Errors
/// This fails in the following cases:
/// - The file is not able to be opened, possibly because it doesn't exist or the user has insufficient permissions
/// - The file is incomplete or has an invalid header
/// - The file header indicates that this demo was recorded for a game that is not TF2
pub(crate) fn read_demo_header(
    path: &str,
) -> Result<(tf_demo_parser::demo::header::Header, Fingerprint)> {
    let mut file = File::open(path)?;
    // From the file read, so that the size and the bytes are of one file
    let file_size = file.metadata()?.len();

    let mut buf = [0u8; HEADER_SIZE];
    file.read_exact(&mut buf)?;

    let demo = tf_demo_parser::Demo::new(&buf);

    let mut stream = demo.get_stream();
    let header = tf_demo_parser::demo::header::Header::read(&mut stream)?;

    if header.game != *"tf" {
        return Err(Error::NotTf2);
    }

    let covered = buf
        .first_chunk()
        .expect("the header is at least as long as the fingerprint's part, as checked above");
    Ok((header, Fingerprint::of(file_size, covered)))
}

/// The fingerprint of the demo at `path`
///
/// # Errors
/// If the file can't be read, or isn't a TF2 demo
pub(crate) fn read_fingerprint(path: &str) -> Result<Fingerprint> {
    read_demo_header(path).map(|(_header, fingerprint)| fingerprint)
}

/// Read the JSON file at `json_path` and extract lists of tags and events, which are empty if
/// there is no such file
///
/// # Errors
/// If the file can't be read, or doesn't hold valid JSON of the expected shape
pub(crate) fn read_sidecar(json_path: &Path) -> Result<(Vec<DemoEvent>, Vec<String>)> {
    let bytes = match fs::read(json_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Default::default()),
        Err(error) => return Err(error.into()),
    };

    let DemoJsonFileDe { events, tags } = serde_json::from_slice(&bytes)?;

    Ok((events.unwrap_or_default(), tags.unwrap_or_default()))
}

/// Like [`read_sidecar`], but with empty lists for a file that can't be read or is invalid, for
/// showing the demo
pub(crate) fn read_events_and_tags(json_path: &Path) -> (Vec<DemoEvent>, Vec<String>) {
    read_sidecar(json_path).unwrap_or_else(|error| {
        warn!("Could not read {}: {error}", json_path.display());
        Default::default()
    })
}

/// Read the demo at `path`.
/// This will also read events and tags from the associated JSON file, if it exists.
pub(crate) fn read_demo(path: &str) -> Result<Demo> {
    let name: String = Path::new(path)
        .file_stem()
        .ok_or(Error::BadFilename)?
        .to_str()
        .ok_or(Error::BadFilename)?
        .to_owned();
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(Error::NotAFile);
    }
    let (header, _fingerprint) = read_demo_header(path)?;
    let (events, tags) = read_events_and_tags(&Path::new(path).with_extension("json"));
    Ok(Demo::new(
        name,
        path.into(),
        header,
        events,
        tags,
        &metadata,
    ))
}

/// Find all .dem files in the directory at `dir_path` and return their paths with their stamps,
/// leaving out paths that aren't valid UTF-8
///
/// The paths are the directory entries' own. Rebuilding one from the file stem would cut a name
/// like `match v1.2.dem` at its last dot. The stamps come from the directory entries too, which
/// on Windows costs no system call per file.
pub(crate) fn read_demo_paths_in_directory(dir_path: &str) -> Result<Vec<(String, FileStamp)>> {
    let mut demos = Vec::new();

    for dir_entry in read_dir(dir_path)?.flatten() {
        let path = dir_entry.path();
        if path.extension() != Some(OsStr::new("dem")) {
            continue;
        }

        if let Ok(metadata) = dir_entry.metadata()
            && metadata.is_file()
            && let Ok(path) = path.into_os_string().into_string()
        {
            demos.push((path, FileStamp::of(&metadata)));
        }
    }

    Ok(demos)
}

pub(crate) fn read_demos_in_directory(
    dir_path: &str,
    demo_cache: &mut DemoMetadataCache,
) -> Result<Vec<Arc<Demo>>> {
    let demos = read_demo_paths_in_directory(dir_path)?
        .into_iter()
        .filter_map(|(demo_path, stamp)| {
            demo_cache
                .get_listed_demo(&demo_path, stamp)
                .inspect_err(|error| log::warn!("Could not load demo at {demo_path}: {error}"))
                .ok()
        })
        .collect();

    Ok(demos)
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortKey {
    #[default]
    Name,
    FileSize,
    Birthtime,
    MapName,
    EventCount,
    PlaybackTime,
}

/// The order of two demos by `key`, and by path between demos the key doesn't tell apart, so that
/// a list sorted again keeps its order
pub(crate) fn compare_demos_by(key: SortKey, reverse: bool, d1: &Demo, d2: &Demo) -> Ordering {
    let ordering = match key {
        SortKey::Name => d1.name.cmp(&d2.name),
        SortKey::FileSize => d1.filesize.cmp(&d2.filesize),
        SortKey::Birthtime => d1.birthtime.cmp(&d2.birthtime),
        SortKey::MapName => d1.map_name.cmp(&d2.map_name),
        SortKey::EventCount => d1.events.len().cmp(&d2.events.len()),
        SortKey::PlaybackTime => d1.playback_time.total_cmp(&d2.playback_time),
    }
    .then_with(|| d1.path.cmp(&d2.path));

    if reverse {
        ordering.reverse()
    } else {
        ordering
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Filter {
    DemoType(String),
    Event(String),
    FileName(String),
    FreeText(String),
    Has(String),
    MapName(String),
    Not(Box<Filter>),
    PlayerName(String),
    TagName(String),
}

#[derive(Default, Debug)]
struct Filters {
    demo_type: Vec<String>,
    event: Vec<String>,
    file_name: Vec<String>,
    free_text: Vec<String>,
    has: Vec<String>,
    map_name: Vec<String>,
    not: Vec<Filters>,
    player_name: Vec<String>,
    tag_name: Vec<String>,
}

impl Filters {
    fn add_filter(&mut self, filter: &Filter) {
        match filter {
            Filter::DemoType(value) => self.demo_type.push(value.to_lowercase()),
            Filter::Event(value) => self.event.push(value.to_lowercase()),
            Filter::FileName(value) => self.file_name.push(value.to_lowercase()),
            Filter::FreeText(value) => self.free_text.push(value.to_lowercase()),
            Filter::Has(value) => self.has.push(value.to_lowercase()),
            Filter::MapName(value) => self.map_name.push(value.to_lowercase()),
            Filter::Not(filter) => {
                let mut excluded = Self::default();
                excluded.add_filter(filter);
                self.not.push(excluded);
            }
            Filter::PlayerName(value) => self.player_name.push(value.to_lowercase()),
            Filter::TagName(value) => self.tag_name.push(value.to_lowercase()),
        }
    }

    fn matches(&self, demo: &Demo) -> bool {
        let Demo {
            name,
            events,
            tags,
            server_name,
            client_name,
            map_name,
            is_stv,
            ..
        } = demo;
        let events = || events.iter().map(|event| event.value.as_str());
        let tags = || tags.iter().map(String::as_str);
        let demo_type = if *is_stv { "stv" } else { "pov" };
        let all_text = [name, server_name, client_name, map_name]
            .into_iter()
            .map(String::as_str)
            .chain(events())
            .chain(tags());

        matches_any(&self.demo_type, [demo_type])
            && matches_any(&self.event, events())
            && matches_any(&self.file_name, [name.as_str()])
            && matches_any(&self.free_text, all_text)
            && self.matches_has(demo)
            && matches_any(&self.map_name, [map_name.as_str()])
            && matches_any(&self.player_name, [client_name.as_str()])
            && matches_any(&self.tag_name, tags())
            && self.not.iter().all(|filter| !filter.matches(demo))
    }

    fn matches_has(&self, demo: &Demo) -> bool {
        self.has.is_empty()
            || self.has.iter().any(|query| match query.as_str() {
                "events" => !demo.events.is_empty(),
                "tags" => !demo.tags.is_empty(),
                _ => false,
            })
    }
}

/// Whether there are no `queries`, or one of them is part of one of `fields`, ignoring case. The
/// queries are lowercase already.
fn matches_any<'a>(queries: &[String], fields: impl IntoIterator<Item = &'a str>) -> bool {
    queries.is_empty()
        || fields.into_iter().any(|field| {
            let field = field.to_lowercase();
            queries.iter().any(|query| field.contains(query.as_str()))
        })
}

impl<'a> FromIterator<&'a Filter> for Filters {
    fn from_iter<T: IntoIterator<Item = &'a Filter>>(filters: T) -> Self {
        let mut result = Self::default();

        for filter in filters {
            result.add_filter(filter);
        }

        result
    }
}

pub(crate) fn sort_demos(demos: &mut [Arc<Demo>], sort_key: SortKey, reverse: bool) {
    demos.sort_unstable_by(|d1, d2| compare_demos_by(sort_key, reverse, d1, d2));
}

pub(crate) fn filter_demos(demos: &[Arc<Demo>], filters: &[Filter]) -> Vec<Arc<Demo>> {
    let filters: Filters = filters.iter().collect();

    demos
        .iter()
        .filter(|demo| filters.matches(demo))
        .cloned()
        .collect()
}

pub(crate) fn write_events_and_tags(
    json_path: &Path,
    events: &Vec<DemoEvent>,
    tags: &Vec<String>,
) -> Result<()> {
    if events.is_empty() && tags.is_empty() {
        return match fs::remove_file(json_path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
    }

    // Use tabs for indentation to reproduce the style TF2 produces
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut serializer = serde_json::Serializer::with_formatter(Vec::new(), formatter);
    let new_content = DemoJsonFileSer { events, tags };
    new_content.serialize(&mut serializer)?;

    // A partly written file would be invalid, and an invalid file blocks any further change to the
    // demo's events and tags (`DemoMetadataCache::update_sidecar`)
    write_atomically(json_path, &serializer.into_inner())?;
    Ok(())
}

/// A demo file's modification time and size, which tell whether a parsed-demo cache entry still
/// describes it
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct FileStamp {
    pub modified_time: SystemTime,
    pub file_size: u64,
}

impl FileStamp {
    pub fn of(metadata: &fs::Metadata) -> Self {
        Self {
            modified_time: metadata.modified().unwrap_or(UNIX_EPOCH),
            file_size: metadata.len(),
        }
    }
}

/// Parses the demo at `path`, and returns its summary with the stamp of the file as it was read
///
/// `cancelled` is checked after each megabyte read and each packet parsed; once it returns true,
/// the parse stops with [`Error::Cancelled`]. It's a cheap check, such as an atomic load.
///
/// The stamp is taken from the open file before reading it. A demo that TF2 is still writing, or
/// that is still being copied, can change during the parse, and the parser treats a truncated demo
/// as a complete one. With a stamp taken afterwards, the summary of the partial demo would pass
/// for the summary of the finished one.
pub(crate) fn read_demo_details(
    path: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<(GameSummary, FileStamp)> {
    const CHUNK_SIZE: u64 = 1024 * 1024;

    let file = File::open(path)?;
    let stamp = FileStamp::of(&file.metadata()?);

    // Read in chunks, so that a cancelled parse of a large demo on a slow disk stops before it's
    // read in full
    let mut bytes = Vec::with_capacity(usize::try_from(stamp.file_size).unwrap_or_default());
    while (&file).take(CHUNK_SIZE).read_to_end(&mut bytes)? > 0 {
        if cancelled() {
            return Err(Error::Cancelled);
        }
    }
    // Closed before the parse, so that a demo can be renamed or deleted on Windows meanwhile
    drop(file);

    let demo = tf_demo_parser::Demo::new(&bytes);

    let analyser = GameDetailsAnalyser::default();

    // Only the messages the analyser handles are parsed, and those the parser needs itself
    let parser = tf_demo_parser::DemoParser::new_with_analyser(demo.get_stream(), analyser);
    let (_header, mut ticker) = parser.ticker()?;

    while ticker.tick()? {
        if cancelled() {
            return Err(Error::Cancelled);
        }
    }

    Ok((ticker.into_state(), stamp))
}
