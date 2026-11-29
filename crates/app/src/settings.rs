//! The native apps' settings, in a JSON file in the configuration directory
//!
//! Debug builds keep their own file (`settings-dev.json`), as dev and release builds of DemoMan
//! kept their own webview storage. The keys are those DemoMan stored, so that importing its
//! settings maps one to one, plus `colorScheme`, which it didn't have (it was always dark), and
//! `clipResolution`, the clip dialog's last pick (`window`, `1080p` or `720p`):
//!
//! ```json
//! {
//!   "backgroundAnalysis": true,
//!   "clipResolution": "window",
//!   "colorScheme": "system",
//!   "demoDirs": [{ "path": "/home/me/tf/demos", "label": "My demos" }],
//!   "preferredPlayOption": "rcon",
//!   "rconPassword": "aB3dE5gH7j",
//!   "skipTrash": false,
//!   "version": 1
//! }
//! ```
//!
//! The file holds the RCON password, and a new one would mean new launch options for TF2, so it
//! is never overwritten in a way that loses what it held:
//!
//! - It's read field by field: one that is missing or invalid falls back to its default without
//!   the others, and keys this version doesn't know are written back as they were. Before a field
//!   that was there but invalid is overwritten, the file is copied aside
//!   (`settings.json.invalid-…`), and so is a newer version's file before this one writes it in
//!   its own layout (`settings.json.v2-…`). A newer version's file isn't written at all until a
//!   setting changes. `demoDirs` is also read in DemoMan's form, an object of labels by path.
//! - A file that isn't a JSON object is moved aside (`settings.json.corrupt-…`), and the settings
//!   start over. Copies never replace a file.
//! - Several instances share the file (each `.dem` opened starts one), so each change is applied
//!   to the file as it is on disk, under a lock (`settings.json.lock`) that covers reading,
//!   moving aside and writing.
//!
//! A new file is marked as a first launch (`"firstLaunch": true`) until the UI has asked whether
//! to import DemoMan's settings, so that a launch that ends before the answer asks again.

use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use fragbook_core::{paths, write_private_atomically};
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, json};

use crate::{clip::ClipResolution, play::PlayOption};

/// The version of the file's layout that this version writes
pub const VERSION: u64 = 1;

/// A folder of demos, as the folder list shows it
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemoDir {
    pub path: String,
    /// A short name for the folder
    pub label: String,
}

impl DemoDir {
    /// The folder at `path`, labeled with its own name, for one whose label is missing
    fn labeled_by_name(path: String) -> Self {
        let label = Path::new(&path)
            .file_name()
            .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());

        Self { path, label }
    }
}

/// Whether the app looks light or dark
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorScheme {
    /// As the system prefers, and light if it has no preference
    #[default]
    System,
    Light,
    Dark,
}

impl ColorScheme {
    /// In the order the settings offer them
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "Follow System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scheme| scheme.key() == key)
    }
}

/// The RCON password, which `Debug` doesn't show, so that the settings and the messages that hold
/// it can be logged. Text made from it, as TF2's launch options, holds it as it is.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<String> for Password {
    fn from(password: String) -> Self {
        Self(password)
    }
}

impl From<&str> for Password {
    fn from(password: &str) -> Self {
        Self(password.to_owned())
    }
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(…)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// In the order they were added
    pub demo_dirs: Vec<DemoDir>,
    pub rcon_password: Password,
    /// Delete demos for good rather than moving them to the trash
    pub skip_trash: bool,
    pub preferred_play_option: PlayOption,
    /// Analyze the demos of each folder listed in the background
    pub background_analysis: bool,
    pub color_scheme: ColorScheme,
    /// The size the clip dialog records at, as it was last picked
    pub clip_resolution: ClipResolution,
    /// Set from the first launch until the user has been asked whether to import DemoMan's
    /// settings. The RCON monitor doesn't ping meanwhile: with TF2 running on DemoMan's password,
    /// each ping with the new random one would be a failed login.
    pub first_launch: bool,
}

