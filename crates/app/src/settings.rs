//! The native apps' settings, in a JSON file in the configuration directory
//!
//! Debug builds keep their own file (`settings-dev.json`), as dev and release builds of the Tauri
//! app kept their own webview storage. The keys are those the Tauri app stored, so that importing
//! its settings maps one to one:
//!
//! ```json
//! {
//!   "backgroundAnalysis": true,
//!   "demoDirs": [{ "path": "/home/me/tf/demos", "label": "My demos" }],
//!   "preferredPlayOption": "rcon",
//!   "rconPassword": "aB3dE5gH7j",
//!   "skipTrash": false,
//!   "version": 1
//! }
//! ```
//!
//! The file is read field by field: one that is missing or has the wrong type falls back to its
//! default without the others, and keys this version doesn't know are kept and written back.
//! Several instances can share the file, so each change is applied to the file as it is on disk,
//! not to this instance's copy. A file that isn't a JSON object is moved aside, never overwritten,
//! since it holds the RCON password, which would otherwise mean new launch options for TF2.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use fragbook_core::{paths, write_atomically};
use serde_json::{Map, Value, json};

use crate::play::PlayOption;

/// The version of the file's layout that this version writes
pub const VERSION: u64 = 1;

/// A folder of demos, as the folder list shows it
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemoDir {
    pub path: String,
    /// A short name for the folder
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// In the order they were added
    pub demo_dirs: Vec<DemoDir>,
    pub rcon_password: String,
    /// Delete demos for good rather than moving them to the trash
    pub skip_trash: bool,
    pub preferred_play_option: PlayOption,
    /// Analyse the demos of each folder listed in the background
    pub background_analysis: bool,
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
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

/// A new RCON password: 10 random letters and digits
#[must_use]
pub fn random_password() -> String {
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

    password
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
    /// Whether [`Self::load`] found no file, as on a first launch
    created: bool,
}

/// The result of reading the file
enum Read {
    /// It holds a JSON object. `complete` is false if a field was missing or invalid.
    Object {
        settings: Settings,
        object: Map<String, Value>,
        complete: bool,
    },
    Missing,
    /// It isn't a JSON object, and has been moved aside
    Corrupt,
}

impl SettingsFile {
    /// Reads the settings from the file at `path`
    ///
    /// Settings that are missing, as on a first launch, or invalid are written at once with
    /// their defaults, so that the random RCON password stays the same.
    ///
    /// # Errors
    /// If the file can't be read, or a corrupt file can't be moved aside. Failing to write the
    /// defaults is only logged.
    pub fn load(path: PathBuf) -> io::Result<Self> {
        let (settings, write, created) = match read(&path, &Settings::new())? {
            Read::Object {
                settings, complete, ..
            } => (settings, !complete, false),
            Read::Missing => (Settings::new(), true, true),
            Read::Corrupt => (Settings::new(), true, false),
        };
        let mut file = Self {
            path,
            settings,
            created,
        };

        if write && let Err(error) = file.update(|_settings| {}) {
            log::error!("Could not write {}: {error}", file.path.display());
        }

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

    /// Whether there was no settings file before: the first launch, which offers to import
    /// DemoMan's settings, or else adds TF2's demo folder ([`tf2_demo_dir`])
    #[must_use]
    pub const fn was_created(&self) -> bool {
        self.created
    }

    /// Applies `change` to the settings in the file as they are now, which another instance may
    /// have changed, and writes them. Invalid fields in the file keep this instance's values.
    ///
    /// # Errors
    /// If the file can't be read or written, or a corrupt one moved aside. The settings stay as
    /// they were then.
    pub fn update(&mut self, change: impl FnOnce(&mut Settings)) -> io::Result<()> {
        let (mut settings, mut object) = match read(&self.path, &self.settings)? {
            Read::Object {
                settings, object, ..
            } => (settings, object),
            Read::Missing | Read::Corrupt => (self.settings.clone(), Map::new()),
        };
        change(&mut settings);

        write_fields(&mut object, &settings);
        let mut bytes = serde_json::to_vec_pretty(&object).map_err(io::Error::other)?;
        bytes.push(b'\n');

        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        write_atomically(&self.path, &bytes)?;
        self.settings = settings;

        Ok(())
    }
}

/// Reads the file at `path`, with `fallback`'s values for fields that are missing or invalid
fn read(path: &Path, fallback: &Settings) -> io::Result<Read> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Read::Missing),
        Err(error) => return Err(error),
    };

    let Ok(Value::Object(object)) = serde_json::from_slice(&bytes) else {
        let aside = corrupt_path(path);
        log::error!(
            "{} isn't a JSON object; moving it to {}",
            path.display(),
            aside.display()
        );
        fs::rename(path, &aside)?;

        return Ok(Read::Corrupt);
    };

    let (settings, complete) = parse(&object, fallback);
    if !complete {
        log::warn!(
            "Some settings in {} are missing or invalid, and use their defaults",
            path.display()
        );
    }

    Ok(Read::Object {
        settings,
        object,
        complete,
    })
}

/// Where a corrupt settings file is moved to: next to it, named after the time
fn corrupt_path(path: &Path) -> PathBuf {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".corrupt-{time}"));

    path.with_file_name(name)
}

