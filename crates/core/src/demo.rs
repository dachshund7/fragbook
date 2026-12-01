use std::{
    cmp::Ordering,
    fs::{self, File},
    io::{ErrorKind, Read},
    panic,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use bitbuffer::BitRead;
use log::warn;
use serde::{Deserialize, Serialize};
use tf_demo_parser::{
    MessageType, Parse, ParserState,
    demo::{
        header::Header,
        message::{PrintMessage, ServerInfoMessage},
        packet::{PacketType, message::MessagePacketMeta},
    },
};

use crate::disk_cache::write_atomically;

use self::{
    analyzer::{GameDetailsAnalyzer, GameSummary},
    error::Result,
};

pub use self::error::Error;

pub mod analyzer;
pub mod error;

pub(crate) const HEADER_SIZE: usize = 8 + 4 + 4 + 260 + 260 + 260 + 260 + 4 + 4 + 4 + 4;

/// How much of a demo after its header [`read_demo_start`] reads for the server's name, which
/// ends in the first 1.5 KB of every demo measured: room to spare
const START_SIZE: usize = 8 * 1024;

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

impl DemoEvent {
    /// Whether it's a bookmark, rather than a killstreak TF2 marked
    #[must_use]
    pub const fn is_bookmark(&self) -> bool {
        matches!(self.name, DemoEventType::Bookmark)
    }
}

#[derive(Clone, Debug, PartialEq)]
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
    /// The stamp the file had as it was read, which tells another file at the path, or more of
    /// this one, from this one
    pub stamp: FileStamp,
}

