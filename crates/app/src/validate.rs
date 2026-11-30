//! The checks of the rename and add-folder dialogs and of the RCON password, with the messages
//! they show under a field

use std::path::Path;

use crate::settings::{self, DemoDir};

/// Checks a demo's new name, without its `.dem`
///
/// # Errors
/// The message to show if the name is empty, or would move the demo to another folder
pub fn demo_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        Err("This cannot be empty")
    } else if name.contains(['/', '\\']) {
        Err("The name can't contain / or \\")
    } else {
        Ok(())
    }
}

/// The path of the demo at `demo_path` once renamed to `name`: the same folder, `<name>.dem`
#[must_use]
pub fn renamed_path(demo_path: &str, name: &str) -> String {
    let folder = Path::new(demo_path).parent().unwrap_or(Path::new(""));

    folder
        .join(format!("{name}.dem"))
        .to_string_lossy()
        .into_owned()
}

/// The label the add-folder dialog starts with
pub const DEFAULT_LABEL: &str = "My demos";

/// Checks the label of a folder to add to `demo_dirs`
///
/// # Errors
/// The message to show if the label is empty, or another folder has it
pub fn demo_dir_label(label: &str, demo_dirs: &[DemoDir]) -> Result<(), &'static str> {
    if label.is_empty() {
        Err("Label cannot be empty")
    } else if demo_dirs.iter().any(|dir| dir.label == label) {
        Err("A demo folder with this label already exists")
    } else {
        Ok(())
    }
}

/// Checks the path of a folder to add to `demo_dirs`. Whether the folder exists isn't checked.
///
/// The path must be absolute: a relative one would name another folder for each directory the app
/// is started from, and TF2 would look for the demos `playdemo` names in its own.
///
/// # Errors
/// The message to show if the path is empty, relative, or already a demo folder
pub fn demo_dir_path(path: &str, demo_dirs: &[DemoDir]) -> Result<(), &'static str> {
    if path.is_empty() {
        Err("Path cannot be empty")
    } else if !Path::new(path).is_absolute() {
        Err("Enter the folder's full path")
    } else if settings::has_folder(demo_dirs, path) {
        Err("A demo folder with this path already exists")
    } else {
        Ok(())
    }
}

/// Checks an RCON password typed in the settings, which TF2 is given in its launch options
/// ([`launch_options`](crate::rcon_setup::launch_options)), unquoted: a space or a `;` would end
/// it there, a `-` or `+` at its start would begin another option, nothing escapes a `"`, and
/// Steam may run the options through a shell, as with `%command%`. So it takes only what all of
/// those leave as it is, which the passwords Generate makes are.
///
/// # Errors
/// The message to show if the password is empty, or has a character it can't
pub fn rcon_password(password: &str) -> Result<(), &'static str> {
    if password.is_empty() {
        Err("This cannot be empty")
    } else if !password
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'))
    {
        Err("Use only A–Z, a–z, 0–9, -, _ and .")
    } else if password.starts_with('-') {
        Err("The password can't start with -")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{demo_dir_label, demo_dir_path, demo_name, rcon_password, renamed_path};
    use crate::{
        settings::{self, DemoDir},
        tests::absolute,
    };

    #[test]
    fn test_rcon_password() {
        for password in ["hunter2", "my_pass-2.0", ".x", "A"] {
            assert_eq!(rcon_password(password), Ok(()), "{password:?}");
        }
        for password in [
            "",
            "my pass",
            "a\tb",
            "a;b",
            "a\"b",
            "-abc",
            "+abc",
            "a$b",
            "a`b",
            "pässword",
            "a\nb",
        ] {
            assert!(rcon_password(password).is_err(), "{password:?}");
        }
        for _ in 0..100 {
            let generated = settings::random_password();
            assert_eq!(rcon_password(generated.as_str()), Ok(()));
        }
    }

    #[test]
    fn test_demo_name() {
        assert_eq!(demo_name("match 2"), Ok(()));
        assert!(demo_name("").is_err());
        assert!(demo_name("a/b").is_err());
        assert!(demo_name(r"a\b").is_err());
    }

    #[test]
    fn test_renamed_path() {
        let folder = std::path::Path::new("demos");
        let demo = folder.join("old.dem");

        assert_eq!(
            renamed_path(demo.to_str().unwrap(), "new v1.2"),
            folder.join("new v1.2.dem").to_str().unwrap()
        );
        assert_eq!(renamed_path("old.dem", "new"), "new.dem");
    }

    #[test]
    fn test_demo_dir() {
        let dirs = [DemoDir {
            path: absolute("/tf/demos"),
            label: "My demos".into(),
        }];

        assert!(demo_dir_label("My demos", &dirs).is_err());
        assert!(demo_dir_label("", &dirs).is_err());
        assert_eq!(demo_dir_label("my demos", &dirs), Ok(()));
        assert!(demo_dir_path(&absolute("/tf/demos"), &dirs).is_err());
        assert!(demo_dir_path("", &dirs).is_err());
        // The same folder, spelled with a separator at the end
        assert!(demo_dir_path(&absolute("/tf/demos/"), &dirs).is_err());
        assert_eq!(demo_dir_path(&absolute("/tf/demos2"), &dirs), Ok(()));
        // Relative to wherever the app was started
        for relative in ["demos", "tf/demos2", "~/demos"] {
            assert_eq!(
                demo_dir_path(relative, &dirs),
                Err("Enter the folder's full path")
            );
        }
    }
}