impl Settings {
    /// The settings of a first launch, with a new random RCON password
    #[must_use]
    pub fn new() -> Self {
        Self {
            demo_dirs: Vec::new(),
            rcon_password: random_password(),
            skip_trash: false,
            preferred_play_option: PlayOption::Rcon,
            background_analysis: true,
            color_scheme: ColorScheme::System,
            clip_resolution: ClipResolution::Window,
            first_launch: true,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

/// The settings found in DemoMan's storage (`demoman_import`, on Linux). Those it didn't have, or had in a form Fragbook
/// doesn't understand, are `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub demo_dirs: Option<Vec<DemoDir>>,
    pub rcon_password: Option<Password>,
    pub skip_trash: Option<bool>,
    pub preferred_play_option: Option<PlayOption>,
    pub background_analysis: Option<bool>,
}

impl Imported {
    /// Whether no setting was found
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Replaces the settings in `settings` that were found
    pub fn apply_to(self, settings: &mut Settings) {
        let Self {
            demo_dirs,
            rcon_password,
            skip_trash,
            preferred_play_option,
            background_analysis,
        } = self;

        if let Some(demo_dirs) = demo_dirs {
            settings.demo_dirs = Vec::new();
            for dir in demo_dirs {
                add_demo_dir(settings, dir);
            }
        }
        if let Some(rcon_password) = rcon_password {
            settings.rcon_password = rcon_password;
        }
        if let Some(skip_trash) = skip_trash {
            settings.skip_trash = skip_trash;
        }
        if let Some(preferred_play_option) = preferred_play_option {
            settings.preferred_play_option = preferred_play_option;
        }
        if let Some(background_analysis) = background_analysis {
            settings.background_analysis = background_analysis;
        }
    }
}

/// A change the user makes to the settings, as data, so that the screens' tests can check it
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsChange {
    /// Adds a folder at the end of the list
    AddDemoDir(DemoDir),
    RemoveDemoDir {
        path: String,
    },
    RconPassword(Password),
    SkipTrash(bool),
    PreferredPlayOption(PlayOption),
    BackgroundAnalysis(bool),
    ColorScheme(ColorScheme),
    ClipResolution(ClipResolution),
    /// Ends the first launch: DemoMan's settings are imported, or else TF2's demo folder is
    /// added if it isn't listed. Nothing changes if it has ended already, as when another instance
    /// asked too and was answered first: the settings may have changed since.
    EndFirstLaunch {
        import: Option<Imported>,
        tf2_demo_dir: Option<DemoDir>,
    },
}

impl SettingsChange {
    /// Makes the change to `settings`. Adding a folder that's listed already does nothing.
    pub fn apply(self, settings: &mut Settings) {
        let add = add_demo_dir;

        match self {
            Self::AddDemoDir(dir) => add(settings, dir),
            Self::RemoveDemoDir { path } => settings.demo_dirs.retain(|dir| dir.path != path),
            Self::RconPassword(password) => settings.rcon_password = password,
            Self::SkipTrash(skip_trash) => settings.skip_trash = skip_trash,
            Self::PreferredPlayOption(option) => settings.preferred_play_option = option,
            Self::BackgroundAnalysis(enabled) => settings.background_analysis = enabled,
            Self::ColorScheme(scheme) => settings.color_scheme = scheme,
            Self::ClipResolution(resolution) => settings.clip_resolution = resolution,
            Self::EndFirstLaunch { .. } if !settings.first_launch => {}
            Self::EndFirstLaunch {
                import,
                tf2_demo_dir,
            } => {
                if let Some(import) = import {
                    import.apply_to(settings);
                } else if let Some(dir) = tf2_demo_dir {
                    add(settings, dir);
                }
                settings.first_launch = false;
            }
        }
    }
}

/// Adds `dir` at the end of the folders, its path normalized (`normalize_folder`), unless a folder
/// with that path is listed already, as `/tf/demos/` is when `/tf/demos` is
fn add_demo_dir(settings: &mut Settings, mut dir: DemoDir) {
    dir.path = fragbook_core::library::normalize_folder(&dir.path);
    if !has_folder(&settings.demo_dirs, &dir.path) {
        settings.demo_dirs.push(dir);
    }
}

/// Whether one of `demo_dirs` is the folder `path`, once both are normalized
/// (`normalize_folder`), as `/tf/demos/` is `/tf/demos`
#[must_use]
pub(crate) fn has_folder(demo_dirs: &[DemoDir], path: &str) -> bool {
    let path = fragbook_core::library::normalize_folder(path);
    demo_dirs
        .iter()
        .any(|dir| fragbook_core::library::normalize_folder(&dir.path) == path)
}

/// A new RCON password: 10 random letters and digits
#[must_use]
pub fn random_password() -> Password {
    const ALPHABET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    const LEN: usize = 10;

    let mut password = String::with_capacity(LEN);
    while password.len() < LEN {
        let mut bytes = [0; 2 * LEN];
        if let Err(error) = getrandom::fill(&mut bytes) {
            // The operating system's random numbers are never unavailable in practice
            log::error!("Could not get random numbers: {error}");
            return "fragbook".into();
        }
        // 248 is the largest multiple of 62 a byte holds, so that every character is as likely
        password.extend(
            bytes
                .iter()
                .filter(|&&byte| byte < 248)
                .filter_map(|&byte| ALPHABET.get(usize::from(byte % 62)))
                .map(|&byte| char::from(byte))
                .take(LEN - password.len()),
        );
    }

    password.into()
}

/// TF2's own demo folder, `<TF2>/tf/demos`, if Steam has TF2 and the folder exists
#[must_use]
pub fn tf2_demo_dir() -> Option<DemoDir> {
    let tf2_dir = fragbook_core::steam::get_tf2_dir().ok()?;
    let path = Path::new(&tf2_dir).join("tf").join("demos");

    path.is_dir().then(|| DemoDir {
        path: path.to_string_lossy().into_owned(),
        label: "TF2 demos".into(),
    })
}

/// The path of the settings file of this build
///
/// # Errors
/// If the platform has no configuration directory for the user
pub fn default_path() -> Result<PathBuf, paths::UnknownDir> {
    let file_name = if cfg!(debug_assertions) {
        "settings-dev.json"
    } else {
        "settings.json"
    };

    Ok(paths::config_dir()?.join(file_name))
}

/// The settings, and the file they're kept in
#[derive(Debug)]
pub struct SettingsFile {
    path: PathBuf,
    settings: Settings,
    /// Where [`Self::load`] moved a file that wasn't a JSON object
    moved_aside: Option<PathBuf>,
}

/// The fields of a file that weren't usable
#[derive(Debug, Default)]
struct Problems {
    missing: Vec<&'static str>,
    /// There, but of the wrong type or value
    invalid: Vec<&'static str>,
}

/// The result of reading the file
enum Read {
    /// It holds a JSON object, of the layout `version`
    Object {
        settings: Settings,
        object: Map<String, Value>,
        version: u64,
        problems: Problems,
        bytes: Vec<u8>,
    },
    Missing,
    /// It wasn't a JSON object, and was moved to this path
    MovedAside(PathBuf),
}

impl SettingsFile {
    /// Reads the settings from the file at `path`
    ///
    /// Settings that are missing, as on a first launch, or invalid are written at once with
    /// their defaults, so that the random RCON password stays the same, unless the file is a
    /// newer version's.
    ///
    /// # Errors
    /// If the file can't be read, or a corrupt file can't be moved aside. Failing to write the
    /// defaults is only logged.
    pub fn load(path: PathBuf) -> io::Result<Self> {
        let lock = lock(&path);
        if lock.is_some() {
            remove_temporary_files(&path);
        }

        let mut moved_aside = None;
        let (settings, write) = match read(&path, &Settings::new())? {
            Read::Object {
                settings,
                version,
                problems,
                ..
            } => {
                log_problems(&path, &problems);
                let complete = problems.missing.is_empty() && problems.invalid.is_empty();
                (settings, version <= VERSION && !complete)
            }
            Read::Missing => (Settings::new(), true),
            Read::MovedAside(aside) => {
                moved_aside = Some(aside);
                let settings = Settings {
                    first_launch: false,
                    ..Settings::new()
                };
                (settings, true)
            }
        };
        let mut file = Self {
            path,
            settings,
            moved_aside,
        };

        if write && let Err(error) = file.update_locked(|_settings| {}) {
            log::error!("Could not write {}: {error}", file.path.display());
        }
        #[cfg(unix)]
        make_private(&file.path);
        drop(lock);

        Ok(file)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub const fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Where [`Self::load`] moved the file, if it wasn't a JSON object, so that the UI can say
    /// where the old settings are
    #[must_use]
    pub fn moved_aside(&self) -> Option<&Path> {
        self.moved_aside.as_deref()
    }

    /// Applies `change` to the settings in the file as they are now, which another instance may
    /// have changed, and writes them. Invalid fields in the file keep this instance's values.
    ///
    /// # Errors
    /// If the file can't be read or written, or a corrupt one moved aside. The settings stay as
    /// they were then.
    pub fn update(&mut self, change: impl FnOnce(&mut Settings)) -> io::Result<()> {
        let lock = lock(&self.path);
        let result = self.update_locked(change);
        drop(lock);

        result
    }

    /// [`Self::update`], with the lock held, or none to be had
    fn update_locked(&mut self, change: impl FnOnce(&mut Settings)) -> io::Result<()> {
        let (mut settings, mut object) = match read(&self.path, &self.settings)? {
            Read::Object {
                settings,
                object,
                version,
                problems,
                bytes,
            } => {
                if version > VERSION {
                    keep_copy(&self.path, &bytes, &format!("v{version}"))?;
                } else if !problems.invalid.is_empty() {
                    keep_copy(&self.path, &bytes, "invalid")?;
                }
                (settings, object)
            }
            Read::Missing | Read::MovedAside(_) => (self.settings.clone(), Map::new()),
        };
        change(&mut settings);

        write_fields(&mut object, &settings);
        let mut bytes = serde_json::to_vec_pretty(&object).map_err(io::Error::other)?;
        bytes.push(b'\n');

        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        write_private_atomically(&self.path, &bytes)?;
        self.settings = settings;

        Ok(())
    }
}

/// The path next to `path` with `.suffix` after its name
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".");
    name.push(suffix);

    path.with_file_name(name)
}

/// Locks the settings file at `path` against other instances, until the lock is dropped. Without
/// a lock, as on a file system that has none, the settings are used anyway.
fn lock(path: &Path) -> Option<File> {
    let lock_path = sibling(path, "lock");
    let lock = || -> io::Result<File> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;
        file.lock()?;

        Ok(file)
    };

