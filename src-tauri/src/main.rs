#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use clap::Parser;
use fragbook_core::Backend;
use log::LevelFilter;
use tauri::{Emitter, Manager};
use tauri_plugin_log::{
    Target, TargetKind,
    fern::colors::{Color, ColoredLevelConfig},
};
use tauri_plugin_window_state::StateFlags;

use cli::Args;

mod cli;
mod commands;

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

            let app_handle = app.handle().clone();
            app.manage(Backend::start(&cache_path, move |progress| {
                if let Err(error) = app_handle.emit("background-analysis-progress", progress) {
                    log::warn!("Could not report background analysis progress: {error}");
                }
            })?);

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
