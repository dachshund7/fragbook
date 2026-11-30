use std::{
    collections::{HashMap, hash_map::Entry},
    ffi::OsStr,
    fs::{self, remove_file},
    io::{self, ErrorKind},
    path::Path,
    sync::Arc,
};

use crate::{
    demo::{
        Demo, DemoEvent, Error, FileStamp, error::Result, read_demo, read_sidecar,
        write_events_and_tags,
    },
    disk_cache::temporary_path,
};

/// A demo as it was read, with the stamps its file and its sidecar had before
struct Cached {
    demo: Arc<Demo>,
    stamp: FileStamp,
    sidecar: Option<FileStamp>,
}

/// The stamp of the sidecar of the demo at `path`, if it has one
fn sidecar_stamp(path: &str) -> Option<FileStamp> {
    fs::metadata(Path::new(path).with_extension("json"))
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|metadata| FileStamp::of(&metadata))
}

/// The demos read so far, by path
///
/// An entry is used only while its file and its sidecar keep the stamps they had when the entry
/// was read. A demo read while TF2 was recording it is read again once TF2 has finished, and with
/// it the header, which TF2 writes last; a sidecar changed outside this app, by TF2 or another
/// instance, is read again too.
pub struct DemoMetadataCache {
    cache: HashMap<String, Cached>,
}

