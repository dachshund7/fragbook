use std::{
    fs,
    hash::{Hash, Hasher},
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::{Deserialize, Serialize};
use wyhash::WyHash;

use crate::{
    demo::analyser::{self, GameSummary},
    disk_cache::{DiskCache, Error},
};

#[derive(PartialEq, Serialize, Deserialize)]
struct Header {
    path: PathBuf,
    version: String,
    modified_time: SystemTime,
    file_size: u64,
}

#[derive(Serialize, Deserialize)]
struct RawEntry<'a> {
    header: Header,
    content: &'a [u8],
}

pub struct ParsedDemoCache {
    disk_cache: DiskCache,
}

impl ParsedDemoCache {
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

    fn header(demo_path: &Path) -> io::Result<Header> {
        let metadata = fs::metadata(demo_path)?;

        let header = Header {
            path: demo_path.to_owned(),
            // Entries written by another app or analyser version are discarded
            version: format!(
                "{}+analyser{}",
                env!("CARGO_PKG_VERSION"),
                analyser::ANALYSER_VERSION
            ),
            modified_time: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            file_size: metadata.len(),
        };

        Ok(header)
    }

    pub fn get(&self, demo_path: &Path) -> Result<Option<GameSummary>, Error> {
        log::trace!(target: "CACHE", "get {}", demo_path.display());

        let key = Self::cache_key(demo_path)?;

        if let Some(raw_entry_bytes) = self.disk_cache.get(&key)? {
            let raw_entry: RawEntry = postcard::from_bytes(&raw_entry_bytes)?;

            let expected_header = Self::header(demo_path)?;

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

    pub fn insert(&self, demo_path: &Path, game_summary: &GameSummary) -> Result<(), Error> {
        log::trace!(target: "CACHE", "insert {}", demo_path.display());

        let key = Self::cache_key(demo_path)?;
        let header = Self::header(demo_path)?;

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
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::{demo::read_demo_details, parsed_demo_cache::ParsedDemoCache};

    #[test]
    fn test_cache_roundtrip() {
        let cache_dir = tempfile::tempdir().unwrap();
        let cache = ParsedDemoCache::new(cache_dir.path().to_owned());
        let demo_path = Path::new("src/tests/data/demos/test_demo.dem");

        let original = read_demo_details(demo_path).expect("failed to parse test demo");

        cache.insert(demo_path, &original).unwrap();
        let read_back = cache.get(demo_path).expect("get failed");

        assert_eq!(Some(original), read_back);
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
