//! What the native apps' screens use: the backend, the settings and the RCON monitor, on a tokio
//! runtime of their own
//!
//! Only the native apps create [`Services`]. The Tauri app uses [`Backend`] alone, with React
//! still owning the settings and the RCON pings.
//!
//! The UIs never poll the backend's futures on their own executors: its file I/O, parses and
//! timeouts need a tokio context. [`Services::spawn`] runs a future on the runtime, and its
//! [`JoinHandle`] can be awaited from GTK's main loop or a Reactor background closure. State that
//! changes by itself (background analysis progress, the RCON status, the settings) is published
//! as [`watch::Receiver`]s, which hold the current value, so that there's nothing to miss between
//! subscribing and fetching.

use std::{
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use fragbook_core::{Backend, Progress, rcon};
use tokio::{
    runtime::{Handle, Runtime},
    sync::watch,
    task::JoinHandle,
};

use crate::{
    progress::AnalysisPause,
    rcon_monitor::{self, RconStatus},
    settings::{Settings, SettingsFile},
};

/// Why [`Services::start`] failed
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("could not start the runtime or the backend's threads: {0}")]
    Threads(io::Error),
    #[error("could not read the settings in {}: {error}", path.display())]
    Settings { path: PathBuf, error: io::Error },
}

/// The settings file and the latest settings, which every change goes through
struct SettingsStore {
    file: Mutex<SettingsFile>,
    sender: watch::Sender<Settings>,
}

/// The backend, the settings and the RCON monitor, for the life of the app
pub struct Services {
    /// Whether the settings file didn't exist
    first_launch: bool,
    /// Always `Some` until dropped
    runtime: Option<Runtime>,
    handle: Handle,
    backend: Arc<Backend>,
    settings: Arc<SettingsStore>,
    progress: watch::Receiver<Progress>,
    rcon: rcon_monitor::Receivers,
}

impl Services {
    /// Reads the settings from `settings_path`, and starts the backend, with its caches in
    /// `cache_dir`, and the RCON monitor, which pauses background analysis until TF2 answers or
    /// doesn't
    ///
    /// # Errors
    /// If a thread can't be started, or the settings can't be read
    pub fn start(cache_dir: &Path, settings_path: PathBuf) -> Result<Self, StartError> {
        Self::start_with(cache_dir, settings_path, rcon_monitor::Rcon)
    }

    fn start_with(
        cache_dir: &Path,
        settings_path: PathBuf,
        tf2: impl rcon_monitor::Tf2,
    ) -> Result<Self, StartError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("fragbook-tokio")
            .build()
            .map_err(StartError::Threads)?;

        let settings_file =
            SettingsFile::load(settings_path.clone()).map_err(|error| StartError::Settings {
                path: settings_path,
                error,
            })?;
        let settings = settings_file.settings().clone();
        let first_launch = settings_file.was_created();

        let (progress_sender, progress) = watch::channel(Progress::default());
        let backend = Arc::new(
            Backend::start(cache_dir, move |new_progress| {
                progress_sender.send_replace(new_progress);
            })
            .map_err(StartError::Threads)?,
        );
        backend.set_background_analysis_enabled(settings.background_analysis);

        let (settings_sender, settings_receiver) = watch::channel(settings);
        let paused_backend = Arc::clone(&backend);
        let rcon = rcon_monitor::start(runtime.handle(), tf2, settings_receiver, move |paused| {
            paused_backend.set_background_analysis_paused(paused);
        });

