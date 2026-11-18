use std::{
    cmp::Ordering,
    ffi::OsStr,
    fs::{self, File, read_dir},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use bitbuffer::BitRead;
use log::warn;
use serde::{Deserialize, Serialize};

use crate::demo_cache::DemoMetadataCache;

use self::{
    analyser::{GameDetailsAnalyser, GameSummary},
    error::Result,
};

pub use self::error::Error;

pub mod analyser;
pub mod error;

pub const HEADER_SIZE: usize = 8 + 4 + 4 + 260 + 260 + 260 + 260 + 4 + 4 + 4 + 4;

#[cfg_attr(test, derive(PartialEq))]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum DemoEventType {
    Bookmark,
    Killstreak,
}

#[cfg_attr(test, derive(PartialEq))]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DemoEvent {
    pub name: DemoEventType,
    pub value: String,
    pub tick: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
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
    pub fn new(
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

    pub fn json_path(&self) -> PathBuf {
        Path::new(&self.path).with_extension("json")
    }
}

// This uses `&'a Vec` instead of just `Vec` so we don't have to copy
// the entire Vector to serialize it
#[derive(Serialize)]
pub struct DemoJsonFileSer<'a> {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: &'a Vec<DemoEvent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: &'a Vec<String>,
}

// Since deserializing a struct with lifetimes is not supported,
// we have to do a bit of code duplication here and make a second
// struct for deserializing
#[derive(Deserialize)]
pub struct DemoJsonFileDe {
    pub events: Option<Vec<DemoEvent>>,
    pub tags: Option<Vec<String>>,
}

/// Whether a demo was recorded by SourceTV, judging by its header.
///
/// SourceTV writes the fixed client name "SourceTV Demo". Its server field holds the server's
/// name, which is empty only in some older demos.
pub fn is_stv_header(header: &tf_demo_parser::demo::header::Header) -> bool {
    header.nick == "SourceTV Demo" || header.server.is_empty()
}

/// Read the header of the demo file at `path`.
///
/// # Errors
/// This fails in the following cases:
/// - The file is not able to be opened, possibly because it doesn't exist or the user has insufficient permissions
/// - The file is incomplete or has an invalid header
/// - The file header indicates that this demo was recorded for a game that is not TF2
pub fn read_demo_header(path: &str) -> Result<tf_demo_parser::demo::header::Header> {
    let mut file = File::open(path)?;

    let mut buf = [0u8; HEADER_SIZE];
    file.read_exact(&mut buf)?;

    let demo = tf_demo_parser::Demo::new(&buf);

    let mut stream = demo.get_stream();
    let header = tf_demo_parser::demo::header::Header::read(&mut stream)?;

    if header.game != *"tf" {
        return Err(Error::NotTf2);
    }

    Ok(header)
}

