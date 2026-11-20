//! The checks of the rename and add-folder dialogs, with the messages they show under a field

use std::path::Path;

use crate::settings::DemoDir;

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
/// # Errors
/// The message to show if the path is empty, or already a demo folder
pub fn demo_dir_path(path: &str, demo_dirs: &[DemoDir]) -> Result<(), &'static str> {
    if path.is_empty() {
        Err("Path cannot be empty")
    } else if demo_dirs.iter().any(|dir| {
        fragbook_core::library::normalize_folder(&dir.path)
            == fragbook_core::library::normalize_folder(path)
    }) {
        Err("A demo folder with this path already exists")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{demo_dir_label, demo_dir_path, demo_name, renamed_path};
    use crate::settings::DemoDir;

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
            path: "/tf/demos".into(),
            label: "My demos".into(),
        }];

        assert!(demo_dir_label("My demos", &dirs).is_err());
        assert!(demo_dir_label("", &dirs).is_err());
        assert_eq!(demo_dir_label("my demos", &dirs), Ok(()));
        assert!(demo_dir_path("/tf/demos", &dirs).is_err());
        assert!(demo_dir_path("", &dirs).is_err());
        // The same folder, spelled with a slash at the end
        assert!(demo_dir_path("/tf/demos/", &dirs).is_err());
        assert_eq!(demo_dir_path("/tf/demos2", &dirs), Ok(()));
    }
}
