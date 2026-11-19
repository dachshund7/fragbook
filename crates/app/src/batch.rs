//! Actions on several demos at once, which report the demos they failed for
//!
//! Every action runs, whatever the others do, and the list is refreshed afterwards even if some
//! failed, since the others changed. The dialog closes if none failed, else lists the failures.

/// A demo that an action failed for
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The demo's name, without its folder
    pub name: String,
    /// Why, from the backend
    pub error: String,
}

impl Failure {
    /// The failure of the demo at `path`, named by its file name without `.dem`
    #[must_use]
    pub fn of(path: &str, error: String) -> Self {
        Self {
            name: std::path::Path::new(path).file_stem().map_or_else(
                || path.to_owned(),
                |name| name.to_string_lossy().into_owned(),
            ),
            error,
        }
    }
}

/// The heading of the failure list, for an `action` such as "delete": "Could not delete 2 demos:"
#[must_use]
pub fn heading(action: &str, failures: usize) -> String {
    let demos = crate::format::count(failures, "demo", "demos");

    format!("Could not {action} {demos}:")
}

#[cfg(test)]
mod tests {
    use super::heading;

    #[test]
    fn test_heading() {
        assert_eq!(heading("tag", 1), "Could not tag 1 demo:");
        assert_eq!(heading("delete", 3), "Could not delete 3 demos:");
    }
}
