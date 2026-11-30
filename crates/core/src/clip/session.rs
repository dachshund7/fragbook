//! Where a recording's frames go: a folder in RAM, `/dev/shm/fragbook-clips-<uid>/`, which
//! `tf/fragbook-clips` links to, as `startmovie` writes only under `tf/` and `/dev/shm` is the one
//! RAM folder Steam's container shares. Each recording has a session folder of its own there,
//! never used again, and holds the folder's lock for as long as it runs.

use std::{
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Write as _},
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::{Error, proc};
use crate::disk_cache::MAX_FILE_NAME;

/// The link under `tf/` that `startmovie`'s prefix goes through
pub const LINK_NAME: &str = "fragbook-clips";

/// The file a session keeps TF2's pid and start time in, for the cleanup after a crash
const PID_FILE: &str = "tf2.pid";

/// What a session folder is renamed to as it's let go: TF2 then finds its folder gone, and stops
/// the movie itself
const RELEASED: &str = ".released";

/// The start of the names of the output folder's temporary files
pub const TEMPORARY_PREFIX: &str = ".fragbook-clip-";

/// The folder in RAM of this user's recordings
#[must_use]
pub fn root() -> PathBuf {
    PathBuf::from(format!(
        "/dev/shm/fragbook-clips-{}",
        rustix::process::getuid().as_raw()
    ))
}

/// Makes `root`, or checks that it's a folder of this user's that only they can use: `/dev/shm`
/// is everyone's
fn ensure_root(root: &Path) -> Result<(), Error> {
    match DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(Error::Io(error)),
    }
    let metadata = fs::symlink_metadata(root).map_err(Error::Io)?;
    let ours = metadata.uid() == rustix::process::getuid().as_raw();
    if !metadata.is_dir() || !ours || metadata.permissions().mode() & 0o077 != 0 {
        return Err(Error::NotOurs(root.to_owned()));
    }
    Ok(())
}

/// The lock of a recording: only one runs at a time for each user, and the startup cleanup touches
/// sessions only while it can take it
pub struct Lock(File);

impl Lock {
    /// Another handle on the lock, which holds it as long as either is kept: as for a start that
    /// hands its lock to a recording, which lets go of it if it fails, and cleans up after
    ///
    /// # Errors
    /// If the file can't be opened again
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    /// Takes the lock of `root`, making the folder if it isn't there
    ///
    /// # Errors
    /// [`Error::Busy`] if another recording holds it, 200 ms on
    pub fn take(root: &Path) -> Result<Self, Error> {
        ensure_root(root)?;
        // Never deleted, so that two processes can't each lock a file of their own
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("lock"))
            .map_err(Error::Io)?;
        // A process forked meanwhile holds a copy of the file until it runs its program (the
        // guard, ffmpeg, pactl), and with it a lock just let go, for a moment
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self(file)),
                Err(TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(TryLockError::WouldBlock) => return Err(Error::Busy),
                Err(TryLockError::Error(error)) => return Err(Error::Io(error)),
            }
        }
    }
}

/// Makes `tf/fragbook-clips` a link to `root`: a link elsewhere or an empty folder there is
/// replaced, anything else is left as it is
///
/// # Errors
/// If something else is in its way, or it can't be made
pub fn link(tf_dir: &Path, root: &Path) -> Result<(), Error> {
    let path = tf_dir.join(LINK_NAME);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::Io(error)),
        Ok(metadata) if metadata.is_symlink() => {
            if fs::read_link(&path).map_err(Error::Io)? == root {
                return Ok(());
            }
            fs::remove_file(&path).map_err(Error::Io)?;
        }
        Ok(metadata) if metadata.is_dir() => {
            fs::remove_dir(&path).map_err(|_error| Error::InTheWay(path.clone()))?;
        }
        Ok(_other) => return Err(Error::InTheWay(path)),
    }
    symlink(root, &path).map_err(Error::Io)
}

/// A recording's folder
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// Where it is
    pub path: PathBuf,
    /// Its name, which `startmovie`'s prefix and `playdemo`'s path take
    pub name: String,
}

