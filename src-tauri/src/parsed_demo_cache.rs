use std::{
    fs,
    hash::{Hash, Hasher},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use wyhash::WyHash;

use crate::{
    demo::{
        FileStamp,
        analyser::{self, GameSummary},
    },
    disk_cache::{DiskCache, Error, RetainCounts},
};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Header {
    path: PathBuf,
    version: String,
    stamp: FileStamp,
}

#[derive(Serialize, Deserialize)]
struct RawEntry<'a> {
    header: Header,
    content: &'a [u8],
}

/// Summaries of parsed demos, stored on disk with a header that tells whether the demo has
/// changed since
pub struct ParsedDemoCache {
    disk_cache: DiskCache,
}

impl ParsedDemoCache {
    /// How much of an entry is read to decode its header: enough for all but the longest paths,
    /// whose entries are then read in full
    const HEADER_PREFIX_LEN: usize = 8 * 1024;

    /// The age above which a temporary file can't be a write in progress any more
    const MAX_TEMPORARY_AGE: Duration = Duration::from_hours(1);

    pub fn new(path: PathBuf) -> Self {
        Self {
            disk_cache: DiskCache::new(path),
        }
    }

    fn cache_key(demo_path: impl AsRef<Path>) -> Result<PathBuf, Error> {
        let demo_path = demo_path.as_ref();
        let parent_dir = demo_path.parent().unwrap_or(Path::new(""));
        let parent_dir_hash = {
            let mut hasher = WyHash::with_seed(0);
            parent_dir.hash(&mut hasher);
            hasher.finish()
        };

        // Appended rather than set with `set_extension`, which would replace whatever follows
        // the stem's last dot, giving `match v1.2.dem` and `match v1.3.dem` the same key
        let mut name = demo_path
            .file_stem()
            .ok_or_else(|| Error::InvalidFilename(demo_path.to_owned()))?
            .to_owned();
        name.push(".bin");

        let mut key = PathBuf::from(format!("{parent_dir_hash:x}"));
        key.push(name);

        Ok(key)
    }

    /// The version an entry must have to be used. Entries written by another app or analyser
    /// version are discarded.
    fn version() -> String {
        format!(
            "{}+analyser{}",
            env!("CARGO_PKG_VERSION"),
            analyser::ANALYSER_VERSION
        )
    }

    /// The header that an entry for the demo at `demo_path` needs, for the demo as it is now
    fn expected_header(demo_path: &Path) -> io::Result<Header> {
        let metadata = fs::metadata(demo_path)?;

        Ok(Header {
            path: demo_path.to_owned(),
            version: Self::version(),
            stamp: FileStamp::of(&metadata),
        })
    }

    pub fn get(&self, demo_path: &Path) -> Result<Option<GameSummary>, Error> {
        log::trace!(target: "CACHE", "get {}", demo_path.display());

        let key = Self::cache_key(demo_path)?;

        if let Some(raw_entry_bytes) = self.disk_cache.get(&key)? {
            let raw_entry: RawEntry = postcard::from_bytes(&raw_entry_bytes)?;

            let expected_header = Self::expected_header(demo_path)?;

            if raw_entry.header == expected_header {
                let value: GameSummary = postcard::from_bytes(raw_entry.content)?;

                Ok(Some(value))
            } else {
                log::warn!("Header mismatch");
                Ok(None)
            }
        } else {
            Ok(None)
        }
    }

    /// Stores the summary of the demo at `demo_path`, parsed from the file that `stamp` describes
    pub fn insert(
        &self,
        demo_path: &Path,
        stamp: FileStamp,
        game_summary: &GameSummary,
    ) -> Result<(), Error> {
        log::trace!(target: "CACHE", "insert {}", demo_path.display());

        let key = Self::cache_key(demo_path)?;
        let header = Header {
            path: demo_path.to_owned(),
            version: Self::version(),
            stamp,
        };

        let demo_bytes = postcard::to_stdvec(game_summary)?;

        let entry = RawEntry {
            header,
            content: &demo_bytes,
        };
        let entry_bytes = postcard::to_stdvec(&entry)?;

        self.disk_cache.insert(&key, &entry_bytes)
    }

    pub fn remove(&self, demo_path: &Path) -> Result<(), Error> {
        log::trace!(target: "CACHE", "remove {}", demo_path.display());

        let key = Self::cache_key(demo_path)?;

        self.disk_cache.remove(&key)
    }

