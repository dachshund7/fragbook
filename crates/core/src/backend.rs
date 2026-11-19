//! The operations the apps offer on demos, with the state they share
//!
//! Each method is one of the Tauri app's commands, so the native apps and the Tauri app go through
//! the same code. The async methods need a tokio runtime with timers: they run file I/O and parses
//! on its blocking pool.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use tokio::sync::Mutex;

use crate::{
    background_analysis::{BackgroundAnalysis, Progress},
    demo::{
        Demo, DemoEvent, Filter, SortKey, analyser::GameSummary, error::Result, filter_demos,
        read_demos_in_directory, sort_demos,
    },
    demo_cache::DemoMetadataCache,
    game_summaries::GameSummaries,
    parsed_demo_cache::ParsedDemoCache,
    thread_priority,
};

/// The demo list's cache. Its lock is a tokio one, so that tasks waiting for it don't hold
/// threads.
type DemoCache = Arc<Mutex<DemoMetadataCache>>;

/// The demo list's cache, the parsed demos and background analysis, for the life of the app
pub struct Backend {
    demo_cache: DemoCache,
    game_summaries: Arc<GameSummaries>,
    background_analysis: BackgroundAnalysis,
}

impl Backend {
    /// Creates the backend, keeping parsed demos under `cache_dir`, and starts its threads:
    /// background analysis (disabled until [`Self::set_background_analysis_enabled`]), and the
    /// parsed-demo cache's clean-up
    ///
    /// `on_progress` gets background analysis progress, on a thread of its own, at most every
    /// 500 ms.
    ///
    /// # Errors
    /// If a thread can't be spawned
    pub fn start(
        cache_dir: &Path,
        on_progress: impl Fn(Progress) + Send + 'static,
    ) -> io::Result<Self> {
        // Debug builds keep their own entries. Their version differs from an installed
        // release's, so each would otherwise delete the other's entries as stale.
        let parsed_dir = if cfg!(debug_assertions) {
            "parsed-dev"
        } else {
            "parsed"
        };
        let game_summaries = Arc::new(GameSummaries::new(ParsedDemoCache::new(
            cache_dir.join(parsed_dir),
        )));
        clean_up_in_background(Arc::clone(&game_summaries))?;

        let background_analysis =
            BackgroundAnalysis::start(Arc::clone(&game_summaries), on_progress)?;

        Ok(Self {
            demo_cache: Arc::new(Mutex::new(DemoMetadataCache::new())),
            game_summaries,
            background_analysis,
        })
    }

    /// The demos in the folder at `dir_path` that pass `filters`, sorted by `sort_key`, and queues
    /// all of them for background analysis
    ///
    /// # Errors
    /// If the folder can't be read. A demo that can't be read is left out and logged.
    pub async fn get_demos_in_directory(
        &self,
        dir_path: &str,
        sort_key: SortKey,
        reverse: bool,
        filters: &[Filter],
    ) -> Result<Vec<Arc<Demo>>> {
        let path = dir_path.to_owned();
        let demos = self
            .with_demo_cache(move |demo_cache| read_demos_in_directory(&path, demo_cache))
            .await?;
        // Every demo of the folder, not only those the filters let through
        self.background_analysis
            .enqueue(Path::new(dir_path), &demos);

        let mut filtered_demos = filter_demos(&demos, filters);
        sort_demos(&mut filtered_demos, sort_key, reverse);

        Ok(filtered_demos)
    }

    /// Replaces the events in the sidecar file of the demo at `demo_path`
    ///
    /// # Errors
    /// If the sidecar can't be read, isn't valid JSON, or can't be written
    pub async fn set_demo_events(
        &self,
        demo_path: String,
        new_events: Vec<DemoEvent>,
    ) -> Result<()> {
        self.with_demo_cache(move |demo_cache| demo_cache.set_events(&demo_path, new_events))
            .await
    }

    /// Replaces the tags in the sidecar file of the demo at `demo_path`
    ///
    /// # Errors
    /// If the sidecar can't be read, isn't valid JSON, or can't be written
    pub async fn set_demo_tags(&self, demo_path: String, new_tags: Vec<String>) -> Result<()> {
        self.with_demo_cache(move |demo_cache| demo_cache.set_tags(&demo_path, new_tags))
            .await
    }

    /// The names of the events of every demo listed so far, for autocompletion
    pub async fn get_known_events(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_events()
    }

    /// The names of every demo listed so far, for autocompletion
    pub async fn get_known_demo_names(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_demo_names()
    }

    /// The tags of every demo listed so far, for autocompletion
    pub async fn get_known_tags(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_tags()
    }

    /// The maps of every demo listed so far, for autocompletion
    pub async fn get_known_maps(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_maps()
    }

    /// The recording players of every demo listed so far, for autocompletion
    pub async fn get_known_players(&self) -> Vec<String> {
        self.demo_cache.lock().await.get_known_players()
    }

