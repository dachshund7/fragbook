use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use tauri::{State, async_runtime::Mutex};

use crate::{
    background_analysis::{BackgroundAnalysis, Progress},
    demo::{
        Demo, DemoEvent, Filter, SortKey, analyser::GameSummary, error::Result, filter_demos,
        read_demos_in_directory, sort_demos,
    },
    demo_cache::DemoMetadataCache,
    game_summaries::GameSummaries,
};

/// Log the invocation of a tauri command
macro_rules! log_command {
    ($($arg:tt)+) => (log::trace!(target: "IPC", $($arg)+))
}

/// The demo list's cache, as Tauri manages it
type DemoCache = Arc<Mutex<DemoMetadataCache>>;

/// Runs `f` on the demo list's cache, on the blocking pool
///
/// Listing a folder reads every demo the cache doesn't hold yet, and most other operations read or
/// write files, which would hold up other commands on the async runtime. The lock is Tokio's, so
/// a command that waits for it there doesn't block a thread either.
async fn with_demo_cache<T: Send + 'static>(
    demo_cache: &DemoCache,
    f: impl FnOnce(&mut DemoMetadataCache) -> Result<T> + Send + 'static,
) -> Result<T> {
    let demo_cache = Arc::clone(demo_cache);

    tauri::async_runtime::spawn_blocking(move || f(&mut demo_cache.blocking_lock())).await?
}

#[tauri::command]
pub async fn get_demos_in_directory(
    dir_path: &str,
    sort_key: SortKey,
    reverse: bool,
    filters: Vec<Filter>,
    demo_cache: State<'_, DemoCache>,
    background_analysis: State<'_, BackgroundAnalysis>,
) -> Result<Vec<Arc<Demo>>> {
    log_command!("get_demos_in_directory {dir_path}");

    let path = dir_path.to_owned();
    let demos = with_demo_cache(&demo_cache, move |demo_cache| {
        read_demos_in_directory(&path, demo_cache)
    })
    .await?;
    // Every demo of the folder, not only those the filters let through
    background_analysis.enqueue(Path::new(dir_path), &demos);

    let mut filtered_demos = filter_demos(&demos, &filters);
    sort_demos(&mut filtered_demos, sort_key, reverse);

    Ok(filtered_demos)
}

#[tauri::command]
pub async fn set_demo_events(
    demo_path: &str,
    new_events: Vec<DemoEvent>,
    demo_cache: State<'_, DemoCache>,
) -> Result<()> {
    log_command!("set_demo_events {demo_path} {new_events:?}");

    let path = demo_path.to_owned();
    with_demo_cache(&demo_cache, move |demo_cache| {
        demo_cache.set_events(&path, new_events)
    })
    .await
}

#[tauri::command]
pub async fn set_demo_tags(
    demo_path: &str,
    new_tags: Vec<String>,
    demo_cache: State<'_, DemoCache>,
) -> Result<()> {
    log_command!("set_demo_tags {demo_path} {new_tags:?}");

    let path = demo_path.to_owned();
    with_demo_cache(&demo_cache, move |demo_cache| {
        demo_cache.set_tags(&path, new_tags)
    })
    .await
}

#[tauri::command]
pub async fn get_known_events(demo_cache: State<'_, DemoCache>) -> Result<Vec<String>> {
    log_command!("get_known_events");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_events())
}

#[tauri::command]
pub async fn get_known_demo_names(demo_cache: State<'_, DemoCache>) -> Result<Vec<String>> {
    log_command!("get_known_demo_names");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_demo_names())
}

#[tauri::command]
pub async fn get_known_tags(demo_cache: State<'_, DemoCache>) -> Result<Vec<String>> {
    log_command!("get_known_tags");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_tags())
}

#[tauri::command]
pub async fn get_known_maps(demo_cache: State<'_, DemoCache>) -> Result<Vec<String>> {
    log_command!("get_known_maps");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_maps())
}

#[tauri::command]
pub async fn get_known_players(demo_cache: State<'_, DemoCache>) -> Result<Vec<String>> {
    log_command!("get_known_players");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_players())
}

#[tauri::command]
pub async fn delete_demo(
    demo_path: &str,
    trash: bool,
    demo_cache: State<'_, DemoCache>,
    game_summaries: State<'_, Arc<GameSummaries>>,
    background_analysis: State<'_, BackgroundAnalysis>,
) -> Result<()> {
    log_command!("delete_demo {demo_path}");

    let path = demo_path.to_owned();
    with_demo_cache(&demo_cache, move |demo_cache| {
        demo_cache.delete(&path, trash)
    })
    .await?;
    demo_moved(demo_path, None, &game_summaries, &background_analysis).await;

    Ok(())
}