/// The settings in `object`, with `fallback`'s values for fields that are missing or invalid, and
/// whether none were
fn parse(object: &Map<String, Value>, fallback: &Settings) -> (Settings, bool) {
    let field = |key: &str| object.get(key);

    let demo_dirs = field("demoDirs").and_then(parse_demo_dirs);
    let rcon_password = field("rconPassword").and_then(Value::as_str);
    let skip_trash = field("skipTrash").and_then(Value::as_bool);
    let preferred_play_option = field("preferredPlayOption")
        .and_then(Value::as_str)
        .and_then(PlayOption::from_key);
    let background_analysis = field("backgroundAnalysis").and_then(Value::as_bool);

    let complete = demo_dirs.is_some()
        && rcon_password.is_some()
        && skip_trash.is_some()
        && preferred_play_option.is_some()
        && background_analysis.is_some();

    let settings = Settings {
        demo_dirs: demo_dirs.unwrap_or_else(|| fallback.demo_dirs.clone()),
        rcon_password: rcon_password.map_or_else(|| fallback.rcon_password.clone(), str::to_owned),
        skip_trash: skip_trash.unwrap_or(fallback.skip_trash),
        preferred_play_option: preferred_play_option.unwrap_or(fallback.preferred_play_option),
        background_analysis: background_analysis.unwrap_or(fallback.background_analysis),
    };

    (settings, complete)
}

/// The folders in `value`, if it's an array, leaving out entries that aren't `{ path, label }`
/// objects
fn parse_demo_dirs(value: &Value) -> Option<Vec<DemoDir>> {
    let entries = value.as_array()?;

    let demo_dirs = entries
        .iter()
        .filter_map(|entry| {
            let dir = entry
                .get("path")
                .and_then(Value::as_str)
                .zip(entry.get("label").and_then(Value::as_str))
                .map(|(path, label)| DemoDir {
                    path: path.to_owned(),
                    label: label.to_owned(),
                });
            if dir.is_none() {
                log::warn!("Leaving out the invalid demo folder {entry}");
            }
            dir
        })
        .collect();

    Some(demo_dirs)
}

/// Puts `settings` into `object`, keeping its other keys
fn write_fields(object: &mut Map<String, Value>, settings: &Settings) {
    // A newer version's file keeps its version, so that it doesn't read this as older
    let version = object
        .get("version")
        .and_then(Value::as_u64)
        .unwrap_or_default()
        .max(VERSION);
    let demo_dirs: Vec<Value> = settings
        .demo_dirs
        .iter()
        .map(|dir| json!({ "path": dir.path, "label": dir.label }))
        .collect();

    object.insert("version".into(), version.into());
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
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "a missing key fails the test")]
mod tests {
    use std::fs;

    use serde_json::{Value, json};

    use super::{DemoDir, Settings, SettingsFile, random_password};
    use crate::play::PlayOption;

    fn write_json(path: &std::path::Path, value: &Value) {
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn read_json(path: &std::path::Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn test_random_password() {
        let password = random_password();

        assert_eq!(password.len(), 10);
        assert!(password.bytes().all(|byte| byte.is_ascii_alphanumeric()));
        assert_ne!(password, random_password());
    }

    #[test]
    fn test_first_launch_writes_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join("settings.json");

        let file = SettingsFile::load(path.clone()).unwrap();

        assert!(file.was_created());
        let settings = file.settings();
        assert_eq!(settings.demo_dirs, []);
        assert!(!settings.skip_trash);
        assert!(settings.background_analysis);
        assert_eq!(settings.preferred_play_option, PlayOption::Rcon);
        // The random password is kept
        let again = SettingsFile::load(path).unwrap();
        assert_eq!(again.settings().rcon_password, settings.rcon_password);
        assert!(!again.was_created());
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
            }),
        );
        let before = fs::read(&path).unwrap();

        let file = SettingsFile::load(path.clone()).unwrap();

        assert_eq!(
            *file.settings(),
            Settings {
                demo_dirs: vec![
                    DemoDir {
                        path: "/b".into(),
                        label: "B".into()
                    },
                    DemoDir {
                        path: "/a".into(),
                        label: "A".into()
                    },
                ],
                rcon_password: "secret".into(),
                skip_trash: true,
                preferred_play_option: PlayOption::CopyCommand,
                background_analysis: false,
            }
        );
        // A complete file isn't rewritten
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn test_an_invalid_field_falls_back_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        write_json(
            &path,
            &json!({
                "rconPassword": "secret",
                "skipTrash": "yes",
                "preferredPlayOption": "telepathy",
                "demoDirs": [{ "path": "/a", "label": "A" }, { "path": 5 }, "x"],
                "unknownKey": [1, 2],
            }),
        );

        let file = SettingsFile::load(path.clone()).unwrap();

        let settings = file.settings();
        assert_eq!(settings.rcon_password, "secret");
        assert!(!settings.skip_trash);
        assert_eq!(settings.preferred_play_option, PlayOption::Rcon);
        assert_eq!(settings.demo_dirs.len(), 1);
        // Written back with the defaults, keeping the unknown key
        let json = read_json(&path);
        assert_eq!(json["skipTrash"], false);
        assert_eq!(json["backgroundAnalysis"], true);
        assert_eq!(json["unknownKey"], json!([1, 2]));
        assert_eq!(json["version"], 1);
    }

    #[test]
    fn test_a_corrupt_file_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, r#"{"rconPassword": "secret""#).unwrap();

        let file = SettingsFile::load(path.clone()).unwrap();

        assert_ne!(file.settings().rcon_password, "secret");
        let aside: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("settings.json.corrupt-"))
            .collect();
        let [aside] = aside.as_slice() else {
            panic!("expected one file moved aside, found {aside:?}");
        };
        assert_eq!(
            fs::read_to_string(dir.path().join(aside)).unwrap(),
            r#"{"rconPassword": "secret""#
        );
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
        write_json(&path, &json!({ "rconPassword": 5, "version": 7 }));

        file.update(|settings| settings.skip_trash = true).unwrap();

        let json = read_json(&path);
        assert_eq!(json["rconPassword"], password.as_str());
        // A newer version's file isn't downgraded
        assert_eq!(json["version"], 7);
    }
}
