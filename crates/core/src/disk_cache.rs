use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};

/// The extension of files being written by [`write_atomically`]
const TEMPORARY_EXTENSION: &str = "tmp";

/// Writes `bytes` to the file at `path`, replacing it atomically
///
/// The bytes go to a temporary file next to it first, of a name no other write uses in this
/// process or another, which is synced to disk and then renamed over it. A reader never sees a
/// partial file, a write that fails or is interrupted leaves the old file as it was, and
/// concurrent writers to one path don't corrupt it. Without the sync, a power cut could leave the
/// renamed file empty on file systems that don't flush a file that replaces another before the
/// rename itself.
///
/// # Errors
/// If the temporary file can't be written, or renamed over the file at `path`
pub fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomically_with(path, bytes, &OpenOptions::new())
}

/// [`write_atomically`], for a file only its owner may read, as one holding a password. On Unix
/// the file is created with mode `0600` before anything is written to it, and replacing a file
/// makes it so. Elsewhere, as on Windows, whose user profile is private already, it's a plain
/// [`write_atomically`].
///
/// # Errors
/// If the temporary file can't be written, or renamed over the file at `path`
pub fn write_private_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomically_with(path, bytes, &private_options())
}

/// Options that create a file only its owner may read and write, on Unix (mode `0600`).
/// Elsewhere, as on Windows, whose user profile is private already, they're the defaults.
#[cfg(unix)]
#[must_use]
pub fn private_options() -> OpenOptions {
    use std::os::unix::fs::OpenOptionsExt;

    let mut options = OpenOptions::new();
    options.mode(0o600);
    options
}

/// Options that create a file only its owner may read and write, on Unix (mode `0600`).
/// Elsewhere, as on Windows, whose user profile is private already, they're the defaults.
#[cfg(not(unix))]
#[must_use]
pub fn private_options() -> OpenOptions {
    OpenOptions::new()
}

/// [`write_atomically`], creating the temporary file with `options`
///
/// The temporary file is always a new one, so that it has the permissions `options` give it. A
/// name taken already, as by a file left by a process that crashed and whose ID is used again, is
/// skipped for the next.
fn write_atomically_with(path: &Path, bytes: &[u8], options: &OpenOptions) -> io::Result<()> {
    let (temporary_path, file) = loop {
        let temporary_path = temporary_path(path);
        match options
            .clone()
            .write(true)
            .create_new(true)
            .open(&temporary_path)
        {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            file => break (temporary_path, file),
        }
    };
    let result = file
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary_path, path));

    if result.is_err()
        && let Err(error) = fs::remove_file(&temporary_path)
        && error.kind() != ErrorKind::NotFound
    {
        log::warn!(
            "Could not remove the temporary file {}: {error}",
            temporary_path.display()
        );
    }

    result
}

/// The longest file name most file systems allow, in bytes (ext4, Btrfs, APFS) or UTF-16 units
/// (NTFS), which are never more than the name's bytes in UTF-8
pub(crate) const MAX_FILE_NAME: usize = 255;

/// A path next to `path` that no other write or rename uses, in this process or another
///
/// Its name is `path`'s, then the process ID, a counter and `.tmp`. A name too long for that to
/// fit in [`MAX_FILE_NAME`] is cut short, so that a demo with a long name can still be written.
pub fn temporary_path(path: &Path) -> PathBuf {
    static WRITES: AtomicU64 = AtomicU64::new(0);

    let write = WRITES.fetch_add(1, Ordering::Relaxed);
    let suffix = format!(".{}-{write}.{TEMPORARY_EXTENSION}", process::id());

    let name = path.file_name().unwrap_or_default();
    let mut file_name = if name.len() + suffix.len() <= MAX_FILE_NAME {
        name.to_owned()
    } else {
        cut_to_fit(&name.to_string_lossy(), &suffix).into()
    };
    file_name.push(suffix);

    path.with_file_name(file_name)
}

/// The start of `name` that `suffix` fits after in [`MAX_FILE_NAME`], cut at a character's
/// boundary
pub(crate) fn cut_to_fit<'a>(name: &'a str, suffix: &str) -> &'a str {
    let end = name.floor_char_boundary(MAX_FILE_NAME.saturating_sub(suffix.len()));
    name.get(..end).unwrap_or_default()
}