impl DemoMetadataCache {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
        }
    }

    /// The demo at `path`: from the cache if its file still has `stamp`, read again otherwise
    ///
    /// `stamp` must be taken before the demo is read, so that a demo that changes while it's read
    /// gets an entry that is already stale.
    fn entry(&mut self, path: &str, stamp: FileStamp) -> Result<&mut Arc<Demo>> {
        let sidecar = sidecar_stamp(path);
        let cached = match self.cache.entry(path.to_owned()) {
            Entry::Occupied(entry)
                if entry.get().stamp == stamp && entry.get().sidecar == sidecar =>
            {
                entry.into_mut()
            }
            entry => {
                let demo = Arc::new(read_demo(path)?);
                entry
                    .insert_entry(Cached {
                        demo,
                        stamp,
                        sidecar,
                    })
                    .into_mut()
            }
        };

        Ok(&mut cached.demo)
    }

    /// The demo at `path`, with the stamp its file has now
    fn current_entry(&mut self, path: &str) -> Result<&mut Arc<Demo>> {
        let stamp = FileStamp::of(&fs::metadata(path)?);

        self.entry(path, stamp)
    }

    pub fn get_demo(&mut self, path: &str) -> Result<Arc<Demo>> {
        self.current_entry(path).map(|demo| Arc::clone(demo))
    }

    fn get_demo_mut(&mut self, path: &str) -> Result<&mut Demo> {
        self.current_entry(path).map(Arc::make_mut)
    }

    /// Changes the events and tags in the demo's JSON file with `edit`, which gets them as the
    /// file has them now, and returns whether it wrote them. An edit that leaves both as they
    /// were writes nothing, and one that fails fails the change.
    ///
    /// The file is read again rather than taken from the cache, which may predate TF2 writing
    /// bookmarks to it, or another instance of the app changing it. An invalid file fails the
    /// change, rather than being replaced along with whatever it holds. The cache keeps what was
    /// read even if the edit fails, so that reading the demo again shows what the edit was
    /// refused against, even where the file's stamp didn't change (as with the coarse times of
    /// FAT drives).
    pub fn edit_sidecar(
        &mut self,
        path: &str,
        edit: impl FnOnce(&mut Vec<DemoEvent>, &mut Vec<String>) -> Result<()>,
    ) -> Result<bool> {
        let demo = self.get_demo_mut(path)?;
        let json_path = demo.json_path();

        let (old_events, old_tags) = read_sidecar(&json_path)?;
        demo.events.clone_from(&old_events);
        demo.tags.clone_from(&old_tags);
        let (mut events, mut tags) = (old_events, old_tags);
        edit(&mut events, &mut tags)?;

        let changed = events != demo.events || tags != demo.tags;
        if changed {
            write_events_and_tags(&json_path, &events, &tags)?;
            demo.events = events;
            demo.tags = tags;
        }

        Ok(changed)
    }

    /// Deletes the demo at `path`, then its JSON file, or moves them to the trash if `trash`. Fails
    /// without changing anything if the demo can't be, and with [`Error::JsonNotDeleted`] if it
    /// was but its JSON file couldn't be.
    pub fn delete(&mut self, path: &str, trash: bool) -> Result<()> {
        self.cache.remove(path);

        delete_file(Path::new(path), trash)?;

        let json_path = Path::new(path).with_extension("json");
        delete_sidecar(&json_path, trash).map_err(|error| {
            let name = json_path.file_name().unwrap_or_default().to_string_lossy();
            Error::JsonNotDeleted(name.into_owned(), Box::new(error))
        })
    }

    /// Renames the demo at `path` to `new_path`, together with its JSON file. Fails without
    /// changing anything if either would replace another file, or if either can't be renamed.
    pub fn rename(&mut self, path: &str, new_path: &str) -> Result<()> {
        let json_path = Path::new(path).with_extension("json");
        let new_json_path = Path::new(new_path).with_extension("json");

        ensure_free(Path::new(path), Path::new(new_path))?;
        ensure_free(&json_path, &new_json_path)?;

        // The demo first: it's the one more likely to fail, such as while TF2 still records it,
        // and then nothing has changed yet
        rename_file(Path::new(path), Path::new(new_path))?;

        if let Err(error) = rename_file(&json_path, &new_json_path)
            && error.kind() != ErrorKind::NotFound
        {
            // Put the demo back, so that it keeps its events and tags
            let Err(undo_error) = rename_file(Path::new(new_path), Path::new(path)) else {
                let name = json_path.file_name().unwrap_or_default().to_string_lossy();
                return Err(Error::JsonNotRenamed(name.into_owned(), error));
            };

            // Only logged: the demo has been renamed, which an error would tell the app it
            // hadn't. Its entry is dropped rather than moved, since the events and tags it holds
            // are in the JSON file left behind.
            log::error!(
                "Could not rename {} to {}: {error}, nor {new_path} back to {path}: {undo_error}",
                json_path.display(),
                new_json_path.display()
            );
            self.cache.remove(path);

            return Ok(());
        }

        // The entry stays fresh, since a rename keeps the file's mtime and size
        if let Some(mut cached) = self.cache.remove(path) {
            let demo = Arc::make_mut(&mut cached.demo);

            demo.name = Path::new(new_path)
                .file_stem()
                .and_then(OsStr::to_str)
                .map(String::from)
                .ok_or(Error::BadFilename)?;

            demo.path = new_path.into();

            self.cache.insert(new_path.into(), cached);
        }

        Ok(())
    }
}

/// Deletes the sidecar at `json_path`, or moves it to the trash, if there is one: a link too, even
/// one that leads nowhere, which goes itself, not what it leads to (the trash takes the link too),
/// but not a folder by that name, which is no sidecar. One that's gone meanwhile, as another
/// instance deleted it, is no error.
fn delete_sidecar(json_path: &Path, trash: bool) -> Result<()> {
    match fs::symlink_metadata(json_path) {
        Ok(metadata) if metadata.is_dir() => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }

    match delete_file(json_path, trash) {
        Err(_) if is_gone(json_path) => Ok(()),
        result => result,
    }
}

/// Deletes the file at `path`, or moves it to the trash if `trash`
fn delete_file(path: &Path, trash: bool) -> Result<()> {
    if trash {
        trash::delete(path)?;
    } else {
        remove_file(path)?;
    }
    Ok(())
}

/// Whether nothing is at `path`, not even a link that leads nowhere
fn is_gone(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(error) if error.kind() == ErrorKind::NotFound)
}