    lock()
        .inspect_err(|error| log::warn!("Could not lock {}: {error}", lock_path.display()))
        .ok()
}

/// Removes what interrupted writes of the settings file at `path` left behind, which may hold
/// the password. Only with the lock held: then no other instance is writing.
fn remove_temporary_files(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let name = name.to_string_lossy();
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if fragbook_core::is_temporary_of(&file_name, &name)
            && let Err(error) = fs::remove_file(entry.path())
        {
            log::warn!("Could not remove {file_name}: {error}");
        }
    }
}

/// Makes the settings file at `path` readable only by its owner, if others could read it, as
/// one written before the settings were written privately, which a complete file isn't again
/// until a setting changes. Failing is only logged.
#[cfg(unix)]
fn make_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    let mode = metadata.permissions().mode();
    if mode & 0o077 != 0
        && let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o700))
    {
        log::warn!("Could not make {} private: {error}", path.display());
    }
}

/// Writes `bytes`, the settings file at `path` as it was, to a new file next to it named after
/// `kind` and the time, and returns its path. It never replaces a file. As the settings file, the
/// copy holds the password, so on Unix only its owner may read it.
fn keep_copy(path: &Path, bytes: &[u8], kind: &str) -> io::Result<PathBuf> {
    static COPIES: AtomicU64 = AtomicU64::new(0);

    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    loop {
        let copy = sibling(
            path,
            &format!(
                "{kind}-{time}-{}-{}",
                process::id(),
                COPIES.fetch_add(1, Ordering::Relaxed)
            ),
        );

        match fragbook_core::private_options()
            .write(true)
            .create_new(true)
            .open(&copy)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.sync_all()?;
                log::warn!("Kept a copy of {} as {}", path.display(), copy.display());

                return Ok(copy);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}

/// Logs what [`read`] found wrong with the fields of the file at `path`, once a launch, as the
/// load reads it: each change reads the file again. A field missing is no fault, as one this
/// version added is missing from an older version's file, while an invalid one has the file
/// copied aside before it's written.
fn log_problems(path: &Path, problems: &Problems) {
    if !problems.missing.is_empty() {
        log::info!(
            "Settings missing from {} use their defaults: {:?}",
            path.display(),
            problems.missing
        );
    }
    if !problems.invalid.is_empty() {
        log::warn!(
            "Settings in {} are invalid and use their defaults: {:?}",
            path.display(),
            problems.invalid
        );
    }
}

/// Reads the file at `path`, with `fallback`'s values for fields that are missing or invalid,
/// which it lists as its problems
fn read(path: &Path, fallback: &Settings) -> io::Result<Read> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Read::Missing),
        Err(error) => return Err(error),
    };

    let Ok(Value::Object(object)) = serde_json::from_slice(&bytes) else {
        log::error!("{} isn't a JSON object", path.display());
        let aside = keep_copy(path, &bytes, "corrupt")?;
        fs::remove_file(path)?;

        return Ok(Read::MovedAside(aside));
    };

    let version = object.get("version").and_then(Value::as_u64).unwrap_or(1);
    let (settings, problems) = parse(&object, &bytes, fallback);

    Ok(Read::Object {
        settings,
        object,
        version,
        problems,
        bytes,
    })
}

