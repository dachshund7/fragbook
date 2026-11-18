#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use std::sync::Arc;

use clap::Parser;
use log::LevelFilter;
use tauri::{Emitter, Manager, async_runtime::Mutex};
use tauri_plugin_log::{
    Target, TargetKind,
    fern::colors::{Color, ColoredLevelConfig},
};
use tauri_plugin_window_state::StateFlags;

use background_analysis::BackgroundAnalysis;
use cli::Args;
use demo_cache::DemoMetadataCache;
use game_summaries::GameSummaries;
use parsed_demo_cache::ParsedDemoCache;

mod background_analysis;
mod cli;
mod commands;
mod demo;
mod demo_cache;
mod disk_cache;
mod game_summaries;
mod parsed_demo_cache;
mod std_ext;
mod thread_priority;

#[cfg(test)]
mod tests;

fn build_log_plugin<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    const COLORS: ColoredLevelConfig = ColoredLevelConfig {
        error: Color::Red,
        warn: Color::Yellow,
        debug: Color::Blue,
        info: Color::Green,
        trace: Color::BrightBlack,
    };
    const LEVEL_FILTER: LevelFilter = if cfg!(debug_assertions) {
        LevelFilter::Trace
    } else {
        LevelFilter::Info
    };

    tauri_plugin_log::Builder::default()
        .targets([
            Target::new(TargetKind::LogDir {
                file_name: Some("logs".into()),
            }),
            Target::new(TargetKind::Stdout),
        ])
        .level(LEVEL_FILTER)
        .format(move |out, message, record| {
            out.finish(format_args!(
                "[{:^5}][{}] {}",
                COLORS.color(record.level()),
                record.target(),
                message
            ));
        })
        .build()
}

/// Removes stale parsed-demo cache entries, on a thread of its own at a low priority
fn clean_up_in_background(game_summaries: Arc<GameSummaries>) -> std::io::Result<()> {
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

fn main() {
    // https://github.com/tauri-apps/tauri/issues/10702#issuecomment-2934968558
    // To be removed once the upstream issue is resolved
    #[cfg(target_os = "linux")]
    {
        use std::env;

        // SAFETY: This runs first in `main`, before Tauri, its plugins or the async runtime have
        // started any threads, so nothing can read the environment concurrently.
        unsafe {
            env::set_var("__GL_THREADED_OPTIMIZATIONS", "0");
            env::set_var("__NV_DISABLE_EXPLICIT_SYNC", "1");
        }
    }

    let args = Args::parse();

    tauri::Builder::default()
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(build_log_plugin())
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_state_flags(StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED)
                .build(),
        )
        .manage(args)
        .setup(|app| {
            let cache_path = app
                .path()
                .app_cache_dir()
                .map_err(|error| format!("Failed to resolve cache directory: {error}"))?;

            // Debug builds keep their own entries. Their version differs from an installed
            // release's, so each would otherwise delete the other's entries as stale.
            let parsed_dir = if cfg!(debug_assertions) {
                "parsed-dev"
            } else {
                "parsed"
            };
            let game_summaries = Arc::new(GameSummaries::new(ParsedDemoCache::new(
                cache_path.join(parsed_dir),
            )));
            clean_up_in_background(Arc::clone(&game_summaries))?;

            let app_handle = app.handle().clone();
            app.manage(BackgroundAnalysis::start(
                Arc::clone(&game_summaries),
                move |progress| {
                    if let Err(error) = app_handle.emit("background-analysis-progress", progress) {
                        log::warn!("Could not report background analysis progress: {error}");
                    }
                },
            )?);
            app.manage(game_summaries);
            app.manage(Mutex::new(DemoMetadataCache::new()));

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::cli::get_file_argument,
            commands::demos::delete_demo,
            commands::demos::get_background_analysis_status,
            commands::demos::get_demo,
            commands::demos::get_demo_details,
            commands::demos::get_demos_in_directory,
            commands::demos::get_known_demo_names,
            commands::demos::get_known_events,
            commands::demos::get_known_maps,
            commands::demos::get_known_players,
            commands::demos::get_known_tags,
            commands::demos::rename_demo,
            commands::demos::set_background_analysis_enabled,
            commands::demos::set_background_analysis_paused,
            commands::demos::set_demo_events,
            commands::demos::set_demo_tags,
            commands::files::get_tf2_dir,
            commands::rcon::send_rcon_command,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
