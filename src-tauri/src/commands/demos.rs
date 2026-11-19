use std::sync::Arc;

use fragbook_core::{
    Backend, Progress,
    demo::{Demo, DemoEvent, Filter, SortKey, analyser::GameSummary, error::Result},
};
use tauri::State;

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
    backend: State<'_, Backend>,
) -> Result<Vec<Arc<Demo>>> {
    log_command!("get_demos_in_directory {dir_path}");

    backend
        .get_demos_in_directory(dir_path, sort_key, reverse, &filters)
        .await
}

#[tauri::command]
pub async fn set_demo_events(
    demo_path: String,
    new_events: Vec<DemoEvent>,
    backend: State<'_, Backend>,
) -> Result<()> {
    log_command!("set_demo_events {demo_path} {new_events:?}");

    backend.set_demo_events(demo_path, new_events).await
}

#[tauri::command]
pub async fn set_demo_tags(
    demo_path: String,
    new_tags: Vec<String>,
    backend: State<'_, Backend>,
) -> Result<()> {
    log_command!("set_demo_tags {demo_path} {new_tags:?}");

    backend.set_demo_tags(demo_path, new_tags).await
}

#[tauri::command]
pub async fn get_known_events(backend: State<'_, Backend>) -> Result<Vec<String>> {
    log_command!("get_known_events");

    Ok(backend.get_known_events().await)
}

#[tauri::command]
pub async fn get_known_demo_names(backend: State<'_, Backend>) -> Result<Vec<String>> {
    log_command!("get_known_demo_names");

    Ok(backend.get_known_demo_names().await)
}

#[tauri::command]
pub async fn get_known_tags(backend: State<'_, Backend>) -> Result<Vec<String>> {
    log_command!("get_known_tags");

    Ok(backend.get_known_tags().await)
}

#[tauri::command]
pub async fn get_known_maps(backend: State<'_, Backend>) -> Result<Vec<String>> {
    log_command!("get_known_maps");

    Ok(backend.get_known_maps().await)
}

#[tauri::command]
pub async fn get_known_players(backend: State<'_, Backend>) -> Result<Vec<String>> {
    log_command!("get_known_players");

    Ok(backend.get_known_players().await)
}

#[tauri::command]
pub async fn delete_demo(demo_path: &str, trash: bool, backend: State<'_, Backend>) -> Result<()> {
    log_command!("delete_demo {demo_path}");

    backend.delete_demo(demo_path, trash).await
}

#[tauri::command]
pub async fn rename_demo(
    demo_path: &str,
    new_path: &str,
    backend: State<'_, Backend>,
) -> Result<()> {
    log_command!("rename_demo {demo_path} {new_path}");

    backend.rename_demo(demo_path, new_path).await
}

#[tauri::command]
pub async fn get_demo(demo_path: String, backend: State<'_, Backend>) -> Result<Arc<Demo>> {
    log_command!("get_demo {demo_path}");

    backend.get_demo(demo_path).await
}

#[tauri::command]
pub async fn get_demo_details(
    demo_path: &str,
    backend: State<'_, Backend>,
) -> Result<Arc<GameSummary>> {
    log_command!("get_demo_details {}", demo_path);

    backend.get_demo_details(demo_path).await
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
pub fn set_background_analysis_enabled(enabled: bool, backend: State<'_, Backend>) {
    log_command!("set_background_analysis_enabled {enabled}");

    backend.set_background_analysis_enabled(enabled);
}

/// Pauses background analysis while TF2 is running, or resumes it. Not `async`, for the same
/// reason as [`set_background_analysis_enabled`].
#[tauri::command]
#[expect(
    clippy::needless_pass_by_value,
    reason = "Tauri passes managed state by value"
)]
pub fn set_background_analysis_paused(paused: bool, backend: State<'_, Backend>) {
    log_command!("set_background_analysis_paused {paused}");

    backend.set_background_analysis_paused(paused);
}

/// The progress of background analysis, as last reported by the `background-analysis-progress`
/// event, for a view that may have missed it
#[tauri::command]
pub async fn get_background_analysis_status(backend: State<'_, Backend>) -> Result<Progress> {
    log_command!("get_background_analysis_status");

    Ok(backend.get_background_analysis_status())
}