/// The settings in `object`, parsed from `bytes`, with `fallback`'s values for the fields that
/// are missing or invalid
fn parse(object: &Map<String, Value>, bytes: &[u8], fallback: &Settings) -> (Settings, Problems) {
    let mut problems = Problems::default();

    let rcon_password = field(object, "rconPassword", Value::as_str, &mut problems);
    let skip_trash = field(object, "skipTrash", Value::as_bool, &mut problems);
    let preferred_play_option = field(
        object,
        "preferredPlayOption",
        |value| value.as_str().and_then(PlayOption::from_key),
        &mut problems,
    );
    let background_analysis = field(object, "backgroundAnalysis", Value::as_bool, &mut problems);
    let color_scheme = field(
        object,
        "colorScheme",
        |value| value.as_str().and_then(ColorScheme::from_key),
        &mut problems,
    );
    let clip_resolution = field(
        object,
        "clipResolution",
        |value| value.as_str().and_then(ClipResolution::from_key),
        &mut problems,
    );

    // From the text rather than `object`, whose keys are sorted: DemoMan's form is an object
    let demo_dirs = if object.contains_key("demoDirs") {
        let dirs = serde_json::from_slice::<TopLevel>(bytes)
            .ok()
            .and_then(|TopLevel(dirs)| dirs);
        match dirs {
            Some(DemoDirs::Folders(dirs, all_valid)) => {
                if !all_valid {
                    problems.invalid.push("demoDirs");
                }
                Some(dirs)
            }
            Some(DemoDirs::NotFolders) | None => {
                problems.invalid.push("demoDirs");
                None
            }
        }
    } else {
        problems.missing.push("demoDirs");
        None
    };

    let settings = Settings {
        demo_dirs: demo_dirs.unwrap_or_else(|| fallback.demo_dirs.clone()),
        rcon_password: rcon_password.map_or_else(|| fallback.rcon_password.clone(), Password::from),
        skip_trash: skip_trash.unwrap_or(fallback.skip_trash),
        preferred_play_option: preferred_play_option.unwrap_or(fallback.preferred_play_option),
        background_analysis: background_analysis.unwrap_or(fallback.background_analysis),
        color_scheme: color_scheme.unwrap_or(fallback.color_scheme),
        clip_resolution: clip_resolution.unwrap_or(fallback.clip_resolution),
        // Not a problem when missing: only a new file has it
        first_launch: object
            .get("firstLaunch")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };

    (settings, problems)
}

