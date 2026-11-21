//! Watching the library's folders, so that a demo TF2 records, or a file changed outside the app,
//! shows without anyone asking
//!
//! Each folder has a `gio::FileMonitor` (they don't go into the folders inside, and neither does
//! the library). A change that can change the library sends [`Msg::FolderChanged`], and the model
//! scans once the folders have settled. A drive mounted or unmounted does too, as it can bring a
//! folder back or take it away. Without a monitor, as on a share that has none, the scans when
//! the window comes back into focus and the Refresh action keep the library current.

use std::{cell::Cell, collections::HashMap, ffi::OsStr, path::Path, rc::Rc};

use async_channel::Sender;
use fragbook_app::{screens::Msg, settings::DemoDir};
use gtk::{gio, prelude::*};

pub struct FolderWatch {
    sender: Sender<Msg>,
    /// The folders last asked for, which a folder that can't be watched stays in, so that it's
    /// tried again only once they change
    folders: Vec<String>,
    monitors: HashMap<String, gio::FileMonitor>,
    /// Set when a drive was mounted or unmounted: a monitor of a folder that a drive is mounted
    /// over watches the folder under it, so they're all made again
    stale: Rc<Cell<bool>>,
    /// Kept for its signals, which it only sends while it lives
    _volumes: gio::VolumeMonitor,
}

impl FolderWatch {
    pub fn new(sender: Sender<Msg>) -> Self {
        let volumes = gio::VolumeMonitor::get();
        let stale = Rc::new(Cell::new(false));
        let changed = {
            let sender = sender.clone();
            let stale = Rc::clone(&stale);
            move |_volumes: &gio::VolumeMonitor, _mount: &gio::Mount| {
                stale.set(true);
                let _closed = sender.try_send(Msg::FolderChanged);
            }
        };
        volumes.connect_mount_added(changed.clone());
        volumes.connect_mount_removed(changed);

        Self {
            sender,
            folders: Vec::new(),
            monitors: HashMap::new(),
            stale,
            _volumes: volumes,
        }
    }

    /// Watches these folders, and no others. The same folders as last time change nothing, unless
    /// a drive was mounted or unmounted since.
    pub fn set_folders(&mut self, folders: &[DemoDir]) {
        let same = folders.iter().map(|folder| &folder.path).eq(&self.folders);
        if same && !self.stale.get() {
            return;
        }
        self.folders = folders.iter().map(|folder| folder.path.clone()).collect();
        if self.stale.replace(false) {
            for monitor in self.monitors.values() {
                monitor.cancel();
            }
            self.monitors.clear();
        }
        self.monitors.retain(|path, monitor| {
            let keep = folders.iter().any(|folder| &folder.path == path);
            if !keep {
                monitor.cancel();
            }
            keep
        });

        for folder in folders {
            if self.monitors.contains_key(&folder.path) {
                continue;
            }
            match gio::File::for_path(&folder.path)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            {
                Ok(monitor) => {
                    let sender = self.sender.clone();
                    let root = folder.path.clone();
                    monitor.connect_changed(move |_monitor, file, other_file, event| {
                        let file = file.path();
                        let other = other_file.and_then(gio::File::path);
                        if changes_library(event, file.as_deref(), other.as_deref(), &root) {
                            let _closed = sender.try_send(Msg::FolderChanged);
                        }
                    });
                    self.monitors.insert(folder.path.clone(), monitor);
                }
                Err(error) => log::warn!("Could not watch {}: {error}", folder.path),
            }
        }
    }
}

/// Whether a change in the folder at `root` can change the library: one to a demo or a sidecar,
/// by either of a rename's names, as another instance writes a sidecar to a temporary file and
/// renames it, or to the folder itself, as when it's removed. A change to a file's attributes
/// alone doesn't.
fn changes_library(
    event: gio::FileMonitorEvent,
    file: Option<&Path>,
    other_file: Option<&Path>,
    root: &str,
) -> bool {
    let counts = |path: &Path| {
        path == Path::new(root)
            || path.extension().is_some_and(|extension| {
                [OsStr::new("dem"), OsStr::new("json")].contains(&extension)
            })
    };
    event != gio::FileMonitorEvent::AttributeChanged
        && (file.is_some_and(counts) || other_file.is_some_and(counts))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use gtk::gio::FileMonitorEvent;

    use super::changes_library;

    #[test]
    fn test_changes_library() {
        let path = Path::new;
        let changes = |event, file, other| changes_library(event, file, other, "/demos");
        assert!(changes(
            FileMonitorEvent::Created,
            Some(path("/demos/a.dem")),
            None
        ));
        assert!(changes(
            FileMonitorEvent::Changed,
            Some(path("/demos/a.json")),
            None
        ));
        assert!(changes(
            FileMonitorEvent::Renamed,
            Some(path("/demos/.a.json.tmp")),
            Some(path("/demos/a.json"))
        ));
        assert!(changes(
            FileMonitorEvent::Deleted,
            Some(path("/demos")),
            None
        ));
        assert!(!changes(
            FileMonitorEvent::Created,
            Some(path("/demos/notes.txt")),
            None
        ));
        assert!(!changes(
            FileMonitorEvent::AttributeChanged,
            Some(path("/demos/a.dem")),
            None
        ));
    }
}