#[tauri::command]
pub async fn rename_demo(
    demo_path: &str,
    new_path: &str,
    demo_cache: State<'_, DemoCache>,
    game_summaries: State<'_, Arc<GameSummaries>>,
    background_analysis: State<'_, BackgroundAnalysis>,
) -> Result<()> {
    log_command!("rename_demo {demo_path} {new_path}");

    let (path, renamed_path) = (demo_path.to_owned(), new_path.to_owned());
    with_demo_cache(&demo_cache, move |demo_cache| {
        demo_cache.rename(&path, &renamed_path)
    })
    .await?;
    demo_moved(
        demo_path,
        Some(new_path),
        &game_summaries,
        &background_analysis,
    )
    .await;

    Ok(())
}

/// Updates the cache and background analysis after the demo at `demo_path` was renamed to
/// `new_path`, or deleted if that's `None`. Its cache entry moves with it, or is removed, and
/// background analysis may queue the old path again. Runs without the demo list's lock, which
/// neither needs.
///
/// The entry is dealt with before the path is forgotten. In the other order, a demo that appears
/// at the old path in between could be queued and parsed, and its new entry then removed.
///
/// A failure is only logged: the command has already changed the demo itself, and a stale entry
/// is never used, since its header names the old path.
async fn demo_moved(
    demo_path: &str,
    new_path: Option<&str>,
    game_summaries: &Arc<GameSummaries>,
    background_analysis: &BackgroundAnalysis,
) {
    let path = PathBuf::from(demo_path);
    let new_path = new_path.map(PathBuf::from);

    let game_summaries = Arc::clone(game_summaries);
    let old_path = path.clone();
    let result = tauri::async_runtime::spawn_blocking(move || match new_path {
        Some(new_path) => game_summaries.cache().rename(&old_path, &new_path),
        None => game_summaries.cache().remove(&old_path),
    })
    .await;

    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => log::error!("Could not update the cache entry of {demo_path}: {error}"),
        Err(error) => log::error!("Could not update the cache entry of {demo_path}: {error}"),
    }

    background_analysis.forget(&path);
}

#[tauri::command]
pub async fn get_demo(demo_path: &str, demo_cache: State<'_, DemoCache>) -> Result<Arc<Demo>> {
    log_command!("get_demo {demo_path}");

    let path = demo_path.to_owned();
    with_demo_cache(&demo_cache, move |demo_cache| demo_cache.get_demo(&path)).await
}

#[tauri::command]
pub async fn get_demo_details(
    demo_path: &str,
    game_summaries: State<'_, Arc<GameSummaries>>,
) -> Result<Arc<GameSummary>> {
    log_command!("get_demo_details {}", demo_path);

    game_summaries.get(PathBuf::from(demo_path)).await
}

/// Turns background analysis on or off, following the setting, which the backend can't read
///
/// Not `async`, unlike the other commands: Tauri runs synchronous commands on the main thread in
/// the order they're invoked, whereas two async invocations can swap. The last call has to win,
/// and the lock it takes is held only briefly.
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri passes managed state by value"
)]
pub fn set_background_analysis_enabled(
    enabled: bool,
    background_analysis: State<'_, BackgroundAnalysis>,
) {
    log_command!("set_background_analysis_enabled {enabled}");

    background_analysis.set_enabled(enabled);
}

/// Pauses background analysis while TF2 is running, or resumes it. Not `async`, for the same
/// reason as [`set_background_analysis_enabled`].
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri passes managed state by value"
)]
pub fn set_background_analysis_paused(
    paused: bool,
    background_analysis: State<'_, BackgroundAnalysis>,
) {
    log_command!("set_background_analysis_paused {paused}");

    background_analysis.set_paused(paused);
}

/// The progress of background analysis, as last reported by the `background-analysis-progress`
/// event, for a view that may have missed it
#[tauri::command]
pub async fn get_background_analysis_status(
    background_analysis: State<'_, BackgroundAnalysis>,
) -> Result<Progress> {
    log_command!("get_background_analysis_status");

    Ok(background_analysis.progress())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tauri::async_runtime::{Mutex, block_on};

    use super::with_demo_cache;
    use crate::demo_cache::DemoMetadataCache;

    /// The lock is taken on the blocking pool, where Tokio allows `blocking_lock`: in async code,
    /// it would panic
    #[test]
    fn test_with_demo_cache() {
        let demo_cache = Arc::new(Mutex::new(DemoMetadataCache::new()));

        let tags = block_on(with_demo_cache(&demo_cache, |demo_cache| {
            Ok(demo_cache.get_known_tags())
        }));

        assert_eq!(tags.unwrap(), Vec::<String>::new());
    }
}