/// The field `key` of `object` as `convert` reads it, if it's there and `convert` can, else
/// none, noting the problem
fn field<'a, T>(
    object: &'a Map<String, Value>,
    key: &'static str,
    convert: impl FnOnce(&'a Value) -> Option<T>,
    problems: &mut Problems,
) -> Option<T> {
    let Some(value) = object.get(key) else {
        problems.missing.push(key);
        return None;
    };
    let converted = convert(value);
    if converted.is_none() {
        problems.invalid.push(key);
    }
    converted
}

/// The `demoDirs` of a settings file, if it has them
struct TopLevel(Option<DemoDirs>);

impl<'de> Deserialize<'de> for TopLevel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TopLevelVisitor;

        impl<'de> Visitor<'de> for TopLevelVisitor {
            type Value = TopLevel;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut demo_dirs = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "demoDirs" {
                        demo_dirs = Some(map.next_value::<DemoDirs>()?);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }

                Ok(TopLevel(demo_dirs))
            }
        }

        deserializer.deserialize_map(TopLevelVisitor)
    }
}

/// Demo folders as JSON, in the order it lists them: an array of `{ path, label }` objects, or
/// DemoMan's object of labels by path. A folder without a label is labeled with its name, and
/// entries without a path are left out.
enum DemoDirs {
    /// The folders, and whether every entry was valid
    Folders(Vec<DemoDir>, bool),
    /// Neither an array nor an object
    NotFolders,
}

/// The demo folders in `json`, in DemoMan's form or the settings file's, and whether every entry
/// was valid
#[cfg(target_os = "linux")]
pub(crate) fn demo_dirs_from_json(json: &str) -> Option<(Vec<DemoDir>, bool)> {
    match serde_json::from_str(json).ok()? {
        DemoDirs::Folders(dirs, all_valid) => Some((dirs, all_valid)),
        DemoDirs::NotFolders => None,
    }
}

impl<'de> Deserialize<'de> for DemoDirs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DirsVisitor;

        /// The folder at `path` with `label`, if it's a string. Whether it was valid comes second.
        fn with_label(path: String, label: Option<&Value>) -> (DemoDir, bool) {
            match label {
                Some(Value::String(label)) => (
                    DemoDir {
                        path,
                        label: label.clone(),
                    },
                    true,
                ),
                None => (DemoDir::labeled_by_name(path), true),
                Some(_label) => (DemoDir::labeled_by_name(path), false),
            }
        }

        impl<'de> Visitor<'de> for DirsVisitor {
            type Value = DemoDirs;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("demo folders")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let (mut dirs, mut all_valid) = (Vec::new(), true);
                while let Some(entry) = seq.next_element::<Value>()? {
                    match entry.get("path").and_then(Value::as_str) {
                        Some(path) => {
                            let (dir, valid) = with_label(path.to_owned(), entry.get("label"));
                            dirs.push(dir);
                            all_valid &= valid;
                        }
                        None => all_valid = false,
                    }
                }

                Ok(DemoDirs::Folders(dirs, all_valid))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let (mut dirs, mut all_valid) = (Vec::new(), true);
                while let Some((path, label)) = map.next_entry::<String, Value>()? {
                    let (dir, valid) = with_label(path, Some(&label));
                    dirs.push(dir);
                    all_valid &= valid;
                }

                Ok(DemoDirs::Folders(dirs, all_valid))
            }

            fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
                Ok(DemoDirs::NotFolders)
            }

            fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
                Ok(DemoDirs::NotFolders)
            }

            fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
                Ok(DemoDirs::NotFolders)
            }

            fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
                Ok(DemoDirs::NotFolders)
            }

            fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
                Ok(DemoDirs::NotFolders)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(DemoDirs::NotFolders)
            }
        }

        deserializer.deserialize_any(DirsVisitor)
    }
}

