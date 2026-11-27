//! Fragbook's app for Linux, in GTK 4 and libadwaita
//!
//! The screens' state and behavior are `fragbook_app::screens`'. This crate draws them and
//! passes on what the user does:
//!
//! - Widgets send [`fragbook_app::screens::Msg`]s on an `async-channel`, and so do the tasks that
//!   forward the services' `watch` receivers. Callbacks never touch the app's state.
//! - A future on GTK's main thread ([`app`]) takes the messages that are waiting, runs `update`
//!   for each, renders the state once ([`ui`]), then carries out the effects.
//! - Static layouts are Blueprint templates in `ui/`, which `build.rs` compiles into a resource
//!   bundle. Each page renders by setting what changed, since most GTK setters do nothing for an
//!   equal value and the lists compare revisions.

#[cfg(target_os = "linux")]
mod alert;
#[cfg(target_os = "linux")]
mod app;
#[cfg(target_os = "linux")]
mod breakpoint;
#[cfg(target_os = "linux")]
mod class_bar;
#[cfg(target_os = "linux")]
mod clip_bin;
#[cfg(target_os = "linux")]
mod demo_item;
#[cfg(target_os = "linux")]
mod details;
#[cfg(target_os = "linux")]
mod dialogs;
#[cfg(target_os = "linux")]
mod header;
#[cfg(target_os = "linux")]
mod images;
#[cfg(target_os = "linux")]
mod library;
#[cfg(target_os = "linux")]
mod pickers;
#[cfg(target_os = "linux")]
mod players_tab;
#[cfg(target_os = "linux")]
mod pointer;
#[cfg(target_os = "linux")]
mod rcon_pages;
#[cfg(target_os = "linux")]
mod rendering;
#[cfg(target_os = "linux")]
mod search;
#[cfg(target_os = "linux")]
mod segments;
#[cfg(target_os = "linux")]
mod settings;
#[cfg(target_os = "linux")]
mod timeline_tab;
#[cfg(target_os = "linux")]
mod ui;
#[cfg(target_os = "linux")]
mod watch;
#[cfg(target_os = "linux")]
mod window;
#[cfg(target_os = "linux")]
mod window_state;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    app::main()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This is Fragbook's app for Linux.");
    std::process::exit(1);
}