    /// Deletes the demo at `demo_path` and its sidecar, or moves them to the trash if `trash`
    ///
    /// # Errors
    /// If either file can't be deleted or moved to the trash
    pub async fn delete_demo(&self, demo_path: &str, trash: bool) -> Result<()> {
        let path = demo_path.to_owned();
        self.with_demo_cache(move |demo_cache| demo_cache.delete(&path, trash))
            .await?;
        self.demo_moved(demo_path, None).await;

        Ok(())
    }

    /// Renames the demo at `demo_path` to `new_path`, together with its sidecar
    ///
    /// # Errors
    /// If the rename would replace another demo or sidecar, or a file can't be renamed. A demo
    /// whose sidecar couldn't follow it is renamed back.
    pub async fn rename_demo(&self, demo_path: &str, new_path: &str) -> Result<()> {
        let (path, renamed_path) = (demo_path.to_owned(), new_path.to_owned());
        self.with_demo_cache(move |demo_cache| demo_cache.rename(&path, &renamed_path))
            .await?;
        self.demo_moved(demo_path, Some(new_path)).await;

        Ok(())
    }

    /// The demo at `demo_path`, with its events and tags
    ///
    /// # Errors
    /// If it isn't a TF2 demo or can't be read
    pub async fn get_demo(&self, demo_path: String) -> Result<Arc<Demo>> {
        self.with_demo_cache(move |demo_cache| demo_cache.get_demo(&demo_path))
            .await
    }

    /// The summary of the demo at `demo_path`, from the parsed-demo cache or a parse
    ///
    /// # Errors
    /// If the demo can't be read or parsed
    pub async fn get_demo_details(&self, demo_path: &str) -> Result<Arc<GameSummary>> {
        self.game_summaries.get(PathBuf::from(demo_path)).await
    }

    /// Turns background analysis on or off, following the setting. Takes effect within one packet
    /// of the parses in progress.
    pub fn set_background_analysis_enabled(&self, enabled: bool) {
        self.background_analysis.set_enabled(enabled);
    }

    /// Pauses background analysis while TF2 is running, or resumes it. Takes effect within one
    /// packet of the parses in progress.
    pub fn set_background_analysis_paused(&self, paused: bool) {
        self.background_analysis.set_paused(paused);
    }

    /// The progress of background analysis, as last reported to `on_progress`
    #[must_use]
    pub fn get_background_analysis_status(&self) -> Progress {
        self.background_analysis.progress()
    }

    /// Runs `f` on the demo list's cache, on the blocking pool
    ///
    /// Listing a folder reads every demo the cache doesn't hold yet, and most other operations read
    /// or write files, which would hold up other tasks on the async runtime. The lock is taken
    /// before `f` moves to the blocking pool, so that operations waiting for it, such as a batch of
    /// tag changes, wait as tasks rather than each holding a thread.
    async fn with_demo_cache<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut DemoMetadataCache) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut demo_cache = Arc::clone(&self.demo_cache).lock_owned().await;

        tokio::task::spawn_blocking(move || f(&mut demo_cache)).await?
    }

    /// Updates the cache and background analysis after the demo at `demo_path` was renamed to
    /// `new_path`, or deleted if that's `None`. Its cache entry moves with it, or is removed, and
    /// background analysis may queue the old path again. Runs without the demo list's lock, which
    /// neither needs.
    ///
    /// The entry is dealt with before the path is forgotten. In the other order, a demo that
    /// appears at the old path in between could be queued and parsed, and its new entry then
    /// removed.
    ///
    /// A failure is only logged: the demo itself has already changed, and a stale entry is never
    /// used, since its header names the old path.
    async fn demo_moved(&self, demo_path: &str, new_path: Option<&str>) {
        let path = PathBuf::from(demo_path);
        let new_path = new_path.map(PathBuf::from);

        let game_summaries = Arc::clone(&self.game_summaries);
        let old_path = path.clone();
        let result = tokio::task::spawn_blocking(move || match new_path {
            Some(new_path) => game_summaries.cache().rename(&old_path, &new_path),
            None => game_summaries.cache().remove(&old_path),
        })
        .await;

        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                log::error!("Could not update the cache entry of {demo_path}: {error}");
            }
            Err(error) => log::error!("Could not update the cache entry of {demo_path}: {error}"),
        }

        self.background_analysis.forget(&path);
    }
}

/// Removes stale parsed-demo cache entries, on a thread of its own at a low priority
fn clean_up_in_background(game_summaries: Arc<GameSummaries>) -> io::Result<()> {
    thread_priority::spawn_background("cache-cleanup".into(), move || {
        match game_summaries.cache().clean_up() {
            Ok(counts) => log::info!(
                "Cleaned up the parsed-demo cache: kept {}, removed {}",
                counts.kept,
                counts.removed
            ),
            Err(error) => log::error!("Could not clean up the parsed-demo cache: {error}"),
        }
    })?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Backend;
    use crate::tests::runtime;

    #[test]
    fn test_with_demo_cache() {
        let cache_dir = tempfile::tempdir().unwrap();
        let backend = Backend::start(cache_dir.path(), |_progress| {}).unwrap();

        let tags = runtime()
            .block_on(backend.with_demo_cache(|demo_cache| Ok(demo_cache.get_known_tags())));

        assert_eq!(tags.unwrap(), Vec::<String>::new());
    }
}