/// Puts `settings` into `object`, keeping its other keys
fn write_fields(object: &mut Map<String, Value>, settings: &Settings) {
    let demo_dirs: Vec<Value> = settings
        .demo_dirs
        .iter()
        .map(|dir| json!({ "path": dir.path, "label": dir.label }))
        .collect();

    // In this version's layout: a newer version's file was copied aside first
    object.insert("version".into(), VERSION.into());
    object.insert("demoDirs".into(), demo_dirs.into());
    object.insert(
        "rconPassword".into(),
        settings.rcon_password.as_str().into(),
    );
    object.insert("skipTrash".into(), settings.skip_trash.into());
    object.insert(
        "preferredPlayOption".into(),
        settings.preferred_play_option.key().into(),
    );
    object.insert(
        "backgroundAnalysis".into(),
        settings.background_analysis.into(),
    );
    object.insert("colorScheme".into(), settings.color_scheme.key().into());
    object.insert(
        "clipResolution".into(),
        settings.clip_resolution.key().into(),
    );
    if settings.first_launch {
        object.insert("firstLaunch".into(), true.into());
    } else {
        object.remove("firstLaunch");
    }
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "a missing key fails the test")]
mod tests {
    use std::{fs, path::Path, sync::Barrier, thread};

    use serde_json::{Value, json};

    use super::{
        ColorScheme, DemoDir, Imported, Password, Settings, SettingsChange, SettingsFile,
        random_password,
    };
    use crate::{clip::ClipResolution, play::PlayOption};

    fn demo_dir(path: &str, label: &str) -> DemoDir {
        DemoDir {
            path: path.into(),
            label: label.into(),
        }
    }

    #[test]
    fn test_settings_changes() {
        let mut settings = Settings::new();

        SettingsChange::AddDemoDir(demo_dir("/a", "A")).apply(&mut settings);
        SettingsChange::AddDemoDir(demo_dir("/b", "B")).apply(&mut settings);
        // Listed already
        SettingsChange::AddDemoDir(demo_dir("/a", "Again")).apply(&mut settings);
        assert_eq!(
            settings.demo_dirs,
            [demo_dir("/a", "A"), demo_dir("/b", "B")]
        );

        SettingsChange::RemoveDemoDir { path: "/a".into() }.apply(&mut settings);
        assert_eq!(settings.demo_dirs, [demo_dir("/b", "B")]);

        SettingsChange::RconPassword("secret".into()).apply(&mut settings);
        SettingsChange::SkipTrash(true).apply(&mut settings);
        SettingsChange::PreferredPlayOption(PlayOption::CopyCommand).apply(&mut settings);
        SettingsChange::BackgroundAnalysis(false).apply(&mut settings);
        SettingsChange::ColorScheme(ColorScheme::Dark).apply(&mut settings);
        SettingsChange::ClipResolution(ClipResolution::P720).apply(&mut settings);
        assert_eq!(settings.rcon_password.as_str(), "secret");
        assert!(settings.skip_trash);
        assert_eq!(settings.preferred_play_option, PlayOption::CopyCommand);
        assert!(!settings.background_analysis);
        assert_eq!(settings.color_scheme, ColorScheme::Dark);
        assert_eq!(settings.clip_resolution, ClipResolution::P720);
    }

    #[test]
    fn test_color_scheme_keys() {
        for scheme in ColorScheme::ALL {
            assert_eq!(ColorScheme::from_key(scheme.key()), Some(scheme));
        }
        assert_eq!(ColorScheme::from_key("System"), None);
    }

    #[test]
    fn test_end_first_launch() {
        let tf2 = || Some(demo_dir("/tf2/tf/demos", "TF2 demos"));

        // Without DemoMan's settings, TF2's folder is added
        let mut settings = Settings::new();
        SettingsChange::EndFirstLaunch {
            import: None,
            tf2_demo_dir: tf2(),
        }
        .apply(&mut settings);
        assert!(!settings.first_launch);
        assert_eq!(settings.demo_dirs, [demo_dir("/tf2/tf/demos", "TF2 demos")]);

        // With them, theirs replace it
        let mut settings = Settings::new();
        SettingsChange::EndFirstLaunch {
            import: Some(Imported {
                demo_dirs: Some(vec![demo_dir("/old", "Old")]),
                rcon_password: Some("demoman".into()),
                ..Imported::default()
            }),
            tf2_demo_dir: tf2(),
        }
        .apply(&mut settings);
        assert!(!settings.first_launch);
        assert_eq!(settings.demo_dirs, [demo_dir("/old", "Old")]);
        assert_eq!(settings.rcon_password.as_str(), "demoman");

        // Another instance's answer came first, and its settings have changed since
        let mut settings = Settings {
            first_launch: false,
            rcon_password: "changed".into(),
            ..Settings::new()
        };
        SettingsChange::EndFirstLaunch {
            import: Some(Imported {
                rcon_password: Some("demoman".into()),
                ..Imported::default()
            }),
            tf2_demo_dir: tf2(),
        }
        .apply(&mut settings);
        assert_eq!(settings.rcon_password.as_str(), "changed");
        assert_eq!(settings.demo_dirs, []);
    }

