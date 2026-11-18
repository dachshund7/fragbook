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

#[tauri::command]
pub async fn get_demos_in_directory(
    dir_path: &str,
    sort_key: SortKey,
    reverse: bool,
    filters: Vec<Filter>,
    demo_list_cache: State<'_, Mutex<DemoMetadataCache>>,
    background_analysis: State<'_, BackgroundAnalysis>,
) -> Result<Vec<Arc<Demo>>> {
    log_command!("get_demos_in_directory {dir_path}");

    let mut demo_cache = demo_list_cache.lock().await;

    let mut demos = read_demos_in_directory(dir_path, &mut demo_cache)?;
    // Every demo of the folder, not only those the filters let through
    background_analysis.enqueue(Path::new(dir_path), &demos);
    sort_demos(demos.as_mut_slice(), sort_key, reverse);
    let filtered_demos = filter_demos(&demos, &filters);

    Ok(filtered_demos)
}

#[tauri::command]
pub async fn set_demo_events(
    demo_path: &str,
    new_events: Vec<DemoEvent>,
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
) -> Result<()> {
    log_command!("set_demo_events {demo_path} {new_events:?}");

    let mut demo_cache = demo_cache.lock().await;

    demo_cache.set_events(demo_path, new_events)
}

#[tauri::command]
pub async fn set_demo_tags(
    demo_path: &str,
    new_tags: Vec<String>,
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
) -> Result<()> {
    log_command!("set_demo_tags {demo_path} {new_tags:?}");

    let mut demo_cache = demo_cache.lock().await;

    demo_cache.set_tags(demo_path, new_tags)
}

#[tauri::command]
pub async fn get_known_events(
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
) -> Result<Vec<String>> {
    log_command!("get_known_events");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_events())
}

#[tauri::command]
pub async fn get_known_demo_names(
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
) -> Result<Vec<String>> {
    log_command!("get_known_demo_names");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_demo_names())
}

#[tauri::command]
pub async fn get_known_tags(
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
) -> Result<Vec<String>> {
    log_command!("get_known_tags");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_tags())
}

#[tauri::command]
pub async fn get_known_maps(
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
) -> Result<Vec<String>> {
    log_command!("get_known_maps");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_maps())
}

#[tauri::command]
pub async fn get_known_players(
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
) -> Result<Vec<String>> {
    log_command!("get_known_players");

    let demo_cache = demo_cache.lock().await;

    Ok(demo_cache.get_known_players())
}

#[tauri::command]
pub async fn delete_demo(
    demo_path: &str,
    trash: bool,
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
    game_summaries: State<'_, Arc<GameSummaries>>,
    background_analysis: State<'_, BackgroundAnalysis>,
) -> Result<()> {
    log_command!("delete_demo {demo_path}");

    let mut demo_cache = demo_cache.lock().await;

    demo_cache.delete(demo_path, trash)?;
    remove_parsed_demo(&game_summaries, demo_path).await;
    background_analysis.forget(Path::new(demo_path));

    Ok(())
}

#[tauri::command]
pub async fn rename_demo(
    demo_path: &str,
    new_path: &str,
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
    game_summaries: State<'_, Arc<GameSummaries>>,
    background_analysis: State<'_, BackgroundAnalysis>,
) -> Result<()> {
    log_command!("rename_demo {demo_path} {new_path}");

    let mut demo_cache = demo_cache.lock().await;

    demo_cache.rename(demo_path, new_path).await?;
    remove_parsed_demo(&game_summaries, demo_path).await;
    background_analysis.forget(Path::new(demo_path));

    Ok(())
}

/// Removes the cache entry of a demo that was renamed or deleted. A failure is only logged: the
/// command has already changed the demo itself, and a stale entry is never used, since its header
/// names the old path.
async fn remove_parsed_demo(game_summaries: &Arc<GameSummaries>, demo_path: &str) {
    let game_summaries = Arc::clone(game_summaries);
    let path = PathBuf::from(demo_path);

    match tauri::async_runtime::spawn_blocking(move || game_summaries.cache().remove(&path)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => log::error!("Could not remove the cache entry of {demo_path}: {error}"),
        Err(error) => log::error!("Could not remove the cache entry of {demo_path}: {error}"),
    }
}

#[tauri::command]
pub async fn get_demo(
    demo_path: &str,
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
) -> Result<Arc<Demo>> {
    log_command!("get_demo {demo_path}");

    let mut demo_cache = demo_cache.lock().await;

    demo_cache.get_demo(demo_path)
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
