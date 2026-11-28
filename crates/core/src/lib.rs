//! Fragbook's backend: reading TF2 demos and their sidecar files, parsing them in full, and keeping
//! both in caches, without any UI
//!
//! The apps use [`Backend`], which holds the caches and runs each operation they offer. Its
//! results are the types in [`demo`] and [`demo::analyzer`].

pub mod backend;
#[cfg(target_os = "linux")]
pub mod clip;
pub mod demo;
pub mod library;
pub mod logging;
pub mod paths;
pub mod plays;
pub mod rcon;
pub mod search;
pub mod steam;

mod background_analysis;
mod demo_cache;
mod disk_cache;
mod game_summaries;
mod parsed_demo_cache;
mod thread_priority;

#[cfg(test)]
mod tests;

pub use backend::Backend;
pub use background_analysis::Progress;
pub use disk_cache::{
    is_temporary_of, private_options, write_atomically, write_private_atomically,
};