        Ok(Self {
            first_launch,
            handle: runtime.handle().clone(),
            runtime: Some(runtime),
            backend,
            settings: Arc::new(SettingsStore {
                file: Mutex::new(settings_file),
                sender: settings_sender,
            }),
            progress,
            rcon,
        })
    }

    /// The backend, whose async methods must run through [`Self::spawn`]
    #[must_use]
    pub const fn backend(&self) -> &Arc<Backend> {
        &self.backend
    }

    /// Runs `future` on the runtime
    pub fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.handle.spawn(future)
    }

    /// Whether this is the first launch, which found no settings file. Then the UI offers to
    /// import DemoMan's settings, if `demoman_import::find` finds them, or else adds TF2's demo
    /// folder (`settings::tf2_demo_dir`).
    #[must_use]
    pub const fn is_first_launch(&self) -> bool {
        self.first_launch
    }

    /// The settings, as the last change left them
    #[must_use]
    pub fn settings(&self) -> watch::Receiver<Settings> {
        self.settings.sender.subscribe()
    }

    /// Applies `change` to the settings, merged with the file on disk, writes them, and returns
    /// them. A change to background analysis takes effect at once, and a new RCON password once
    /// it has stayed the same for a second.
    ///
    /// Changes apply in the order they're made.
    pub fn update_settings(
        &self,
        change: impl FnOnce(&mut Settings) + Send + 'static,
    ) -> JoinHandle<io::Result<Settings>> {
        let store = Arc::clone(&self.settings);
        let backend = Arc::clone(&self.backend);

        self.handle.spawn_blocking(move || {
            let mut file = store.file.lock().unwrap_or_else(PoisonError::into_inner);
            file.update(change)?;

            let settings = file.settings().clone();
            backend.set_background_analysis_enabled(settings.background_analysis);
            store.sender.send_replace(settings.clone());

            Ok(settings)
        })
    }

    /// Background analysis's progress
    #[must_use]
    pub fn progress(&self) -> watch::Receiver<Progress> {
        self.progress.clone()
    }

    /// What the last RCON ping found
    #[must_use]
    pub fn rcon_status(&self) -> watch::Receiver<RconStatus> {
        self.rcon.status.clone()
    }

    /// Why background analysis is paused, if it is
    #[must_use]
    pub fn analysis_pause(&self) -> watch::Receiver<Option<AnalysisPause>> {
        self.rcon.pause.clone()
    }

    /// Sends `command` to TF2 over RCON with the current password, and returns TF2's answer
    pub fn send_rcon_command(&self, command: String) -> JoinHandle<Result<String, rcon::Error>> {
        let password = self.settings.sender.borrow().rcon_password.clone();

        self.spawn(async move { rcon::send_command(&command, &password).await })
    }
}

impl Drop for Services {
    /// Doesn't wait for the runtime's tasks: a parse for the details view can't be cancelled
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{future::Future, time::Duration};

    use fragbook_core::demo::SortKey;

    use super::Services;
    use crate::{
        progress::AnalysisPause,
        rcon_monitor::{RconStatus, Tf2},
        settings::SettingsFile,
    };

    /// TF2 isn't running
    struct Closed;

    impl Tf2 for Closed {
        fn send(
            &self,
            _command: &str,
            _password: &str,
        ) -> impl Future<Output = Result<String, String>> + Send {
            std::future::ready(Err("Connection refused".into()))
        }
    }

    fn services() -> (Services, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let services = Services::start_with(
            &dir.path().join("cache"),
            dir.path().join("settings.json"),
            Closed,
        )
        .unwrap();

        (services, dir)
    }

    /// Waits for `receiver`'s value to pass `done`, for at most 10 s
    fn wait_for<T>(
        services: &Services,
        mut receiver: tokio::sync::watch::Receiver<T>,
        done: impl Fn(&T) -> bool + Send + 'static,
    ) where
        T: Send + Sync + 'static,
    {
        let waited = services.spawn(async move {
            tokio::time::timeout(Duration::from_secs(10), receiver.wait_for(done))
                .await
                .is_ok()
        });

        assert!(block_on(waited).unwrap());
    }

    /// Waits for a task of the services from the test's thread, which isn't one of the runtime's
    fn block_on<T>(handle: tokio::task::JoinHandle<T>) -> Result<T, tokio::task::JoinError> {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(handle)
    }

    #[test]
    fn test_settings_changes_are_published_and_saved() {
        let (services, dir) = services();
        let receiver = services.settings();

        let saved = block_on(services.update_settings(|settings| settings.skip_trash = true))
            .unwrap()
            .unwrap();

        assert!(saved.skip_trash);
        assert!(receiver.borrow().skip_trash);
        let on_disk = SettingsFile::load(dir.path().join("settings.json")).unwrap();
        assert!(on_disk.settings().skip_trash);
    }

    #[test]
    fn test_analysis_resumes_when_tf2_is_closed() {
        let (services, _dir) = services();

        wait_for(&services, services.analysis_pause(), Option::is_none);
        assert_eq!(
            *services.rcon_status().borrow(),
            RconStatus::Failed("Connection refused".into())
        );
        assert_ne!(
            *services.analysis_pause().borrow(),
            Some(AnalysisPause::Tf2Running)
        );
    }

    #[test]
    fn test_backend_runs_on_the_runtime() {
        let (services, dir) = services();
        let backend = std::sync::Arc::clone(services.backend());
        let demo_dir = dir.path().to_str().unwrap().to_owned();

        let demos = block_on(services.spawn(async move {
            backend
                .get_demos_in_directory(&demo_dir, SortKey::Name, false, &[])
                .await
        }))
        .unwrap()
        .unwrap();

        assert!(demos.is_empty());
    }

    #[test]
    fn test_drop_doesnt_wait_for_tasks() {
        let (services, _dir) = services();
        services.spawn(async { tokio::time::sleep(Duration::from_secs(3600)).await });

        let start = std::time::Instant::now();
        drop(services);

        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
