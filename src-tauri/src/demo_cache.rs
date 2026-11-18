use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    ffi::OsStr,
    fs::{self, remove_file},
    io::ErrorKind,
    path::Path,
    sync::Arc,
};

use crate::demo::{
    Demo, DemoEvent, Error, FileStamp, error::Result, read_demo, read_sidecar,
    write_events_and_tags,
};

/// A demo as it was read, with the stamp its file had before
struct Cached {
    demo: Arc<Demo>,
    stamp: FileStamp,
}

/// The demos read so far, by path
///
/// An entry is used only while its file keeps the stamp it had when the entry was read. A demo
/// that was listed while TF2 was recording it is read again once TF2 has finished, and with it
/// the header, which TF2 writes last.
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
        let cached = match self.cache.entry(path.to_owned()) {
            Entry::Occupied(entry) if entry.get().stamp == stamp => entry.into_mut(),
            entry => {
                let demo = Arc::new(read_demo(path)?);
                entry.insert_entry(Cached { demo, stamp }).into_mut()
            }
        };

        Ok(&mut cached.demo)
    }

    /// The demo at `path`, whose file a directory listing found with `stamp`
    pub fn get_listed_demo(&mut self, path: &str, stamp: FileStamp) -> Result<Arc<Demo>> {
        self.entry(path, stamp).map(|demo| Arc::clone(demo))
    }

    pub fn get_demo(&mut self, path: &str) -> Result<Arc<Demo>> {
        let stamp = FileStamp::of(&fs::metadata(path)?);

        self.get_listed_demo(path, stamp)
    }

    fn get_demo_mut(&mut self, path: &str) -> Result<&mut Demo> {
        let stamp = FileStamp::of(&fs::metadata(path)?);

        self.entry(path, stamp).map(Arc::make_mut)
    }

    pub fn set_events(&mut self, path: &str, events: Vec<DemoEvent>) -> Result<()> {
        self.update_sidecar(path, Some(events), None)
    }

    pub fn set_tags(&mut self, path: &str, tags: Vec<String>) -> Result<()> {
        self.update_sidecar(path, None, Some(tags))
    }

    /// Replaces the events or the tags in the demo's JSON file, keeping the other as the file has
    /// it
    ///
    /// The file is read again rather than taken from the cache, which may predate TF2 writing
    /// bookmarks to it, or another instance of the app changing it. An invalid file fails the
    /// change, rather than being replaced along with whatever it holds.
    fn update_sidecar(
        &mut self,
        path: &str,
        events: Option<Vec<DemoEvent>>,
        tags: Option<Vec<String>>,
    ) -> Result<()> {
        let demo = self.get_demo_mut(path)?;
        let json_path = demo.json_path();

        let (current_events, current_tags) = read_sidecar(&json_path)?;
        let events = events.unwrap_or(current_events);
        let tags = tags.unwrap_or(current_tags);

        write_events_and_tags(&json_path, &events, &tags)?;
        demo.events = events;
        demo.tags = tags;

        Ok(())
    }

    pub fn get_known_events(&self) -> Vec<String> {
        self.collect_demo_properties_multiple(|demo| {
            demo.events.iter().map(|event| event.value.as_str())
        })
    }

    pub fn get_known_demo_names(&self) -> Vec<String> {
        self.collect_demo_properties(|demo| &demo.name)
    }

    pub fn get_known_maps(&self) -> Vec<String> {
        self.collect_demo_properties(|demo| &demo.map_name)
    }

    pub fn get_known_players(&self) -> Vec<String> {
        self.collect_demo_properties(|demo| &demo.client_name)
    }

    pub fn get_known_tags(&self) -> Vec<String> {
        self.collect_demo_properties_multiple(|demo| demo.tags.iter().map(String::as_str))
    }

    pub fn collect_demo_properties(&self, f: impl Fn(&Demo) -> &str) -> Vec<String> {
        self.cache
            .values()
            .map(|cached| f(&cached.demo))
            .collect::<HashSet<&str>>()
            .into_iter()
            .map(String::from)
            .collect()
    }

    pub fn collect_demo_properties_multiple<'a, F, T>(&'a self, f: F) -> Vec<String>
    where
        F: Fn(&'a Demo) -> T,
        T: Iterator<Item = &'a str>,
    {
        self.cache
            .values()
            .flat_map(|cached| f(&cached.demo))
            .collect::<HashSet<&str>>()
            .into_iter()
            .map(String::from)
            .collect()
    }

    pub fn delete(&mut self, path: &str, trash: bool) -> Result<()> {
        self.cache.remove(path);

        let json_path = Path::new(path).with_extension("json");

        if trash {
            trash::delete(path)?;

            if json_path.exists() {
                trash::delete(json_path)?;
            }
        } else {
            remove_file(path)?;

            if json_path.exists() {
                remove_file(json_path)?;
            }
        }

        Ok(())
    }

    /// Renames the demo at `path` to `new_path`, together with its JSON file. Fails without
    /// changing anything if either would replace another file.
    pub async fn rename(&mut self, path: &str, new_path: &str) -> Result<()> {
        let json_path = Path::new(path).with_extension("json");
        let new_json_path = Path::new(new_path).with_extension("json");

        ensure_free(Path::new(path), Path::new(new_path)).await?;
        ensure_free(&json_path, &new_json_path).await?;

        tokio::fs::rename(path, new_path).await?;

        // Only logged: the demo has been renamed, which an error would tell the frontend it hadn't
        match tokio::fs::rename(&json_path, &new_json_path).await {
            Err(error) if error.kind() != ErrorKind::NotFound => log::error!(
                "Could not rename {} to {}: {error}",
                json_path.display(),
                new_json_path.display()
            ),
            _ => {}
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

/// Fails if renaming `from` to `to` would replace another file, as a rename does on Linux and
/// Windows alike
///
/// Both paths can name the same file: when the name stays the same, or only its case changes on a
/// case-insensitive file system. Renaming it replaces nothing. A file that appears at `to` after
/// this check is still replaced, but only another program could create one in that moment.
async fn ensure_free(from: &Path, to: &Path) -> Result<()> {
    let target = match tokio::fs::canonicalize(to).await {
        Ok(target) => target,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };

    if tokio::fs::canonicalize(from)
        .await
        .is_ok_and(|source| source == target)
    {
        return Ok(());
    }

    let name = to.file_name().unwrap_or_default().to_string_lossy();

    Err(Error::AlreadyExists(name.into_owned()))
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, File},
        io::Read,
        path::{Path, PathBuf},
        time::{Duration, SystemTime},
    };

    use tauri::async_runtime::block_on;
    use tempfile::TempDir;

    use super::DemoMetadataCache;
    use crate::{
        demo::{
            DemoEvent, DemoEventType, Error, HEADER_SIZE, read_events_and_tags,
            write_events_and_tags,
        },
        tests::{TEST_DEMO, set_modified},
    };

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
        set_modified(&path, SystemTime::now() - Duration::from_hours(1));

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
        cache.set_tags(&path, vec!["good".into()]).unwrap();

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

        assert!(cache.set_tags(&path, vec!["good".into()]).is_err());
        assert_eq!(fs::read(json_path(&path)).unwrap(), b"{ not json");
    }

    #[test]
    fn test_clearing_a_demo_without_a_json_file_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");

        cache.set_tags(&path, Vec::new()).unwrap();
        assert!(!json_path(&path).exists());
    }

    #[test]
    fn test_rename_moves_the_json_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        cache.set_tags(&path, vec!["good".into()]).unwrap();
        let new_path = dir
            .path()
            .join("b.dem")
            .into_os_string()
            .into_string()
            .unwrap();

        block_on(cache.rename(&path, &new_path)).unwrap();

        assert!(!Path::new(&path).exists());
        assert_eq!(read_events_and_tags(&json_path(&new_path)).1, ["good"]);
        assert_eq!(cache.get_demo(&new_path).unwrap().name, "b");
    }

    #[test]
    fn test_rename_to_the_same_name_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DemoMetadataCache::new();
        let path = demo(&dir, "a.dem");
        cache.set_tags(&path, vec!["good".into()]).unwrap();

        block_on(cache.rename(&path, &path)).unwrap();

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
        let result = block_on(cache.rename(&path, &other_demo));
        assert!(matches!(result, Err(Error::AlreadyExists(name)) if name == "other.dem"));

        let leftover_demo = dir.path().join("leftover.dem");
        fs::write(leftover_demo.with_extension("json"), "{}").unwrap();
        let result = block_on(cache.rename(&path, &leftover_demo.to_string_lossy()));
        assert!(matches!(result, Err(Error::AlreadyExists(name)) if name == "leftover.json"));

        // Nothing moved
        assert!(Path::new(&path).exists());
        assert!(Path::new(&other_demo).exists());
        assert!(!leftover_demo.exists());
    }
}
