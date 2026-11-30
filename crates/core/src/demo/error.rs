use crate::disk_cache;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("bad filename")]
    BadFilename,
    /// A rename would have replaced this file, named by its file name
    #[error("a file named {0} already exists")]
    AlreadyExists(String),
    /// A demo's JSON file, named by its file name, couldn't follow the demo in a rename, which was
    /// undone
    #[error("could not rename {0}: {1}")]
    JsonNotRenamed(String, #[source] std::io::Error),
    /// A demo was deleted, or moved to the trash, but its JSON file, named by its file name,
    /// couldn't be
    #[error("the demo is deleted, but {0} couldn't be: {1}")]
    JsonNotDeleted(String, #[source] Box<Error>),
    #[error("postcard (de-)serialization failed: {0}")]
    Postcard(#[from] postcard::Error),
    #[error("bitbuffer error: {0}")]
    Bitbuffer(#[from] bitbuffer::BitError),
    #[error("failed to trash file: {0}")]
    Trash(#[from] trash::Error),
    #[error("not a file")]
    NotAFile,
    #[error("not TF2")]
    NotTf2,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("parsing failed: {0}")]
    DemoParsing(#[from] tf_demo_parser::ParseError),
    #[error("JSON (de-)serialization failed: {0}")]
    SerdeJson(#[from] serde_json::Error),
    /// A blocking task panicked, or the runtime shut down before it finished
    #[error("background task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
    /// The error that another caller's parse of the same demo ended with
    #[error("{0}")]
    Shared(String),
    /// A background parse was stopped, because background analysis was turned off or paused
    #[error("parse canceled")]
    Canceled,
    /// A change to a demo's sidecar that no longer applies to what the file holds, as an edit of
    /// a bookmark deleted meanwhile, with what to tell the user
    #[error("{0}")]
    Changed(String),
    #[error("library database error: {0}")]
    Database(#[from] rusqlite::Error),
    /// The library's writer thread is gone, as while the app quits
    #[error("the library is closed")]
    LibraryClosed,
    /// The play history can't be used now, with why
    #[error("the play history isn't available: {0}")]
    PlaysUnavailable(String),
    /// The play history's database failed its check, with what the check found. It's left as it
    /// is.
    #[error("the play history is damaged: {0}")]
    PlaysDamaged(String),
    /// An error of the play history's database, told apart from the library's [`Self::Database`]:
    /// the library can be made again, the play history can't
    #[error("play history database error: {0}")]
    PlaysDatabase(#[source] rusqlite::Error),
}

impl From<disk_cache::Error> for Error {
    fn from(e: disk_cache::Error) -> Self {
        match e {
            disk_cache::Error::Io(io_error) => Self::from(io_error),
            disk_cache::Error::Serde(postcard_error) => Self::from(postcard_error),
            disk_cache::Error::InvalidFilename(_) => Self::BadFilename,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn test_parse_errors_say_why() {
        let error = Error::from(tf_demo_parser::ParseError::InvalidPacketType(9));
        assert_eq!(
            error.to_string(),
            "parsing failed: Packet identifier is invalid: 9"
        );
    }
}