    fn write_json(path: &Path, value: &Value) {
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    /// The names of the files next to the settings that start with `prefix`
    fn files_starting_with(dir: &Path, prefix: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(prefix))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn test_debug_hides_the_password() {
        let settings = Settings {
            rcon_password: "hunter2".into(),
            ..Settings::new()
        };
        let change = SettingsChange::RconPassword("hunter2".into());

        for debug in [format!("{settings:?}"), format!("{change:?}")] {
            assert!(!debug.contains("hunter2"), "{debug}");
            assert!(debug.contains("Password(…)"), "{debug}");
        }
    }

    #[test]
    fn test_random_password() {
        let password = random_password();

        assert_eq!(password.as_str().len(), 10);
        assert!(
            password
                .as_str()
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric())
        );
        assert_ne!(password, random_password());
    }

    #[test]
    fn test_first_launch_writes_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join("settings.json");

        let file = SettingsFile::load(path.clone()).unwrap();

        let settings = file.settings();
        assert!(settings.first_launch);
        assert_eq!(settings.demo_dirs, []);
        assert!(!settings.skip_trash);
        assert!(settings.background_analysis);
        assert_eq!(settings.preferred_play_option, PlayOption::Rcon);
        assert_eq!(settings.color_scheme, ColorScheme::System);
        assert_eq!(read_json(&path)["colorScheme"], "system");
        assert_eq!(settings.clip_resolution, ClipResolution::Window);
        assert_eq!(read_json(&path)["clipResolution"], "window");
        // The random password is kept, and it's still a first launch until it's answered
        let mut again = SettingsFile::load(path.clone()).unwrap();
        assert_eq!(again.settings().rcon_password, settings.rcon_password);
        assert!(again.settings().first_launch);

