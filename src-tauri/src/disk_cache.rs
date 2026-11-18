use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("(de-)serialization error: {0}")]
    Serde(#[from] postcard::Error),

    #[error("invalid filename: {0}")]
    InvalidFilename(PathBuf),
}

/// Files under a directory, each holding the bytes stored under a relative path
pub struct DiskCache {
    path: PathBuf,
}

impl DiskCache {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path_of_key(&self, key: &Path) -> PathBuf {
        self.path.join(key)
    }

    pub fn get(&self, key: &Path) -> Result<Option<Vec<u8>>, Error> {
        match fs::read(self.path_of_key(key)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn insert(&self, key: &Path, bytes: &[u8]) -> Result<(), Error> {
        let path = self.path_of_key(key);

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        fs::write(path, bytes)?;

        Ok(())
    }

    /// Removes the entry at `key`. An entry that doesn't exist counts as removed.
    pub fn remove(&self, key: &Path) -> Result<(), Error> {
        match fs::remove_file(self.path_of_key(key)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}
