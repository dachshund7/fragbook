//! The "Add demo folder" dialog: a label and a path, both checked against the folders listed
//!
//! A field shows its error once it has been edited, and both do once the user tries to add the
//! folder, as DemoMan's checked a field when it lost focus.

use crate::{settings::DemoDir, validate};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// Opens the dialog
    Open,
    Label(String),
    Path(String),
    /// Asks for a folder with the toolkit's folder picker
    Browse,
    /// The folder picker's answer, `None` if it was cancelled
    Picked(Option<String>),
    Add,
    Cancel,
}

/// What the dialog does after a message
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Stay,
    /// Show the folder picker
    Pick,
    /// Close, adding this folder if there is one
    Close(Option<DemoDir>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddFolder {
    label: String,
    path: String,
    show_label_error: bool,
    show_path_error: bool,
}

impl AddFolder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            label: validate::DEFAULT_LABEL.into(),
            path: String::new(),
            show_label_error: false,
            show_path_error: false,
        }
    }

    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The error to show under the label, among the folders `demo_dirs`
    #[must_use]
    pub fn label_error(&self, demo_dirs: &[DemoDir]) -> Option<&'static str> {
        self.show_label_error
            .then(|| validate::demo_dir_label(&self.label, demo_dirs).err())
            .flatten()
    }

    /// The error to show under the path, among the folders `demo_dirs`
    #[must_use]
    pub fn path_error(&self, demo_dirs: &[DemoDir]) -> Option<&'static str> {
        self.show_path_error
            .then(|| validate::demo_dir_path(&self.path, demo_dirs).err())
            .flatten()
    }

    pub fn update(&mut self, msg: Msg, demo_dirs: &[DemoDir]) -> Update {
        match msg {
            Msg::Open | Msg::Picked(None) => {}
            Msg::Label(label) => {
                self.show_label_error |= label != self.label;
                self.label = label;
            }
            Msg::Path(path) | Msg::Picked(Some(path)) => {
                self.show_path_error |= path != self.path;
                self.path = path;
            }
            Msg::Browse => return Update::Pick,
            Msg::Add => {
                self.show_label_error = true;
                self.show_path_error = true;
                let valid = validate::demo_dir_label(&self.label, demo_dirs).is_ok()
                    && validate::demo_dir_path(&self.path, demo_dirs).is_ok();
                if valid {
                    return Update::Close(Some(DemoDir {
                        path: self.path.clone(),
                        label: self.label.clone(),
                    }));
                }
            }
            Msg::Cancel => return Update::Close(None),
        }

        Update::Stay
    }
}

impl Default for AddFolder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{AddFolder, Msg, Update};
    use crate::{settings::DemoDir, tests::absolute};

    fn listed() -> Vec<DemoDir> {
        vec![DemoDir {
            path: absolute("/tf/demos"),
            label: "TF2 demos".into(),
        }]
    }

    #[test]
    fn test_errors_show_once_edited() {
        let listed = listed();
        let mut dialog = AddFolder::new();
        assert_eq!(dialog.label(), "My demos");
        assert_eq!(dialog.path_error(&listed), None);

        dialog.update(Msg::Path(absolute("/tf/demos")), &listed);
        assert_eq!(dialog.label_error(&listed), None);
        assert_eq!(
            dialog.path_error(&listed),
            Some("A demo folder with this path already exists")
        );

        dialog.update(Msg::Label(String::new()), &listed);
        assert_eq!(dialog.label_error(&listed), Some("Label cannot be empty"));
    }

    #[test]
    fn test_add() {
        let listed = listed();
        let mut dialog = AddFolder::new();

        // Nothing to add yet: both errors show
        assert_eq!(dialog.update(Msg::Add, &listed), Update::Stay);
        assert_eq!(dialog.path_error(&listed), Some("Path cannot be empty"));

        assert_eq!(dialog.update(Msg::Browse, &listed), Update::Pick);
        dialog.update(Msg::Picked(None), &listed);
        assert_eq!(dialog.path(), "");
        // Relative to wherever the app was started
        dialog.update(Msg::Path("demos".into()), &listed);
        assert_eq!(dialog.update(Msg::Add, &listed), Update::Stay);
        assert_eq!(
            dialog.path_error(&listed),
            Some("Enter the folder's full path")
        );

        dialog.update(Msg::Picked(Some(absolute("/home/me/demos"))), &listed);
        assert_eq!(
            dialog.update(Msg::Add, &listed),
            Update::Close(Some(DemoDir {
                path: absolute("/home/me/demos"),
                label: "My demos".into(),
            }))
        );
    }

    #[test]
    fn test_cancel() {
        let mut dialog = AddFolder::new();

        assert_eq!(dialog.update(Msg::Cancel, &listed()), Update::Close(None));
    }
}