/// Whether `file_name` is that of a temporary file [`temporary_path`] makes for a file named
/// `name`, one short enough not to be cut
#[must_use]
pub fn is_temporary_of(file_name: &str, name: &str) -> bool {
    file_name
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|rest| rest.strip_suffix(TEMPORARY_EXTENSION))
        .is_some_and(|rest| rest.ends_with('.'))
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("(de-)serialization error: {0}")]
    Serde(#[from] postcard::Error),

    #[error("invalid filename: {0}")]
    InvalidFilename(PathBuf),
}

/// Files under a directory, each holding the bytes stored under a relative path
///
/// Several processes can use the same directory: double-clicking a demo while the app is running
/// starts a second instance. Writes go through [`write_atomically`], so a reader never sees a
/// partial entry, and concurrent writers to one key don't corrupt it.
pub struct DiskCache {
    path: PathBuf,
}

/// What [`DiskCache::retain`] did
#[derive(Debug, Default, PartialEq)]
pub struct RetainCounts {
    pub kept: usize,
    pub removed: usize,
}

impl DiskCache {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path_of_key(&self, key: &Path) -> PathBuf {
        self.path.join(key)
    }

    pub fn get(&self, key: &Path) -> Result<Option<Vec<u8>>, Error> {
        match fs::read(self.path_of_key(key)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Reads at most the first `len` bytes of the entry at `key`
    pub fn get_prefix(&self, key: &Path, len: usize) -> Result<Option<Vec<u8>>, Error> {
        let file = match File::open(self.path_of_key(key)) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };

        let mut bytes = Vec::with_capacity(len);
        file.take(u64::try_from(len).unwrap_or(u64::MAX))
            .read_to_end(&mut bytes)?;

        Ok(Some(bytes))
    }

    /// Stores `bytes` at `key`, replacing the entry there atomically
    pub fn insert(&self, key: &Path, bytes: &[u8]) -> Result<(), Error> {
        let path = self.path_of_key(key);

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        Ok(write_atomically(&path, bytes)?)
    }

    /// Removes the entry at `key`. An entry that doesn't exist counts as removed.
    pub fn remove(&self, key: &Path) -> Result<(), Error> {
        match fs::remove_file(self.path_of_key(key)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Removes the entries with the extension `extension` for which `is_stale` returns true, and
    /// the temporary files older than `max_temporary_age`
    ///
    /// Only files one directory down are looked at, since that's where keys of the form
    /// `<directory>/<file>` are stored. A younger temporary file may be a write in progress, in
    /// this process or another. Empty directories are left alone: removing one could race a writer
    /// that has just created it.
    pub fn retain(
        &self,
        extension: &str,
        max_temporary_age: Duration,
        mut is_stale: impl FnMut(&Path) -> bool,
    ) -> Result<RetainCounts, Error> {
        let mut counts = RetainCounts::default();

        let directories = match fs::read_dir(&self.path) {
            Ok(directories) => directories,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(counts),
            Err(error) => return Err(error.into()),
        };

        for directory in directories.flatten() {
            if !directory
                .file_type()
                .is_ok_and(|file_type| file_type.is_dir())
            {
                continue;
            }

            let Ok(files) = fs::read_dir(directory.path()) else {
                continue;
            };

            for file in files.flatten() {
                if !file.file_type().is_ok_and(|file_type| file_type.is_file()) {
                    continue;
                }

                let path = file.path();
                let file_extension = path.extension();

                let stale = if file_extension == Some(OsStr::new(TEMPORARY_EXTENSION)) {
                    file.metadata()
                        .and_then(|metadata| metadata.modified())
                        .ok()
                        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                        .is_some_and(|age| age > max_temporary_age)
                } else if file_extension == Some(OsStr::new(extension)) {
                    let key = Path::new(&directory.file_name()).join(file.file_name());

                    is_stale(&key)
                } else {
                    continue;
                };

                if !stale {
                    counts.kept += 1;
                    continue;
                }

                match fs::remove_file(&path) {
                    Ok(()) => counts.removed += 1,
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => {
                        log::warn!("Could not remove {}: {error}", path.display());
                        counts.kept += 1;
                    }
                }
            }
        }

        Ok(counts)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::Path,
        time::{Duration, SystemTime},
    };

    use super::{DiskCache, RetainCounts, is_temporary_of, temporary_path};

    #[test]
    fn test_insert_replaces_the_entry_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path().to_owned());
        let key = Path::new("a/b.bin");

        cache.insert(key, b"first").unwrap();
        cache.insert(key, b"second").unwrap();

        assert_eq!(cache.get(key).unwrap().as_deref(), Some(&b"second"[..]));
        assert_eq!(
            cache.get_prefix(key, 3).unwrap().as_deref(),
            Some(&b"sec"[..])
        );

        let files: Vec<_> = fs::read_dir(dir.path().join("a")).unwrap().collect();
        assert_eq!(files.len(), 1);
    }

    #[test]
    fn test_temporary_files_are_told_apart() {
        let temporary = temporary_path(Path::new("/config/settings.json"));
        let file_name = temporary.file_name().unwrap().to_str().unwrap();

        assert!(is_temporary_of(file_name, "settings.json"));
        assert!(!is_temporary_of("settings.json", "settings.json"));
        assert!(!is_temporary_of("settings.json.lock", "settings.json"));
    }

    #[test]
    fn test_temporary_paths_are_unique() {
        let path = Path::new("/cache/a/b.bin");

        let first = temporary_path(path);
        let second = temporary_path(path);

        assert_ne!(first, second);
        assert_eq!(first.parent(), path.parent());
        assert_eq!(first.extension().unwrap(), "tmp");
    }

    /// A name as long as a file system allows still gets a temporary name it allows, cut short
    /// between characters, which a write can use
    #[test]
    fn test_a_long_name_is_cut_short() {
        let dir = tempfile::tempdir().unwrap();
        // 83 characters of 3 bytes, then `.json`: 254 bytes, which the process ID, counter and
        // `.tmp` take past 255, and which a cut by bytes alone would cut inside a character
        let name = format!("{}.json", "語".repeat(83));
        assert_eq!(name.len(), 254);
        let path = dir.path().join(&name);

        let temporary = temporary_path(&path);

        let file_name = temporary.file_name().unwrap().to_str().unwrap();
        assert!(file_name.len() <= 255, "{} bytes", file_name.len());
        assert!(file_name.starts_with("語語"));
        assert_eq!(temporary.extension().unwrap(), "tmp");
        // Short names aren't cut
        let short = temporary_path(&dir.path().join("a.json"));
        assert!(is_temporary_of(
            short.file_name().unwrap().to_str().unwrap(),
            "a.json"
        ));

        if cfg!(unix) {
            super::write_atomically(&path, b"{}").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"{}");
        }
    }