impl Session {
    /// Makes a session in `root`, with `demo.dem` a link to `demo` and `demo.vdm` holding what
    /// `vdm` makes of the session's `startmovie` prefix
    ///
    /// # Errors
    /// If it can't be made
    pub fn create(
        root: &Path,
        demo: &Path,
        vdm: impl FnOnce(&str) -> String,
    ) -> Result<Self, Error> {
        static COUNTER: AtomicU32 = AtomicU32::new(0);

        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let name = format!(
            "{millis}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = root.join(&name);
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(Error::Io)?;
        let session = Self { path, name };

        let vdm = vdm(&session.prefix());
        let made = (|| {
            symlink(demo, session.demo())?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(session.path.join("demo.vdm"))?;
            file.write_all(vdm.as_bytes())?;
            file.sync_all()
        })();
        if let Err(error) = made {
            let _ = fs::remove_dir_all(&session.path);
            return Err(Error::Io(error));
        }
        Ok(session)
    }

    /// The link to the demo, which `playdemo` is given
    #[must_use]
    pub fn demo(&self) -> PathBuf {
        self.path.join("demo.dem")
    }

    /// `startmovie`'s prefix, relative to `tf/`
    #[must_use]
    pub fn prefix(&self) -> String {
        format!("{LINK_NAME}/{}/frame", self.name)
    }

    /// Renames the session away, letting TF2 go: its next frame or append to the sound fails,
    /// and it stops the movie itself. Returns where it is now, for [`delete`].
    #[must_use]
    pub fn rename_away(&self) -> PathBuf {
        rename_away(&self.path)
    }
}

/// Keeps TF2's pid and start time in the session at `session`, for the cleanup after a crash
///
/// # Errors
/// If it can't be written
pub fn write_pid(session: &Path, pid: u32, start_time: u64) -> io::Result<()> {
    fs::write(session.join(PID_FILE), format!("{pid} {start_time}\n"))
}

/// Renames the session at `path` away, unless it was already, and returns where it is now
fn rename_away(path: &Path) -> PathBuf {
    if path.to_string_lossy().ends_with(RELEASED) {
        return path.to_owned();
    }
    let mut released = path.as_os_str().to_owned();
    released.push(RELEASED);
    let released = PathBuf::from(released);
    if let Err(error) = fs::rename(path, &released)
        && error.kind() != io::ErrorKind::NotFound
    {
        log::warn!("couldn't rename {}: {error}", path.display());
    }
    released
}

/// Deletes a session renamed away
pub fn delete(released: &Path) {
    // A frame in flight can land in it as it's deleted
    for _ in 0..20 {
        match fs::remove_dir_all(released) {
            Ok(()) => return,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(_not_empty) => thread::sleep(Duration::from_millis(50)),
        }
    }
    log::warn!("couldn't delete {}", released.display());
}

/// After a crash: lets go of the sessions left in `root`, continuing the TF2 each recorded if it's
/// still stopped, and deletes the temporary files in `output_dir`. Only if no recording runs, as
/// it can take the lock.
pub fn clean_up(root: &Path, output_dir: &Path) {
    // Nothing recorded since the machine started: nothing is made at startup
    if fs::symlink_metadata(root).is_err() {
        return;
    }
    let Ok(_lock) = Lock::take(root) else {
        return;
    };
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            log::info!("letting go of an old recording's {}", path.display());
            let pid = fs::read_to_string(path.join(PID_FILE)).ok();
            delete(&rename_away(&path));
            if let Some((pid, start_time)) = pid.as_deref().and_then(parse_pid) {
                proc::continue_if_stopped(pid, start_time);
            }
        }
    }
    if let Ok(entries) = fs::read_dir(output_dir) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with(TEMPORARY_PREFIX)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn parse_pid(text: &str) -> Option<(u32, u64)> {
    let (pid, start_time) = text.trim().split_once(' ')?;
    Some((pid.parse().ok()?, start_time.parse().ok()?))
}