/// Fails if renaming `from` to `to` would replace another file, as a rename does on Linux and
/// Windows alike
///
/// Both paths can name the same file: when the name stays the same, or only its case changes on a
/// case-insensitive file system. Renaming it replaces nothing. They're compared by file identity
/// (device and inode, or volume and file index on Windows), not by canonical path: on Linux,
/// canonicalizing keeps the case it's given, even on a case-insensitive file system.
///
/// A symbolic link at `to` counts as a file, even a dangling one or one to `from`, since the
/// rename would replace it. A file that appears at `to` after this check is still replaced, but
/// only another program could create one in that moment.
fn ensure_free(from: &Path, to: &Path) -> Result<()> {
    if from == to {
        return Ok(());
    }

    let metadata = match fs::symlink_metadata(to) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };

    // `is_same_file` follows symbolic links
    let same_file = !metadata.is_symlink()
        && match same_file::is_same_file(from, to) {
            Ok(same_file) => same_file,
            // Such as a JSON file that exists only at `to`
            Err(error) if error.kind() == ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };

    if same_file {
        return Ok(());
    }

    let name = to.file_name().unwrap_or_default().to_string_lossy();

    Err(Error::AlreadyExists(name.into_owned()))
}

/// Renames `from` to `to`, which may be another name of the same file, such as one that differs
/// only in case on a case-insensitive file system
///
/// A plain rename between two names of one file succeeds without doing anything, as POSIX
/// `rename` specifies, so that one goes through a temporary name. On a case-insensitive file
/// system, both names are the one entry that this moves away. A hard link at `to` is another
/// entry, and stays the file's only name.
fn rename_file(from: &Path, to: &Path) -> io::Result<()> {
    if from == to || !same_file::is_same_file(from, to).unwrap_or(false) {
        return fs::rename(from, to);
    }

    let temporary_path = temporary_path(from);
    fs::rename(from, &temporary_path)?;

    let result = if fs::symlink_metadata(to).is_ok() {
        fs::remove_file(&temporary_path)
    } else {
        fs::rename(&temporary_path, to)
    };

    result.inspect_err(|_| {
        if let Err(error) = fs::rename(&temporary_path, from) {
            log::error!(
                "Could not rename {} back to {}: {error}",
                temporary_path.display(),
                from.display()
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, File},
        io::Read,
        path::{Path, PathBuf},
        time::SystemTime,
    };

    use tempfile::TempDir;

    use super::DemoMetadataCache;
    use crate::{
        demo::{
            DemoEvent, DemoEventType, Error, HEADER_SIZE, read_events_and_tags,
            write_events_and_tags,
        },
        tests::{TEST_DEMO, make_old, set_modified},
    };

    /// Replaces the demo's tags
    fn set_tags(
        cache: &mut DemoMetadataCache,
        path: &str,
        tags: Vec<String>,
    ) -> crate::demo::error::Result<bool> {
        cache.edit_sidecar(path, |_events, current| {
            *current = tags;
            Ok(())
        })
    }

    /// A demo of only the test demo's header, which is all the cache reads
    fn demo(dir: &TempDir, name: &str) -> String {
        let mut header = Vec::new();
        File::open(TEST_DEMO)
            .unwrap()
            .take(u64::try_from(HEADER_SIZE).unwrap())
            .read_to_end(&mut header)
            .unwrap();

        let path = dir.path().join(name);
        fs::write(&path, header).unwrap();
        make_old(&path);

        path.into_os_string().into_string().unwrap()
    }

    fn json_path(demo_path: &str) -> PathBuf {
        Path::new(demo_path).with_extension("json")
    }

    /// What TF2 writes for a bookmark
    fn bookmark() -> DemoEvent {
        DemoEvent {
            name: DemoEventType::Bookmark,
            value: "General".into(),
            tick: 1000,
        }
    }

    #[test]
    fn test_a_demo_that_changed_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");

        assert_eq!(
            cache.get_demo(&path).unwrap().events,
            Vec::<DemoEvent>::new()
        );

        // TF2 finishes recording: the demo changes, and its bookmarks appear
        write_events_and_tags(&json_path(&path), &vec![bookmark()], &Vec::new()).unwrap();
        set_modified(Path::new(&path), SystemTime::now());

        assert_eq!(cache.get_demo(&path).unwrap().events, [bookmark()]);
    }

    /// Tagging a demo keeps the bookmarks in its JSON file, even those the cache hasn't seen
    #[test]
    fn test_setting_tags_keeps_events_written_since() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        cache.get_demo(&path).unwrap();

        write_events_and_tags(&json_path(&path), &vec![bookmark()], &Vec::new()).unwrap();
        set_tags(&mut cache, &path, vec!["good".into()]).unwrap();

        let (events, tags) = read_events_and_tags(&json_path(&path));
        assert_eq!(events, [bookmark()]);
        assert_eq!(tags, ["good"]);
        assert_eq!(cache.get_demo(&path).unwrap().events, [bookmark()]);
    }

    #[test]
    fn test_an_invalid_json_file_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        fs::write(json_path(&path), "{ not json").unwrap();

        assert!(set_tags(&mut cache, &path, vec!["good".into()]).is_err());
        assert_eq!(fs::read(json_path(&path)).unwrap(), b"{ not json");
    }

    /// An edit that fails, or changes nothing, leaves the file as it is
    #[test]
    fn test_an_edit_writes_only_what_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        // Not as `write_events_and_tags` would format it
        let by_hand = br#"{"tags": ["good"]}"#;
        fs::write(json_path(&path), by_hand).unwrap();

        let failed = cache.edit_sidecar(&path, |events, _tags| {
            events.clear();
            Err(Error::Changed("gone".into()))
        });
        assert!(matches!(failed, Err(Error::Changed(_))));
        assert!(!cache.edit_sidecar(&path, |_events, _tags| Ok(())).unwrap());
        assert_eq!(fs::read(json_path(&path)).unwrap(), by_hand);

        let written = cache
            .edit_sidecar(&path, |_events, tags| {
                tags.push("fun".into());
                Ok(())
            })
            .unwrap();
        assert!(written);
        assert_eq!(read_events_and_tags(&json_path(&path)).1, ["good", "fun"]);
        assert_eq!(cache.get_demo(&path).unwrap().tags, ["good", "fun"]);
    }

    /// A failed edit leaves the cache with what the file holds, even if its stamp is the same as
    /// when the cache read it
    #[test]
    fn test_a_failed_edit_keeps_what_it_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        let json = json_path(&path);
        fs::write(&json, r#"{"tags": ["aa"]}"#).unwrap();
        let modified = fs::metadata(&json).unwrap().modified().unwrap();
        assert_eq!(cache.get_demo(&path).unwrap().tags, ["aa"]);

        // Changed by another window, with the same size and time
        fs::write(&json, r#"{"tags": ["bb"]}"#).unwrap();
        set_modified(&json, modified);
        let failed = cache.edit_sidecar(&path, |_events, _tags| Err(Error::Changed("no".into())));

        assert!(failed.is_err());
        assert_eq!(cache.get_demo(&path).unwrap().tags, ["bb"]);
    }

    #[test]
    fn test_clearing_a_demo_without_a_json_file_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");

        set_tags(&mut cache, &path, Vec::new()).unwrap();
        assert!(!json_path(&path).exists());
    }

    #[test]
    fn test_delete_takes_the_json_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        set_tags(&mut cache, &path, vec!["x".into()]).unwrap();

        cache.delete(&path, false).unwrap();
        assert!(!Path::new(&path).exists());
        assert!(!json_path(&path).exists());
    }

    /// A linked JSON file goes as a link, even one that leads nowhere
    #[cfg(unix)]
    #[test]
    fn test_delete_takes_links() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let target = dir.path().join("target.json");
        fs::write(&target, "{}").unwrap();

        let linked = demo(&dir, "linked.dem");
        std::os::unix::fs::symlink(&target, json_path(&linked)).unwrap();
        cache.delete(&linked, false).unwrap();
        assert!(fs::symlink_metadata(json_path(&linked)).is_err());
        assert!(target.exists());

        let dangling = demo(&dir, "dangling.dem");
        std::os::unix::fs::symlink(dir.path().join("nowhere.json"), json_path(&dangling)).unwrap();
        cache.delete(&dangling, false).unwrap();
        assert!(fs::symlink_metadata(json_path(&dangling)).is_err());
    }

    /// A folder named as a demo's JSON file is no JSON file
    #[test]
    fn test_delete_leaves_folders() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let folder = demo(&dir, "folder.dem");
        fs::create_dir(json_path(&folder)).unwrap();
        cache.delete(&folder, false).unwrap();
        assert!(!Path::new(&folder).exists());
        assert!(json_path(&folder).is_dir());
    }

    #[test]
    fn test_rename_moves_the_json_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        set_tags(&mut cache, &path, vec!["good".into()]).unwrap();
        let new_path = dir
            .path()
            .join("b.dem")
            .into_os_string()
            .into_string()
            .unwrap();

        cache.rename(&path, &new_path).unwrap();

        assert!(!Path::new(&path).exists());
        assert_eq!(read_events_and_tags(&json_path(&new_path)).1, ["good"]);
        assert_eq!(cache.get_demo(&new_path).unwrap().name, "b");
    }

    #[test]
    fn test_rename_to_the_same_name_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        set_tags(&mut cache, &path, vec!["good".into()]).unwrap();

        cache.rename(&path, &path).unwrap();

        assert!(Path::new(&path).exists());
        assert_eq!(read_events_and_tags(&json_path(&path)).1, ["good"]);
    }

    /// A rename would replace the other demo, or attach its JSON file to the renamed one
    #[test]
    fn test_rename_never_replaces_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");

        let other_demo = demo(&dir, "other.dem");
        let result = cache.rename(&path, &other_demo);
        assert!(matches!(result, Err(Error::AlreadyExists(name)) if name == "other.dem"));

        let leftover_demo = dir.path().join("leftover.dem");
        fs::write(leftover_demo.with_extension("json"), "{}").unwrap();
        let result = cache.rename(&path, &leftover_demo.to_string_lossy());
        assert!(matches!(result, Err(Error::AlreadyExists(name)) if name == "leftover.json"));

        // Nothing moved
        assert!(Path::new(&path).exists());
        assert!(Path::new(&other_demo).exists());
        assert!(!leftover_demo.exists());
    }

    /// Another name of the same file, as a case-insensitive file system has one in each case,
    /// isn't another file. The rename takes it, although a plain rename between two names of one
    /// file does nothing.
    #[test]
    fn test_rename_to_another_name_of_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        let other_name = dir.path().join("A.dem");
        // On a case-insensitive file system, such as Windows', `A.dem` names the demo already.
        // Elsewhere a hard link stands in for it.
        if !other_name.exists() {
            fs::hard_link(&path, &other_name).unwrap();
        }
        let other_name = other_name.into_os_string().into_string().unwrap();

        cache.rename(&path, &other_name).unwrap();

        // Only the new name is left. `Path::exists` would find the old one on a case-insensitive
        // file system, so the directory's entries tell.
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["A.dem"]);
        assert_eq!(cache.get_demo(&other_name).unwrap().name, "A");
    }

    /// The rename would replace the link, not the file it points to
    #[cfg(unix)]
    #[test]
    fn test_rename_never_replaces_a_link_to_the_demo() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        let link = dir.path().join("b.dem");
        std::os::unix::fs::symlink(&path, &link).unwrap();

        let result = cache.rename(&path, &link.to_string_lossy());
        assert!(matches!(result, Err(Error::AlreadyExists(name)) if name == "b.dem"));
        assert!(Path::new(&path).exists());
    }
}