    #[test]
    fn test_retain_removes_stale_entries_and_old_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(dir.path().to_owned());

        let hour = Duration::from_hours(1);

        cache.insert(Path::new("a/keep.bin"), b"").unwrap();
        cache.insert(Path::new("a/stale.bin"), b"").unwrap();
        fs::write(dir.path().join("a/young.bin.1-1.tmp"), b"").unwrap();
        let old_temporary_file = fs::File::create(dir.path().join("a/old.bin.1-2.tmp")).unwrap();
        old_temporary_file
            .set_modified(SystemTime::now() - 2 * hour)
            .unwrap();
        fs::write(dir.path().join("a/other.txt"), b"").unwrap();
        fs::write(dir.path().join("top-level.bin"), b"").unwrap();

        let counts = cache
            .retain("bin", hour, |key| key == Path::new("a/stale.bin"))
            .unwrap();

        assert_eq!(
            counts,
            RetainCounts {
                kept: 2,
                removed: 2
            }
        );
        assert!(dir.path().join("a/keep.bin").exists());
        assert!(!dir.path().join("a/stale.bin").exists());
        assert!(dir.path().join("a/young.bin.1-1.tmp").exists());
        assert!(!dir.path().join("a/old.bin.1-2.tmp").exists());
        assert!(dir.path().join("a/other.txt").exists());
        assert!(dir.path().join("top-level.bin").exists());
    }
}