/// A temporary file of the output folder's, which [`clean_up`] deletes after a crash
#[must_use]
pub fn temporary(output_dir: &Path, extension: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    output_dir.join(format!(
        "{TEMPORARY_PREFIX}{}-{}.{extension}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

/// The name of a clip of `stem` from `start`, the `n`th by that name, with `stem` cut short where
/// the name would be longer than a file's can be, as a demo's can be as long itself
#[must_use]
pub fn output_name(stem: &str, start: u32, n: u32) -> String {
    let suffix = if n <= 1 {
        format!("-{start}.mp4")
    } else {
        format!("-{start} ({n}).mp4")
    };
    let end = stem.floor_char_boundary(MAX_FILE_NAME.saturating_sub(suffix.len()));
    format!("{}{suffix}", stem.get(..end).unwrap_or_default())
}

/// Gives `temporary` the first name for a clip of `stem` from `start` that no file in `dir` has,
/// never replacing one
///
/// # Errors
/// If it can't be named
pub fn place(temporary: &Path, dir: &Path, stem: &str, start: u32) -> io::Result<PathBuf> {
    for n in 1..10_000 {
        let path = dir.join(output_name(stem, start, n));
        if rename_new(temporary, &path)? {
            return Ok(path);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "every name is taken",
    ))
}

/// Renames `from` to `to` unless a file is there, which it never replaces: `false` then
///
/// # Errors
/// If it can't be renamed
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<bool> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::EXIST) => Ok(false),
        // A file system without it
        Err(rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS) => match fs::hard_link(from, to) {
            Ok(()) => {
                fs::remove_file(from)?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        },
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lock() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clips");
        let lock = Lock::take(&root).unwrap();
        assert_eq!(
            fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(matches!(Lock::take(&root), Err(Error::Busy)));
        drop(lock);
        // Another test's child process may hold it a moment: forked, it has the lock's file until
        // it runs its program
        assert!(crate::tests::eventually(|| Lock::take(&root).is_ok()));
    }

    /// A copy of the lock holds it until both are let go
    #[test]
    fn test_lock_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clips");
        let lock = Lock::take(&root).unwrap();
        let copy = lock.try_clone().unwrap();
        drop(lock);
        assert!(matches!(Lock::take(&root), Err(Error::Busy)));
        drop(copy);
        assert!(crate::tests::eventually(|| Lock::take(&root).is_ok()));
    }

    /// A rename to a name that's taken leaves both files as they were
    #[test]
    fn test_rename_new() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        fs::write(&from, "from").unwrap();
        fs::write(&to, "to").unwrap();
        assert!(!rename_new(&from, &to).unwrap());
        assert_eq!(fs::read_to_string(&from).unwrap(), "from");
        assert_eq!(fs::read_to_string(&to).unwrap(), "to");

        let free = dir.path().join("free");
        assert!(rename_new(&from, &free).unwrap());
        assert!(!from.exists());
        assert_eq!(fs::read_to_string(&free).unwrap(), "from");
    }

    /// A folder others could use isn't taken
    #[test]
    fn test_root_others_can_use() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clips");
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(Lock::take(&root), Err(Error::NotOurs(_))));

        let linked = dir.path().join("linked");
        symlink(dir.path(), &linked).unwrap();
        assert!(matches!(Lock::take(&linked), Err(Error::NotOurs(_))));
    }

    #[test]
    fn test_link() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clips");
        let tf = dir.path().join("tf");
        fs::create_dir(&tf).unwrap();
        let path = tf.join(LINK_NAME);

        link(&tf, &root).unwrap();
        assert_eq!(fs::read_link(&path).unwrap(), root);
        link(&tf, &root).unwrap();

        // Elsewhere, or an empty folder
        fs::remove_file(&path).unwrap();
        symlink(&tf, &path).unwrap();
        link(&tf, &root).unwrap();
        assert_eq!(fs::read_link(&path).unwrap(), root);
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        link(&tf, &root).unwrap();
        assert_eq!(fs::read_link(&path).unwrap(), root);

        // A folder with something in it, or a file
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("x"), "").unwrap();
        assert!(matches!(link(&tf, &root), Err(Error::InTheWay(_))));
        fs::remove_dir_all(&path).unwrap();
        fs::write(&path, "").unwrap();
        assert!(matches!(link(&tf, &root), Err(Error::InTheWay(_))));
    }

    #[test]
    fn test_session() {
        let dir = tempfile::tempdir().unwrap();
        let demo = dir.path().join("a.dem");
        fs::write(&demo, "demo").unwrap();
        let session = Session::create(dir.path(), &demo, |prefix| format!("vdm {prefix}")).unwrap();
        assert_eq!(fs::read_to_string(session.demo()).unwrap(), "demo");
        assert_eq!(
            fs::read_to_string(session.path.join("demo.vdm")).unwrap(),
            format!("vdm fragbook-clips/{}/frame", session.name)
        );
        assert_eq!(
            session.prefix(),
            format!("fragbook-clips/{}/frame", session.name)
        );
        let other = Session::create(dir.path(), &demo, |prefix| format!("vdm {prefix}")).unwrap();
        assert_ne!(session, other);

        let released = session.rename_away();
        assert!(!session.path.exists());
        assert!(released.exists());
        delete(&released);
        assert!(!released.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn test_clean_up() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clips");
        let output = dir.path().join("out");
        fs::create_dir(&output).unwrap();
        ensure_root(&root).unwrap();
        let demo = dir.path().join("a.dem");
        fs::write(&demo, "").unwrap();
        let session = Session::create(&root, &demo, |_| String::new()).unwrap();
        fs::write(session.path.join("frame0000.tga"), "").unwrap();
        let temporary = temporary(&output, "mkv");
        fs::write(&temporary, "").unwrap();
        fs::write(output.join("a-1.mp4"), "").unwrap();

        // Not while a recording runs
        let lock = Lock::take(&root).unwrap();
        clean_up(&root, &output);
        assert!(session.path.exists());
        drop(lock);

        // Another test's child process may hold the lock a moment, as in `test_lock`
        assert!(crate::tests::eventually(|| {
            clean_up(&root, &output);
            !session.path.exists()
        }));
        assert!(!temporary.exists());
        assert!(output.join("a-1.mp4").exists());
        assert!(root.join("lock").exists());
    }

    #[test]
    fn test_place() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a-312.mp4"), "old").unwrap();
        let temporary = temporary(dir.path(), "mp4");
        fs::write(&temporary, "new").unwrap();
        let placed = place(&temporary, dir.path(), "a", 312).unwrap();
        assert_eq!(placed, dir.path().join("a-312 (2).mp4"));
        assert_eq!(fs::read_to_string(&placed).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(dir.path().join("a-312.mp4")).unwrap(),
            "old"
        );
        assert!(!temporary.exists());
    }

    /// A clip of a demo whose name is as long as a name can be is named, with the demo's name cut
    /// short, at a character's end
    #[test]
    fn test_place_with_a_long_name() {
        let dir = tempfile::tempdir().unwrap();
        // The first name has room for 240 bytes of it, which ends inside the "é"
        let stem = format!("{}é{}", "a".repeat(239), "b".repeat(14));
        assert_eq!(stem.len(), 255);
        let mut names = Vec::new();
        for _ in 0..2 {
            let temporary = temporary(dir.path(), "mp4");
            fs::write(&temporary, "clip").unwrap();
            let placed = place(&temporary, dir.path(), &stem, 4_000_000_000).unwrap();
            names.push(placed.file_name().unwrap().to_str().unwrap().to_owned());
        }
        assert_eq!(
            names,
            [
                format!("{}-4000000000.mp4", "a".repeat(239)),
                format!("{}-4000000000 (2).mp4", "a".repeat(236)),
            ]
        );
        assert!(names.iter().all(|name| name.len() <= MAX_FILE_NAME));
    }

    /// Nothing is made where nothing was recorded
    #[test]
    fn test_clean_up_makes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clips");
        clean_up(&root, dir.path());
        assert!(!root.exists());
    }

    #[test]
    fn test_parse_pid() {
        assert_eq!(parse_pid("1234 98765\n"), Some((1234, 98765)));
        assert_eq!(parse_pid("1234"), None);
    }
}