    /// Whether the cache holds a usable entry for the demo at `demo_path`. Reads only the entry's
    /// header.
    pub fn is_fresh(&self, demo_path: &Path) -> bool {
        let Ok(key) = Self::cache_key(demo_path) else {
            return false;
        };

        let Ok(Some(header)) = self.read_header(&key) else {
            return false;
        };

        Self::expected_header(demo_path).is_ok_and(|expected| header == expected)
    }

    /// Decodes only the header of the entry at `key`. The header is the entry's first field.
    fn read_header(&self, key: &Path) -> Result<Option<Header>, Error> {
        let Some(prefix) = self.disk_cache.get_prefix(key, Self::HEADER_PREFIX_LEN)? else {
            return Ok(None);
        };

        match postcard::take_from_bytes::<Header>(&prefix) {
            Ok((header, _rest)) => Ok(Some(header)),
            // A header longer than the prefix
            Err(postcard::Error::DeserializeUnexpectedEnd)
                if prefix.len() == Self::HEADER_PREFIX_LEN =>
            {
                let Some(bytes) = self.disk_cache.get(key)? else {
                    return Ok(None);
                };

                let (header, _rest) = postcard::take_from_bytes::<Header>(&bytes)?;

                Ok(Some(header))
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Removes the entries that can't be used any more, and temporary files that writes left
    /// behind. Reads only each entry's header.
    ///
    /// Each entry is judged by its own header, not by the folders the user has open, so entries
    /// for demos opened through the file argument stay while they're valid. Everything here can
    /// be rebuilt, so removing too much costs only a parse.
    ///
    /// Another instance of the app may be writing at the same time. If it replaces an entry
    /// between this reading the old header and removing the file, the new entry is removed. That
    /// costs one parse, and no lock in this process could prevent it.
    pub fn clean_up(&self) -> Result<RetainCounts, Error> {
        let version = Self::version();

        self.disk_cache
            .retain("bin", Self::MAX_TEMPORARY_AGE, |key| {
                self.is_stale(key, &version)
            })
    }

    /// Whether the entry at `key` can be removed, because it will never be used
    fn is_stale(&self, key: &Path, version: &str) -> bool {
        let header = match self.read_header(key) {
            Ok(Some(header)) => header,
            // Removed in the meantime, or unreadable for now
            Ok(None) | Err(Error::Io(_) | Error::InvalidFilename(_)) => return false,
            // Written in another format, such as the bincode of releases up to 2.2.0, or damaged
            Err(Error::Serde(_)) => return true,
        };

        if header.version != version {
            return true;
        }

        // Lookups only look under the key of the demo's path, so an entry stored elsewhere is
        // unreachable. That happens when the way keys are computed changes.
        if Self::cache_key(&header.path).ok().as_deref() != Some(key) {
            return true;
        }

        match fs::metadata(&header.path) {
            Ok(metadata) => FileStamp::of(&metadata) != header.stamp,
            // A demo is gone only if its folder is still there, with something in it. A missing
            // folder may be on a drive or share that isn't mounted right now, and so may an empty
            // one, which can be its mount point. Analysing a whole library again would take
            // minutes. Such entries go once a release invalidates them.
            Err(error) if error.kind() == ErrorKind::NotFound => header
                .path
                .parent()
                .and_then(|parent| fs::read_dir(parent).ok())
                .is_some_and(|mut entries| entries.next().is_some()),
            // Unreadable for now
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use std::{
        fs::{self, File, OpenOptions},
        io::Write,
        path::PathBuf,
        time::{Duration, SystemTime},
    };

    use tempfile::TempDir;

    use super::{Header, RawEntry};
    use crate::{
        demo::{FileStamp, analyser::GameSummary, read_demo_details},
        disk_cache::RetainCounts,
        parsed_demo_cache::ParsedDemoCache,
    };

    #[test]
    fn test_cache_roundtrip() {
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = ParsedDemoCache::new(cache_dir.path().to_owned());
        let demo_path = Path::new("src/tests/data/demos/test_demo.dem");

        let (original, stamp) =
            read_demo_details(demo_path, &|| false).expect("failed to parse test demo");

        cache.insert(demo_path, stamp, &original).unwrap();
        let read_back = cache.get(demo_path).expect("get failed");

        assert_eq!(Some(original), read_back);
    }

    /// A cache in a temporary directory, and a folder of demos in another
    struct Fixture {
        cache: ParsedDemoCache,
        cache_dir: TempDir,
        demo_dir: TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let cache_dir = tempfile::tempdir().unwrap();
            let demo_dir = tempfile::tempdir().unwrap();

            Self {
                cache: ParsedDemoCache::new(cache_dir.path().to_owned()),
                cache_dir,
                demo_dir,
            }
        }

        /// Writes a file standing in for a demo, and caches an empty summary for it
        fn cached_demo(&self, name: &str) -> PathBuf {
            let demo_path = self.demo(name);

            self.cache
                .insert(&demo_path, stamp(&demo_path), &GameSummary::default())
                .unwrap();

            demo_path
        }

        fn demo(&self, name: &str) -> PathBuf {
            let demo_path = self.demo_dir.path().join(name);
            fs::write(&demo_path, name).unwrap();
            demo_path
        }

        /// Writes `bytes` as the entry at `key`
        fn write_entry(&self, key: &Path, bytes: &[u8]) {
            let path = self.cache_dir.path().join(key);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }

        fn has_entry(&self, demo_path: &Path) -> bool {
            let key = ParsedDemoCache::cache_key(demo_path).unwrap();
            self.cache_dir.path().join(key).exists()
        }
    }

    fn stamp(path: &Path) -> FileStamp {
        FileStamp::of(&fs::metadata(path).unwrap())
    }

    fn entry_bytes(header: Header) -> Vec<u8> {
        postcard::to_stdvec(&RawEntry {
            header,
            content: &postcard::to_stdvec(&GameSummary::default()).unwrap(),
        })
        .unwrap()
    }

    fn set_modified(path: &Path, time: SystemTime) {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    #[test]
    fn test_is_fresh() {
        let fixture = Fixture::new();
        let cache = &fixture.cache;

        let fresh = fixture.cached_demo("fresh.dem");
        assert!(cache.is_fresh(&fresh));
        assert!(cache.get(&fresh).unwrap().is_some());

        let modified = fixture.cached_demo("modified.dem");
        set_modified(&modified, SystemTime::now() - Duration::from_secs(60));
        assert!(!cache.is_fresh(&modified));

        let grown = fixture.cached_demo("grown.dem");
        let modified_time = fs::metadata(&grown).unwrap().modified().unwrap();
        OpenOptions::new()
            .append(true)
            .open(&grown)
            .unwrap()
            .write_all(b"more")
            .unwrap();
        set_modified(&grown, modified_time);
        assert!(!cache.is_fresh(&grown));

        let missing = fixture.demo("missing.dem");
        assert!(!cache.is_fresh(&missing));

        let other_version = fixture.demo("other_version.dem");
        fixture.write_entry(
            &ParsedDemoCache::cache_key(&other_version).unwrap(),
            &entry_bytes(Header {
                path: other_version.clone(),
                version: "0.0.0+analyser0".into(),
                stamp: stamp(&other_version),
            }),
        );
        assert!(!cache.is_fresh(&other_version));

        let truncated = fixture.cached_demo("truncated.dem");
        let key = ParsedDemoCache::cache_key(&truncated).unwrap();
        let bytes = fs::read(fixture.cache_dir.path().join(&key)).unwrap();
        fixture.write_entry(&key, &bytes[..10]);
        assert!(!cache.is_fresh(&truncated));

        let undecodable = fixture.demo("undecodable.dem");
        fixture.write_entry(
            &ParsedDemoCache::cache_key(&undecodable).unwrap(),
            &[0xff; 16],
        );
        assert!(!cache.is_fresh(&undecodable));
    }

    /// An entry describes the demo as it was read, so a demo that changed during the parse is
    /// parsed again
    #[test]
    fn test_entry_records_the_demo_as_it_was_read() {
        let fixture = Fixture::new();

        let demo_path = fixture.demo("recording.dem");
        let stamp_when_read = stamp(&demo_path);

        OpenOptions::new()
            .append(true)
            .open(&demo_path)
            .unwrap()
            .write_all(b"more ticks")
            .unwrap();

        fixture
            .cache
            .insert(&demo_path, stamp_when_read, &GameSummary::default())
            .unwrap();

        assert!(!fixture.cache.is_fresh(&demo_path));
    }

    #[test]
    fn test_header_longer_than_the_prefix() {
        let fixture = Fixture::new();
        let key = Path::new("long/entry.bin");

        let header = Header {
            path: PathBuf::from("x".repeat(2 * ParsedDemoCache::HEADER_PREFIX_LEN)),
            version: ParsedDemoCache::version(),
            stamp: FileStamp {
                modified_time: SystemTime::UNIX_EPOCH,
                file_size: 0,
            },
        };
        let expected_path = header.path.clone();
        fixture.write_entry(key, &entry_bytes(header));

        let header = fixture.cache.read_header(key).unwrap().unwrap();
        assert_eq!(header.path, expected_path);
    }

    #[test]
    fn test_clean_up() {
        let fixture = Fixture::new();

        let fresh = fixture.cached_demo("fresh.dem");

        let changed = fixture.cached_demo("changed.dem");
        set_modified(&changed, SystemTime::now() - Duration::from_secs(60));

        let deleted = fixture.cached_demo("deleted.dem");
        fs::remove_file(&deleted).unwrap();

        // The only demo of a folder that's empty now, as the mount point of a drive that isn't
        // mounted would be
        fs::create_dir(fixture.demo_dir.path().join("empty")).unwrap();
        let alone = fixture.cached_demo("empty/alone.dem");
        fs::remove_file(&alone).unwrap();

        let other_version = fixture.demo("other_version.dem");
        fixture.write_entry(
            &ParsedDemoCache::cache_key(&other_version).unwrap(),
            &entry_bytes(Header {
                path: other_version.clone(),
                version: "0.0.0+analyser0".into(),
                stamp: stamp(&other_version),
            }),
        );

        // A valid header, under a key other than its demo's
        let misplaced = fixture.demo("misplaced.dem");
        let misplaced_key = Path::new("0/misplaced.bin");
        fixture.write_entry(
            misplaced_key,
            &entry_bytes(Header {
                path: misplaced.clone(),
                version: ParsedDemoCache::version(),
                stamp: stamp(&misplaced),
            }),
        );

        let undecodable_key = Path::new("0/undecodable.bin");
        fixture.write_entry(undecodable_key, &[0xff; 16]);

        // A demo in a folder that isn't there, as on a drive that isn't mounted
        let unmounted = Path::new("/nonexistent drive/demos/unmounted.dem");
        let unmounted_key = ParsedDemoCache::cache_key(unmounted).unwrap();
        fixture.write_entry(
            &unmounted_key,
            &entry_bytes(Header {
                path: unmounted.to_owned(),
                version: ParsedDemoCache::version(),
                stamp: FileStamp {
                    modified_time: SystemTime::UNIX_EPOCH,
                    file_size: 0,
                },
            }),
        );

        let counts = fixture.cache.clean_up().unwrap();

        assert_eq!(
            counts,
            RetainCounts {
                kept: 3,
                removed: 5
            }
        );
        assert!(fixture.has_entry(&fresh));
        assert!(fixture.has_entry(unmounted));
        assert!(fixture.has_entry(&alone));
        assert!(!fixture.has_entry(&changed));
        assert!(!fixture.has_entry(&deleted));
        assert!(!fixture.has_entry(&other_version));
        assert!(!fixture.cache_dir.path().join(misplaced_key).exists());
        assert!(!fixture.cache_dir.path().join(undecodable_key).exists());
    }

    /// Pins the key of an entry, to notice when a dependency or toolchain update changes how keys
    /// are computed: through `wyhash`, or through `std`'s `Hash for Path`, which Rust doesn't
    /// promise to keep stable between releases.
    ///
    /// A failure is harmless. A release invalidates every entry anyway, and the startup cleanup
    /// deletes entries that aren't stored under their current key. Check that the change is
    /// expected, then update the constant.
    ///
    /// The path is relative, with forward slashes and no prefix: Windows hashes separators and
    /// drive prefixes differently, so the constant holds only on Unix.
    #[test]
    #[cfg(unix)]
    fn test_cache_key_is_stable() {
        let key = ParsedDemoCache::cache_key("demos/2024-01-01_20-00-00.dem").unwrap();

        assert_eq!(Path::new("d0f4dd6d9352e6a6/2024-01-01_20-00-00.bin"), key);
    }

    #[test]
    fn test_removing_a_missing_entry_succeeds() {
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = ParsedDemoCache::new(cache_dir.path().to_owned());

        cache.remove(Path::new("demos/never parsed.dem")).unwrap();
    }

    #[test]
    fn test_cache_key_keeps_dots_in_names() {
        let key = |path| ParsedDemoCache::cache_key(path).unwrap();

        assert_ne!(key("demos/match v1.2.dem"), key("demos/match v1.3.dem"));
        assert!(key("demos/match v1.2.dem").ends_with("match v1.2.bin"));
        assert!(key("demos/.dem").ends_with(".dem.bin"));
    }
}
