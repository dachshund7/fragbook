//! Listing a folder of the library, for the scan
//!
//! Unlike the Tauri app's listing, an error reading an entry fails the whole listing: a share
//! that drops entries would otherwise look like a folder with fewer demos, and the scan would
//! remove the rest. An entry gone by the time its metadata is read isn't an error: it's looked up
//! in the folder that was opened, so it was deleted or renamed meanwhile.

use std::{collections::HashMap, ffi::OsStr, fs, io, path::Path};

use crate::demo::FileStamp;

/// The demos of a folder and their sidecars, with their stamps
#[derive(Debug, Default)]
pub(super) struct Listing {
    /// By path. Only files: links aren't followed, as the Tauri app's listing doesn't follow them
    /// either.
    pub(super) demos: HashMap<String, FileStamp>,
    /// The `.json` files, by the path of the demo they'd belong to
    pub(super) sidecars: HashMap<String, FileStamp>,
}

/// Lists the folder at `folder`, without going into the folders in it. Paths that aren't valid
/// UTF-8 are left out, as the app can't show them.
pub(super) fn list(folder: &str) -> io::Result<Listing> {
    let mut listing = Listing::default();

    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let is_demo = match path.extension() {
            Some(extension) if extension == OsStr::new("dem") => true,
            Some(extension) if extension == OsStr::new("json") => false,
            _ => continue,
        };
        // The entry's own metadata, which doesn't follow a link, and costs no system call on
        // Windows. One deleted since the folder was read is left out, or the folder would go
        // unavailable whenever a scan runs while demos are deleted.
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if !metadata.is_file() {
            continue;
        }
        let stamp = FileStamp::of(&metadata);
        if is_demo {
            if let Ok(path) = path.into_os_string().into_string() {
                listing.demos.insert(path, stamp);
            }
        } else if let Ok(demo) = path.with_extension("dem").into_os_string().into_string() {
            listing.sidecars.insert(demo, stamp);
        }
    }

    Ok(listing)
}

/// A folder's path as the library keeps it: without the separators at its end, which a folder
/// picker or a pasted path may have, so that two spellings of a folder don't make two
#[must_use]
pub fn normalize_folder(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', std::path::MAIN_SEPARATOR]);
    // The root itself, as `/` or `C:\`
    if trimmed.is_empty() || Path::new(trimmed).parent().is_none() {
        return path.to_owned();
    }
    trimmed.to_owned()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{list, normalize_folder};

    #[test]
    fn test_list() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        fs::write(folder.join("a.dem"), "x").unwrap();
        fs::write(folder.join("a.json"), "{}").unwrap();
        fs::write(folder.join("b.dem"), "xx").unwrap();
        fs::write(folder.join("c.json"), "{}").unwrap();
        fs::write(folder.join("notes.txt"), "").unwrap();
        fs::create_dir(folder.join("sub.dem")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder.join("missing.dem"), folder.join("link.dem")).unwrap();

        let listing = list(folder.to_str().unwrap()).unwrap();
        let mut demos: Vec<_> = listing.demos.keys().cloned().collect();
        demos.sort();
        let name = |name: &str| folder.join(name).to_str().unwrap().to_owned();
        assert_eq!(demos, [name("a.dem"), name("b.dem")]);
        let mut sidecars: Vec<_> = listing.sidecars.keys().cloned().collect();
        sidecars.sort();
        assert_eq!(sidecars, [name("a.dem"), name("c.dem")]);
        assert_eq!(listing.demos[&name("b.dem")].file_size, 2);
    }

    #[test]
    fn test_a_missing_folder_fails() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list(dir.path().join("gone").to_str().unwrap()).is_err());
    }

    #[test]
    fn test_normalize_folder() {
        assert_eq!(normalize_folder("/a/b/"), "/a/b");
        assert_eq!(normalize_folder("/a/b//"), "/a/b");
        assert_eq!(normalize_folder("/a/b"), "/a/b");
        assert_eq!(normalize_folder("/"), "/");
        assert_eq!(normalize_folder(""), "");
    }
}