        again
            .update(|settings| settings.first_launch = false)
            .unwrap();
        assert!(
            !SettingsFile::load(path.clone())
                .unwrap()
                .settings()
                .first_launch
        );
        assert_eq!(read_json(&path).get("firstLaunch"), None);
    }

    /// The file holds the password: on Unix, only its owner may read it, or a copy of it
    #[cfg(unix)]
    #[test]
    fn test_only_the_owner_reads_the_file() {
        use std::os::unix::fs::PermissionsExt;

        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write_json(
            &path,
            &json!({ "rconPassword": "secret", "skipTrash": "yes" }),
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        // The invalid field is written back, after a copy is kept
        SettingsFile::load(path.clone()).unwrap();

        assert_eq!(mode(&path), 0o600);
        let copies = files_starting_with(dir.path(), "settings.json.invalid-");
        let [copy] = copies.as_slice() else {
            panic!("expected one copy, found {copies:?}");
        };
        assert_eq!(mode(&dir.path().join(copy)), 0o600);

        // A complete file isn't written at load, but is made private all the same
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let before = fs::read(&path).unwrap();
        SettingsFile::load(path.clone()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn test_reads_every_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write_json(
            &path,
            &json!({
                "version": 1,
                "demoDirs": [
                    { "path": "/b", "label": "B" },
                    { "path": "/a", "label": "A" },
                ],
                "rconPassword": "secret",
                "skipTrash": true,
                "preferredPlayOption": "copyCommand",
                "backgroundAnalysis": false,
                "colorScheme": "dark",
                "clipResolution": "1080p",
            }),
        );
        let before = fs::read(&path).unwrap();

        let file = SettingsFile::load(path.clone()).unwrap();

        assert_eq!(
            *file.settings(),
            Settings {
                demo_dirs: vec![demo_dir("/b", "B"), demo_dir("/a", "A")],
                rcon_password: "secret".into(),
                skip_trash: true,
                preferred_play_option: PlayOption::CopyCommand,
                background_analysis: false,
                color_scheme: ColorScheme::Dark,
                clip_resolution: ClipResolution::P1080,
                first_launch: false,
            }
        );
        // A complete file isn't rewritten
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn test_demo_dirs_in_demomans_form_and_without_labels() {
        let dir_path = tempfile::tempdir().unwrap();
        let path = dir_path.path().join("settings.json");
        fs::write(
            &path,
            r#"{"demoDirs": {"/z/b": "B", "/a": "A"}, "rconPassword": "secret"}"#,
        )
        .unwrap();
        assert_eq!(
            SettingsFile::load(path.clone())
                .unwrap()
                .settings()
                .demo_dirs,
            [demo_dir("/z/b", "B"), demo_dir("/a", "A")]
        );

        fs::write(
            &path,
            r#"{"demoDirs": [{"path": "/x/demos"}, {"label": "no path"}]}"#,
        )
        .unwrap();
        assert_eq!(
            SettingsFile::load(path).unwrap().settings().demo_dirs,
            [demo_dir("/x/demos", "demos")]
        );
    }

    #[test]
    fn test_an_invalid_field_falls_back_alone_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = json!({
            "rconPassword": 12345,
            "skipTrash": true,
            "preferredPlayOption": "telepathy",
            "colorScheme": "sepia",
            "clipResolution": "8k",
            "demoDirs": [{ "path": "/a", "label": "A" }],
            "unknownKey": [1, 2],
        });
        write_json(&path, &original);

        let file = SettingsFile::load(path.clone()).unwrap();

        let settings = file.settings();
        assert_ne!(settings.rcon_password.as_str(), "12345");
        assert!(settings.skip_trash);
        assert_eq!(settings.preferred_play_option, PlayOption::Rcon);
        assert_eq!(settings.color_scheme, ColorScheme::System);
        assert_eq!(settings.clip_resolution, ClipResolution::Window);
        assert_eq!(settings.demo_dirs, [demo_dir("/a", "A")]);
        // Written back with the defaults, keeping the unknown key
        let json = read_json(&path);
        assert_eq!(json["rconPassword"], settings.rcon_password.as_str());
        assert_eq!(json["backgroundAnalysis"], true);
        assert_eq!(json["unknownKey"], json!([1, 2]));
        // After keeping a copy of the file as it was
        let copies = files_starting_with(dir.path(), "settings.json.invalid-");
        let [copy] = copies.as_slice() else {
            panic!("expected one copy, found {copies:?}");
        };
        assert_eq!(read_json(&dir.path().join(copy)), original);
    }

    #[test]
    fn test_a_corrupt_file_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, r#"{"rconPassword": "secret""#).unwrap();

        let file = SettingsFile::load(path.clone()).unwrap();

        assert_ne!(file.settings().rcon_password.as_str(), "secret");
        assert!(!file.settings().first_launch);
        let aside = files_starting_with(dir.path(), "settings.json.corrupt-");
        let [aside] = aside.as_slice() else {
            panic!("expected one file moved aside, found {aside:?}");
        };
        assert_eq!(file.moved_aside(), Some(dir.path().join(aside).as_path()));
        assert_eq!(
            fs::read_to_string(dir.path().join(aside)).unwrap(),
            r#"{"rconPassword": "secret""#
        );

        // A second corrupt file doesn't replace the first copy
        fs::write(&path, "[]").unwrap();
        SettingsFile::load(path).unwrap();
        assert_eq!(
            files_starting_with(dir.path(), "settings.json.corrupt-").len(),
            2
        );
    }

    #[test]
    fn test_a_newer_versions_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let newer = json!({ "version": 2, "rconPassword": "secret", "demoDirs": "reshaped" });
        write_json(&path, &newer);

        let mut file = SettingsFile::load(path.clone()).unwrap();

        // Not written at load
        assert_eq!(read_json(&path), newer);
        assert_eq!(file.settings().rcon_password.as_str(), "secret");

        // Copied aside before it's written in this version's layout
        file.update(|settings| settings.skip_trash = true).unwrap();
        assert_eq!(read_json(&path)["version"], 1);
        let copies = files_starting_with(dir.path(), "settings.json.v2-");
        let [copy] = copies.as_slice() else {
            panic!("expected one copy, found {copies:?}");
        };
        assert_eq!(read_json(&dir.path().join(copy)), newer);
    }

    #[test]
    fn test_update_merges_with_another_instance() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut first = SettingsFile::load(path.clone()).unwrap();
        let mut second = SettingsFile::load(path.clone()).unwrap();

        first.update(|settings| settings.skip_trash = true).unwrap();
        second
            .update(|settings| settings.background_analysis = false)
            .unwrap();

        let settings = second.settings();
        assert!(settings.skip_trash);
        assert!(!settings.background_analysis);
        assert_eq!(*SettingsFile::load(path).unwrap().settings(), *settings);
    }

    #[test]
    fn test_update_keeps_its_values_for_invalid_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut file = SettingsFile::load(path.clone()).unwrap();
        let password = file.settings().rcon_password.clone();
        write_json(&path, &json!({ "rconPassword": 5 }));

        file.update(|settings| settings.skip_trash = true).unwrap();

        assert_eq!(read_json(&path)["rconPassword"], password.as_str());
        assert_eq!(
            files_starting_with(dir.path(), "settings.json.invalid-").len(),
            1
        );
    }

    #[test]
    fn test_instances_starting_together() {
        const INSTANCES: usize = 8;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let barrier = Barrier::new(INSTANCES);

        let passwords: Vec<Password> = thread::scope(|scope| {
            let threads: Vec<_> = (0..INSTANCES)
                .map(|instance| {
                    let (path, barrier) = (path.clone(), &barrier);
                    scope.spawn(move || {
                        barrier.wait();
                        let mut file = SettingsFile::load(path).unwrap();
                        file.update(|settings| {
                            settings
                                .demo_dirs
                                .push(demo_dir(&format!("/{instance}"), "x"));
                        })
                        .unwrap();
                        file.settings().rcon_password.clone()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect()
        });

        // One password for all, and no change lost
        let settings = SettingsFile::load(path).unwrap().settings().clone();
        assert!(
            passwords
                .iter()
                .all(|password| *password == settings.rcon_password)
        );
        assert_eq!(settings.demo_dirs.len(), INSTANCES);
    }

    #[test]
    fn test_leftover_temporary_files_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let leftover = dir.path().join("settings.json.123-0.tmp");
        fs::write(&leftover, "password").unwrap();

        SettingsFile::load(path).unwrap();

        assert!(!leftover.exists());
    }
}