/// Read the JSON file at `json_path` and extract lists of tags and events, which are empty if
/// there is no such file
///
/// # Errors
/// If the file can't be read, or doesn't hold valid JSON of the expected shape
pub fn read_sidecar(json_path: &Path) -> Result<(Vec<DemoEvent>, Vec<String>)> {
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
pub fn read_events_and_tags(json_path: &Path) -> (Vec<DemoEvent>, Vec<String>) {
    read_sidecar(json_path).unwrap_or_else(|error| {
        warn!("Could not read {}: {error}", json_path.display());
        Default::default()
    })
}

/// Read the demo at `path`.
/// This will also read events and tags from the associated JSON file, if it exists.
pub fn read_demo(path: &str) -> Result<Demo> {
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
    let header = read_demo_header(path)?;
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
pub fn read_demo_paths_in_directory(dir_path: &str) -> Result<Vec<(String, FileStamp)>> {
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

pub fn read_demos_in_directory(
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

#[derive(Default, Clone, Copy, PartialEq, Deserialize)]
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

fn compare_demos_by(key: SortKey, reverse: bool, d1: &Demo, d2: &Demo) -> Ordering {
    let ordering = match key {
        SortKey::Name => Ord::cmp(&d1.name, &d2.name),
        SortKey::FileSize => Ord::cmp(&d1.filesize, &d2.filesize),
        SortKey::Birthtime => Ord::cmp(&d1.birthtime, &d2.birthtime),
        SortKey::MapName => Ord::cmp(&d1.map_name, &d2.map_name),
        SortKey::EventCount => Ord::cmp(&d1.events.len(), &d2.events.len()),
        SortKey::PlaybackTime => {
            PartialOrd::partial_cmp(&d1.playback_time, &d2.playback_time).unwrap_or(Ordering::Equal)
        }
    };

    if reverse {
        ordering.reverse()
    } else {
        ordering
    }
}

#[derive(Debug, PartialEq, Deserialize)]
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
        self.matches_type(demo)
            && self.matches_event(demo)
            && self.matches_name(demo)
            && self.matches_free_text(demo)
            && self.matches_has(demo)
            && self.matches_map(demo)
            && self.matches_client(demo)
            && self.matches_tag(demo)
            && self.not.iter().all(|filter| !filter.matches(demo))
    }

    fn matches_type(&self, demo: &Demo) -> bool {
        if self.demo_type.is_empty() {
            return true;
        }

        let demo_type = if demo.is_stv { "stv" } else { "pov" };
        self.demo_type.iter().any(|query| demo_type.contains(query))
    }

    fn matches_event(&self, demo: &Demo) -> bool {
        if self.event.is_empty() {
            return true;
        }

        let events: Vec<_> = demo
            .events
            .iter()
            .map(|event| event.value.to_lowercase())
            .collect();

        self.event
            .iter()
            .any(|query| events.iter().any(|event| event.contains(query)))
    }

    fn matches_name(&self, demo: &Demo) -> bool {
        if self.file_name.is_empty() {
            return true;
        }

        let demo_name = demo.name.to_lowercase();

        self.file_name.iter().any(|query| demo_name.contains(query))
    }

    fn matches_free_text(&self, demo: &Demo) -> bool {
        if self.free_text.is_empty() {
            return true;
        }

        let Demo {
            name,
            events,
            tags,
            server_name,
            client_name,
            map_name,
            ..
        } = demo;

        let fields: Vec<_> = [name, server_name, client_name, map_name]
            .into_iter()
            .chain(events.iter().map(|event| &event.value))
            .chain(tags)
            .map(|field| field.to_lowercase())
            .collect();

        self.free_text
            .iter()
            .any(|query| fields.iter().any(|field| field.contains(query)))
    }

    fn matches_has(&self, demo: &Demo) -> bool {
        self.has.is_empty()
            || self.has.iter().any(|query| match query.as_str() {
                "events" => !demo.events.is_empty(),
                "tags" => !demo.tags.is_empty(),
                _ => false,
            })
    }

    fn matches_map(&self, demo: &Demo) -> bool {
        if self.map_name.is_empty() {
            return true;
        }

        let map_name = demo.map_name.to_lowercase();

        self.map_name.iter().any(|query| map_name.contains(query))
    }

    fn matches_client(&self, demo: &Demo) -> bool {
        if self.player_name.is_empty() {
            return true;
        }

        let client_name = demo.client_name.to_lowercase();

        self.player_name
            .iter()
            .any(|query| client_name.contains(query))
    }

    fn matches_tag(&self, demo: &Demo) -> bool {
        if self.tag_name.is_empty() {
            return true;
        }

        let tags: Vec<_> = demo.tags.iter().map(|tag| tag.to_lowercase()).collect();

        self.tag_name
            .iter()
            .any(|query| tags.iter().any(|tag| tag.contains(query)))
    }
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

pub fn sort_demos(demos: &mut [Arc<Demo>], sort_key: SortKey, reverse: bool) {
    demos.sort_unstable_by(|d1, d2| compare_demos_by(sort_key, reverse, d1, d2));
}

pub fn filter_demos(demos: &[Arc<Demo>], filters: &[Filter]) -> Vec<Arc<Demo>> {
    let filters: Filters = filters.iter().collect();

    demos
        .iter()
        .filter(|demo| filters.matches(demo))
        .cloned()
        .collect()
}

pub fn write_events_and_tags(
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

    let mut file = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .create(true)
        .open(json_path)?;

    // Use tabs for indentation to reproduce the style TF2 produces
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    let mut serializer = serde_json::Serializer::with_formatter(Vec::new(), formatter);
    let new_content = DemoJsonFileSer { events, tags };
    new_content.serialize(&mut serializer)?;

    file.write_all(&serializer.into_inner())?;
    Ok(())
}

/// A demo file's modification time and size, which tell whether a parsed-demo cache entry still
/// describes it
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileStamp {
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
pub fn read_demo_details(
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