impl Demo {
    pub(crate) fn new(
        name: String,
        path: String,
        header: Header,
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
            stamp: FileStamp::of(metadata),
        }
    }

    pub(crate) fn json_path(&self) -> PathBuf {
        Path::new(&self.path).with_extension("json")
    }

    /// The demo's bookmarks, without the killstreaks TF2 marked: what `has:bookmarks` and
    /// `bookmark:` look in, what a row counts and what the list sorts by
    pub fn bookmarks(&self) -> impl Iterator<Item = &DemoEvent> {
        self.events.iter().filter(|event| event.is_bookmark())
    }

    /// Whether `other` has this demo's header, as more of the same recording does: a file being
    /// written under its header, as a copy, keeps it throughout, where two recordings differ in
    /// it, by their length at least. TF2 writes the header last, so a demo it's recording has
    /// none to read. The name, the path, the stamp and the sidecar's events and tags aren't the
    /// header's.
    #[must_use]
    pub fn same_header(&self, other: &Self) -> bool {
        self.server_name == other.server_name
            && self.client_name == other.client_name
            && self.map_name == other.map_name
            && self.playback_time.to_bits() == other.playback_time.to_bits()
            && self.num_ticks == other.num_ticks
            && self.is_stv == other.is_stv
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
pub(crate) fn is_stv_header(header: &Header) -> bool {
    header.nick == "SourceTV Demo" || header.server.is_empty()
}

/// Read the header of the demo file at `path`.
///
/// # Errors
/// This fails in the following cases:
/// - The file is not able to be opened, possibly because it doesn't exist or the user has insufficient permissions
/// - The file is incomplete or has an invalid header
/// - The file header indicates that this demo was recorded for a game that is not TF2
pub(crate) fn read_demo_header(path: &str) -> Result<(Header, Fingerprint)> {
    read_header(&mut File::open(path)?)
}

/// Like [`read_demo_header`], with the name of the server a POV demo was recorded on, whose header
/// has only its address, from the `svc_ServerInfo` at the start of the demo's first signon packet.
/// A SourceTV demo has none: its header names the server, and its `svc_ServerInfo` the SourceTV
/// relay (`tv_name`, `SourceTV` as often as not), which a search shouldn't take for the server.
/// Nor does a demo a player recorded while watching a relay: its header is a POV demo's, but its
/// `svc_ServerInfo` is the relay's, flagged as SourceTV's, which the parse goes by too.
///
/// The name is read on a best-effort basis: a demo it can't be read from has none, as does one
/// that names no server.
///
/// # Errors
/// As [`read_demo_header`]
pub(crate) fn read_demo_start(path: &str) -> Result<(Header, Fingerprint, Option<String>)> {
    let mut file = File::open(path)?;
    let (header, fingerprint) = read_header(&mut file)?;
    if is_stv_header(&header) {
        return Ok((header, fingerprint, None));
    }
    // Its size, so that it's read at once
    let mut start = Vec::with_capacity(START_SIZE);
    if let Err(error) = file.take(START_SIZE as u64).read_to_end(&mut start) {
        log::debug!("Could not read the start of {path}: {error}");
        return Ok((header, fingerprint, None));
    }
    let protocol = header.protocol;
    // The parser's code, on whatever bytes the file has: a panic in it mustn't end the thread
    let hostname = match panic::catch_unwind(|| read_server_name(&start, protocol)) {
        Ok(Ok(name)) => name.filter(|name| !name.is_empty()),
        Ok(Err(error)) => {
            log::debug!("Could not read the server's name from {path}: {error}");
            None
        }
        Err(_) => {
            log::warn!("Reading the server's name from {path} panicked");
            None
        }
    };
    Ok((header, fingerprint, hostname))
}

/// The server's name in `start`, the bytes after the header of a demo of `protocol`, unless it's
/// a SourceTV relay's
fn read_server_name(start: &[u8], protocol: u32) -> tf_demo_parser::Result<Option<String>> {
    let mut stream = tf_demo_parser::Demo::new(start).get_stream();
    Ok(read_server_info(&mut stream, protocol)?
        .filter(|info| !info.stv)
        .map(|info| info.server_name))
}

/// The `svc_ServerInfo` of the first signon packet, which `stream` is at the start of, in a demo of
/// `protocol`. It comes first, but for a `svc_Print` of the server's in POV demos. Only the
/// messages up to it are read, not the packet: the parser reads a whole packet before any of its
/// messages, 130 to 180 KB in the demos measured, and the message ends in a demo's first 1.5 KB.
/// A message that doesn't end within the packet's length isn't the packet's, as the parser has
/// it, and isn't taken: what follows it is the next packet's.
pub(crate) fn read_server_info(
    stream: &mut tf_demo_parser::Stream,
    protocol: u32,
) -> tf_demo_parser::Result<Option<ServerInfoMessage>> {
    if PacketType::read(stream)? != PacketType::Signon {
        return Ok(None);
    }
    let _tick: u32 = stream.read()?;
    let _meta: MessagePacketMeta = stream.read()?;
    let length: u32 = stream.read()?;
    // In `stream`'s positions rather than a stream of the packet's own (`read_bits`), whose
    // positions would start at 0, so that `stream` is left after the message
    let Some(end) = usize::try_from(length)
        .ok()
        .and_then(|length| length.checked_mul(8))
        .and_then(|bits| bits.checked_add(stream.pos()))
    else {
        return Ok(None);
    };
    let state = ParserState::new(protocol, |_| false, false);
    for _ in 0..4 {
        match MessageType::read(stream)? {
            MessageType::ServerInfo => {
                let info = ServerInfoMessage::parse(stream, &state)?;
                // A `svc_Print` before it that overran the packet makes it overrun it too
                return Ok((stream.pos() <= end).then_some(info));
            }
            MessageType::Print => {
                PrintMessage::read(stream)?;
            }
            MessageType::Empty => {}
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// Reads a demo's header from the start of `file`, and leaves `file` just after it
fn read_header(file: &mut File) -> Result<(Header, Fingerprint)> {
    // From the file read, so that the size and the bytes are of one file
    let file_size = file.metadata()?.len();

    let mut buf = [0u8; HEADER_SIZE];
    file.read_exact(&mut buf)?;

    let demo = tf_demo_parser::Demo::new(&buf);

    let mut stream = demo.get_stream();
    let header = Header::read(&mut stream)?;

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

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortKey {
    #[default]
    Name,
    FileSize,
    Birthtime,
    MapName,
    BookmarkCount,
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
        SortKey::BookmarkCount => d1.bookmarks().count().cmp(&d2.bookmarks().count()),
        SortKey::PlaybackTime => d1.playback_time.total_cmp(&d2.playback_time),
    }
    .then_with(|| d1.path.cmp(&d2.path));

    if reverse {
        ordering.reverse()
    } else {
        ordering
    }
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
    // demo's events and tags (`DemoMetadataCache::edit_sidecar`)
    write_atomically(json_path, &serializer.into_inner())?;
    Ok(())
}

/// A demo file's modification time and size, which tell whether a parsed-demo cache entry still
/// describes it, and whether a demo's header and its summary are of the same file
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub modified_time: SystemTime,
    pub file_size: u64,
}

impl FileStamp {
    pub(crate) fn of(metadata: &fs::Metadata) -> Self {
        Self {
            modified_time: metadata.modified().unwrap_or(UNIX_EPOCH),
            file_size: metadata.len(),
        }
    }

    /// Whether this may be a later stamp of a file being written that was at `earlier`, which only
    /// gets longer, and newer
    #[must_use]
    pub fn may_follow(&self, earlier: Self) -> bool {
        self.file_size >= earlier.file_size && self.modified_time >= earlier.modified_time
    }
}

/// How long after its last change a demo is left alone. TF2 may still be recording it, and writes
/// the header last.
pub const MIN_AGE: Duration = Duration::from_mins(1);

/// When a demo modified at `modified` will have been left alone for [`MIN_AGE`], as an [`Instant`]
/// that `now` is `now_instant`, if it hasn't been yet
///
/// A modification time in the future comes from a skewed clock, not from TF2 writing the demo
/// now. Waiting for it to pass could take hours, so the demo counts as left alone.
#[must_use]
pub fn settles_at(modified: SystemTime, now: SystemTime, now_instant: Instant) -> Option<Instant> {
    let Ok(age) = now.duration_since(modified) else {
        return None;
    };

    MIN_AGE
        .checked_sub(age)
        .filter(|remaining| !remaining.is_zero())
        .map(|remaining| now_instant + remaining)
}

/// Parses the demo at `path`, and returns its summary with the stamp of the file as it was read
///
/// `canceled` is checked after each megabyte read and each packet parsed; once it returns true,
/// the parse stops with [`Error::Canceled`]. It's a cheap check, such as an atomic load.
///
/// The stamp is taken from the open file before reading it. A demo that TF2 is still writing, or
/// that is still being copied, can change during the parse, and the parser treats a truncated demo
/// as a complete one. With a stamp taken afterwards, the summary of the partial demo would pass
/// for the summary of the finished one.
pub(crate) fn read_demo_details(
    path: &Path,
    canceled: &dyn Fn() -> bool,
) -> Result<(GameSummary, FileStamp)> {
    const CHUNK_SIZE: u64 = 1024 * 1024;

    let file = File::open(path)?;
    let stamp = FileStamp::of(&file.metadata()?);

    // Read in chunks, so that a canceled parse of a large demo on a slow disk stops before it's
    // read in full
    let mut bytes = Vec::with_capacity(usize::try_from(stamp.file_size).unwrap_or_default());
    while (&file).take(CHUNK_SIZE).read_to_end(&mut bytes)? > 0 {
        if canceled() {
            return Err(Error::Canceled);
        }
    }
    // Closed before the parse, so that a demo can be renamed or deleted on Windows meanwhile
    drop(file);

    let demo = tf_demo_parser::Demo::new(&bytes);

    let analyzer = GameDetailsAnalyzer::default();

    // Only the messages the analyzer handles are parsed, and those the parser needs itself
    let parser = tf_demo_parser::DemoParser::new_with_analyser(demo.get_stream(), analyzer);
    let (_header, mut ticker) = parser.ticker()?;

    while ticker.tick()? {
        if canceled() {
            return Err(Error::Canceled);
        }
    }

    Ok((ticker.into_state(), stamp))
}
