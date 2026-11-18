use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use tauri::{State, async_runtime::Mutex};

use crate::{
    demo::{
        Demo, DemoEvent, Filter, SortKey, analyser::GameSummary, error::Result, filter_demos,
        read_demo_details, read_demos_in_directory, sort_demos,
    },
    demo_cache::DemoMetadataCache,
    parsed_demo_cache::ParsedDemoCache,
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
) -> Result<Vec<Arc<Demo>>> {
    log_command!("get_demos_in_directory {dir_path}");

    let mut demo_cache = demo_list_cache.lock().await;

    let mut demos = read_demos_in_directory(dir_path, &mut demo_cache)?;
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
    disk_cache: State<'_, Arc<ParsedDemoCache>>,
) -> Result<()> {
    log_command!("delete_demo {demo_path}");

    let mut demo_cache = demo_cache.lock().await;

    demo_cache.delete(demo_path, trash)?;
    remove_parsed_demo(&disk_cache, demo_path).await;

    Ok(())
}

#[tauri::command]
pub async fn rename_demo(
    demo_path: &str,
    new_path: &str,
    demo_cache: State<'_, Mutex<DemoMetadataCache>>,
    disk_cache: State<'_, Arc<ParsedDemoCache>>,
) -> Result<()> {
    log_command!("rename_demo {demo_path} {new_path}");

    let mut demo_cache = demo_cache.lock().await;

    demo_cache.rename(demo_path, new_path).await?;
    remove_parsed_demo(&disk_cache, demo_path).await;

    Ok(())
}

/// Removes the cache entry of a demo that was renamed or deleted. A failure is only logged: the
/// command has already changed the demo itself, and a stale entry is never used, since its header
/// names the old path.
async fn remove_parsed_demo(disk_cache: &Arc<ParsedDemoCache>, demo_path: &str) {
    let disk_cache = Arc::clone(disk_cache);
    let path = PathBuf::from(demo_path);

    match tauri::async_runtime::spawn_blocking(move || disk_cache.remove(&path)).await {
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
    disk_cache: State<'_, Arc<ParsedDemoCache>>,
) -> Result<GameSummary> {
    log_command!("get_demo_details {}", demo_path);

    // Parsing takes seconds of CPU time, which would hold up other commands on the async runtime.
    // Run on the blocking pool, where a panic in the analyser also becomes an error, rather than a
    // promise that never settles.
    let disk_cache = Arc::clone(&disk_cache);
    let path = PathBuf::from(demo_path);

    tauri::async_runtime::spawn_blocking(move || load_or_parse(&disk_cache, &path)).await?
}

/// Reads the demo's summary from the cache, or parses the demo and stores the result
fn load_or_parse(disk_cache: &ParsedDemoCache, demo_path: &Path) -> Result<GameSummary> {
    let display_path = demo_path.display();

    match disk_cache.get(demo_path) {
        Ok(Some(game_summary)) => {
            log::trace!("cache hit for {display_path}");

            return Ok(game_summary);
        }
        Ok(None) => {
            log::trace!("cache miss for {display_path}");
        }
        Err(error) => {
            log::warn!("could not read demo cache entry for {display_path}: {error}");
        }
    }

    let (game_summary, stamp) = read_demo_details(demo_path)?;

    if let Err(error) = disk_cache.insert(demo_path, stamp, &game_summary) {
        // Log the error, but don't fail the entire operation
        log::error!("Could not insert cache entry: {error}");
    }

    Ok(game_summary)
}
