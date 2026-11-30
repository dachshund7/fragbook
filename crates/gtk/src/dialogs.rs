//! The dialogs, which follow their models: built when a model opens one, updated while it's
//! open, and closed when the model drops it
//!
//! They can't close themselves (`can-close` is off): Escape and the buttons send messages, and
//! the model decides, so that a dialog stays open while its request runs, or to show an error.
//! Those with nothing to wait for (the search syntax, the questions and notices at startup, the
//! about dialog) close themselves.

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use fragbook_app::{
    TriState,
    batch::Failure,
    screens::{
        add_folder::{self, AddFolder},
        dialogs::{self, Dialog},
    },
    settings::{DemoDir, Imported},
};

use crate::alert::{Alert, Appearance};

const CANCEL: &str = "cancel";
const CONFIRM: &str = "confirm";

/// An alert that sends `Confirm` for its confirming button and `Close` otherwise
pub fn alert(
    heading: &str,
    body: &str,
    confirm: &str,
    appearance: Appearance,
    send: &Rc<dyn Fn(dialogs::Msg)>,
) -> Alert {
    let on_confirm = Rc::clone(send);
    let on_close = Rc::clone(send);
    Alert::new(
        heading,
        body,
        confirm,
        appearance,
        move || on_confirm(dialogs::Msg::Confirm),
        move || on_close(dialogs::Msg::Close),
    )
}

pub fn error_label() -> gtk::Label {
    gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .css_classes(["error"])
        .visible(false)
        .build()
}

/// A boxed list of `row`, as the dialogs show their fields, each list with its error below it
pub fn boxed_list(row: &impl IsA<gtk::Widget>) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(row);
    list
}

/// A row to pick one of `labels`, `selected` at first (else the first), which gives `on_pick`
/// the index of each one picked
pub fn choice_row(
    title: &str,
    labels: &[&str],
    selected: Option<usize>,
    on_pick: impl Fn(usize) + 'static,
) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(labels))
        .use_subtitle(false)
        .build();
    // Set before the handler, which would send the pick back
    row.set_selected(
        selected
            .and_then(|index| u32::try_from(index).ok())
            .unwrap_or(0),
    );
    row.connect_selected_notify(move |row| {
        if let Ok(index) = usize::try_from(row.selected()) {
            on_pick(index);
        }
    });
    row
}

pub fn show_error(label: &gtk::Label, error: Option<&str>) {
    label.set_label(error.unwrap_or_default());
    label.set_visible(error.is_some());
}

/// Adds the list of a batch's failures to `container`, in `dialog`, which takes its content's
/// height again: a dialog keeps the height it opened with, and grows past it only to its
/// content's minimum, which left the list's scrolled window a line high
fn show_failures(
    dialog: &impl IsA<adw::Dialog>,
    container: &gtk::Box,
    heading: &str,
    failures: &[Failure],
) {
    container.append(&failure_list(heading, failures));
    dialog.set_content_height(-1);
}

/// The list of a batch's failures under its heading, which scrolls past a few, as a batch can
/// fail for every demo of a folder, and the dialog has to fit the window
fn failure_list(heading: &str, failures: &[Failure]) -> gtk::Box {
    let shown = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    shown.append(
        &gtk::Label::builder()
            .label(heading)
            .xalign(0.0)
            .css_classes(["error"])
            .build(),
    );

    let list = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    for failure in failures {
        list.append(
            &gtk::Label::builder()
                .label(format!("{}: {}", failure.name, failure.error))
                .xalign(0.0)
                .wrap(true)
                .selectable(true)
                .build(),
        );
    }
    shown.append(
        &gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(200)
            .build(),
    );

    shown
}

/// A dialog on demos, as shown
pub enum DemoDialog {
    Rename {
        dialog: Alert,
        entry: adw::EntryRow,
        error: gtk::Label,
    },
    Delete {
        dialog: Alert,
        error: gtk::Label,
    },
    DeleteEach {
        dialog: Alert,
        failures_shown: bool,
    },
    TagEach(TagEachView),
}

impl DemoDialog {
    fn widget(&self) -> &adw::Dialog {
        match self {
            Self::Rename { dialog, .. }
            | Self::Delete { dialog, .. }
            | Self::DeleteEach { dialog, .. } => dialog.upcast_ref(),
            Self::TagEach(view) => &view.dialog,
        }
    }

    const fn is_for(&self, model: &Dialog) -> bool {
        matches!(
            (self, model),
            (Self::Rename { .. }, Dialog::Rename(_))
                | (Self::Delete { .. }, Dialog::Delete(_))
                | (Self::DeleteEach { .. }, Dialog::DeleteEach(_))
                | (Self::TagEach(_), Dialog::TagEach(_))
        )
    }
}

/// Closes a dialog whose page is going
pub fn close(dialog: &DemoDialog) {
    dialog.widget().force_close();
}

/// Builds, updates or closes `view` to follow `model`
pub fn render_demo_dialog(
    view: &mut Option<DemoDialog>,
    model: Option<&Dialog>,
    skip_trash: bool,
    parent: &gtk::Widget,
    send: &Rc<dyn Fn(dialogs::Msg)>,
) {
    if let Some(shown) = view.as_ref()
        && !model.is_some_and(|model| shown.is_for(model))
    {
        shown.widget().force_close();
        *view = None;
    }
    let Some(model) = model else {
        return;
    };

    let shown = view.get_or_insert_with(|| {
        let built = build(model, skip_trash, send);
        built.widget().present(Some(parent));
        built
    });

    match (shown, model) {
        (
            DemoDialog::Rename {
                dialog,
                entry,
                error,
            },
            Dialog::Rename(rename),
        ) => {
            if entry.text() != rename.name() {
                entry.set_text(rename.name());
            }
            show_error(error, rename.error());
            dialog.set_confirm_enabled(rename.can_confirm());
        }
        (DemoDialog::Delete { dialog, error }, Dialog::Delete(delete)) => {
            show_error(error, delete.error());
            dialog.set_confirm_enabled(!model.is_busy());
            // The setting can change while the dialog is open, and the model reads it then
            dialog.set_confirm_label(delete_label(skip_trash));
        }
        (
            DemoDialog::DeleteEach {
                dialog,
                failures_shown,
            },
            Dialog::DeleteEach(delete),
        ) => {
            dialog.set_confirm_enabled(!model.is_busy());
            dialog.set_confirm_label(delete_label(skip_trash));
            if let Some((heading, failures)) = delete.failures()
                && !*failures_shown
            {
                dialog.only_close();
                show_failures(dialog, &dialog.extra(), &heading, failures);
                *failures_shown = true;
            }
        }
        (DemoDialog::TagEach(view), Dialog::TagEach(tag)) => view.render(tag, model.is_busy()),
        _ => {}
    }
}

fn build(model: &Dialog, skip_trash: bool, send: &Rc<dyn Fn(dialogs::Msg)>) -> DemoDialog {
    match model {
        Dialog::Rename(rename) => {
            let dialog = alert(&rename.title(), "", "_Rename", Appearance::Suggested, send);

            let entry = adw::EntryRow::builder()
                .title("Demo name")
                .text(rename.name())
                .activates_default(true)
                .build();
            entry.connect_changed({
                let send = Rc::clone(send);
                move |entry| send(dialogs::Msg::Text(entry.text().into()))
            });
            let error = error_label();
            dialog.extra().append(&boxed_list(&entry));
            dialog.extra().append(&error);
            dialog.set_focus(Some(&entry));

            DemoDialog::Rename {
                dialog,
                entry,
                error,
            }
        }
        Dialog::Delete(delete) => {
            let dialog = alert(
                &delete.title(),
                &delete.body(),
                delete_label(skip_trash),
                Appearance::Destructive,
                send,
            );
            let error = error_label();
            dialog.extra().append(&error);

            DemoDialog::Delete { dialog, error }
        }
        Dialog::DeleteEach(delete) => {
            let dialog = alert(
                &delete.title(),
                &delete.body(),
                delete_label(skip_trash),
                Appearance::Destructive,
                send,
            );

            DemoDialog::DeleteEach {
                dialog,
                failures_shown: false,
            }
        }
        Dialog::TagEach(tag) => DemoDialog::TagEach(TagEachView::new(&tag.title(), send)),
    }
}

/// The label of a delete dialog's button, with its mnemonic
const fn delete_label(skip_trash: bool) -> &'static str {
    if skip_trash {
        "_Delete Permanently"
    } else {
        "_Move to Trash"
    }
}

/// The tags shown with their states, and the tag offered for creating
type TagOptions = (Vec<(String, TriState)>, Option<String>);

/// The tag dialog for several demos: a search field, the tags with tri-state check buttons,
/// and an Apply button
pub struct TagEachView {
    dialog: adw::Dialog,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    apply: gtk::Button,
    content: gtk::Box,
    send: Rc<dyn Fn(dialogs::Msg)>,
    shown: Option<TagOptions>,
    /// Apply's handler, until the failures show and the button closes the dialog
    confirm: Option<gtk::glib::SignalHandlerId>,
}

impl TagEachView {
    fn new(title: &str, send: &Rc<dyn Fn(dialogs::Msg)>) -> Self {
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search or create tag")
            .build();
        // Every change, not `search-changed`, which comes late enough for a render to undo
        search.connect_changed({
            let send = Rc::clone(send);
            move |search| send(dialogs::Msg::Text(search.text().into()))
        });
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&search);
        content.append(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .min_content_height(190)
                .propagate_natural_height(true)
                .max_content_height(400)
                .build(),
        );

        let apply = gtk::Button::builder()
            .label("_Apply")
            .use_underline(true)
            .css_classes(["suggested-action"])
            .build();
        let confirm = apply.connect_clicked({
            let send = Rc::clone(send);
            move |_button| send(dialogs::Msg::Confirm)
        });
        let header = adw::HeaderBar::new();
        header.pack_end(&apply);
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&content));

        let dialog = adw::Dialog::builder()
            .title(title)
            .content_width(360)
            .child(&toolbar)
            .can_close(false)
            .build();
        dialog.connect_close_attempt({
            let send = Rc::clone(send);
            move |_dialog| send(dialogs::Msg::Close)
        });

        Self {
            dialog,
            search,
            list,
            apply,
            content,
            send: Rc::clone(send),
            shown: None,
            confirm: Some(confirm),
        }
    }

    fn render(&mut self, tag: &dialogs::TagEach, busy: bool) {
        self.apply.set_sensitive(!busy);

        if let Some((heading, failures)) = tag.failures() {
            if let Some(confirm) = self.confirm.take() {
                while let Some(child) = self.content.first_child() {
                    self.content.remove(&child);
                }
                show_failures(&self.dialog, &self.content, &heading, failures);
                // Only closing, rather than also sending a Confirm, which the model ignores now
                self.apply.disconnect(confirm);
                self.apply.connect_clicked({
                    let send = Rc::clone(&self.send);
                    move |_button| send(dialogs::Msg::Close)
                });
                self.apply.set_label("_Close");
                self.apply.remove_css_class("suggested-action");
                self.apply.set_sensitive(true);
            }
            return;
        }

        let tags = tag.tags();
        if self.shown.as_ref() == Some(&tags) {
            return;
        }
        self.list.remove_all();
        let (options, create) = &tags;
        for (name, state) in options {
            let check = gtk::CheckButton::builder()
                .active(*state == TriState::On)
                .inconsistent(*state == TriState::Mixed)
                .can_target(false)
                .can_focus(false)
                .build();
            let row = adw::ActionRow::builder()
                .title(name.as_str())
                .use_markup(false)
                .activatable(true)
                .build();
            row.add_prefix(&check);
            row.connect_activated({
                let send = Rc::clone(&self.send);
                let name = name.clone();
                move |_row| send(dialogs::Msg::Toggle(name.clone()))
            });
            self.list.append(&row);
        }
        if let Some(create) = create {
            let row = adw::ActionRow::builder()
                .title(format!("+ Create {create}"))
                .use_markup(false)
                .activatable(true)
                .build();
            row.connect_activated({
                let send = Rc::clone(&self.send);
                let create = create.clone();
                move |_row| send(dialogs::Msg::Create(create.clone()))
            });
            self.list.append(&row);
        }
        if self.search.text() != tag.search() {
            self.search.set_text(tag.search());
        }
        self.shown = Some(tags);
    }
}

/// The "Add demo folder" dialog, as shown
pub struct AddFolderView {
    dialog: Alert,
    label: adw::EntryRow,
    path: adw::EntryRow,
    label_error: gtk::Label,
    path_error: gtk::Label,
}

impl AddFolderView {
    pub fn new(
        model: &AddFolder,
        parent: &gtk::Widget,
        send: impl Fn(add_folder::Msg) + Clone + 'static,
    ) -> Self {
        let dialog = Alert::new(
            "Add Demo Folder",
            "",
            "_Add",
            Appearance::Suggested,
            {
                let send = send.clone();
                move || send(add_folder::Msg::Add)
            },
            {
                let send = send.clone();
                move || send(add_folder::Msg::Cancel)
            },
        );

        let label = adw::EntryRow::builder()
            .title("Label")
            .text(model.label())
            .activates_default(true)
            .build();
        label.connect_changed({
            let send = send.clone();
            move |entry| send(add_folder::Msg::Label(entry.text().into()))
        });
        let path = adw::EntryRow::builder()
            .title("Path")
            .text(model.path())
            .activates_default(true)
            .build();
        path.connect_changed({
            let send = send.clone();
            move |entry| send(add_folder::Msg::Path(entry.text().into()))
        });
        let browse = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text("Browse…")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        browse.connect_clicked(move |_button| send(add_folder::Msg::Browse));
        path.add_suffix(&browse);

        let (label_error, path_error) = (error_label(), error_label());
        for (row, error) in [(&label, &label_error), (&path, &path_error)] {
            dialog.extra().append(&boxed_list(row));
            dialog.extra().append(error);
        }
        dialog.present(Some(parent));

        Self {
            dialog,
            label,
            path,
            label_error,
            path_error,
        }
    }

    pub fn render(&self, model: &AddFolder, demo_dirs: &[DemoDir]) {
        if self.label.text() != model.label() {
            self.label.set_text(model.label());
        }
        if self.path.text() != model.path() {
            self.path.set_text(model.path());
        }
        show_error(&self.label_error, model.label_error(demo_dirs));
        show_error(&self.path_error, model.path_error(demo_dirs));
    }

    pub fn close(&self) {
        self.dialog.force_close();
    }
}

/// Asks whether to import DemoMan's settings, and sends `answer(import)`
pub fn first_launch(imported: &Imported, parent: &gtk::Widget, answer: impl Fn(bool) + 'static) {
    let mut found = Vec::new();
    if let Some(dirs) = &imported.demo_dirs {
        found.push(fragbook_app::format::count(
            dirs.len(),
            "demo folder",
            "demo folders",
        ));
    }
    if imported.rcon_password.is_some() {
        found.push("its RCON password, so that TF2's launch options stay the same".into());
    }
    let body = if found.is_empty() {
        "Fragbook found DemoMan's settings. Import them?".to_owned()
    } else {
        format!(
            "Fragbook found DemoMan's settings: {}. Import them?",
            found.join(", and ")
        )
    };

    let dialog = adw::AlertDialog::new(Some("Import DemoMan's Settings?"), Some(&body));
    dialog.add_responses(&[(CANCEL, "_Start Fresh"), (CONFIRM, "_Import")]);
    dialog.set_response_appearance(CONFIRM, adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some(CONFIRM));
    dialog.set_close_response(CANCEL);
    dialog.connect_response(None, move |_dialog, response| answer(response == CONFIRM));
    dialog.present(Some(parent));
}

/// Tells the user that the settings file couldn't be read and where it went
pub fn settings_moved_aside(path: &std::path::Path, parent: &gtk::Widget) {
    let dialog = adw::AlertDialog::new(
        Some("Settings Reset"),
        Some(&format!(
            "The settings file couldn't be read, so Fragbook started with new settings. The old \
             file was kept as {}.",
            path.display()
        )),
    );
    dialog.add_response(CONFIRM, "_OK");
    dialog.present(Some(parent));
}

/// Whether a dialog that closes itself has. The message it sent then can come in the same batch
/// as one that opens it again, whose render would otherwise keep it as though it showed.
pub struct Closed(Rc<Cell<bool>>);

impl Closed {
    /// Runs `on_closed` as `dialog` closes, and keeps that it has
    pub fn watch(dialog: &impl IsA<adw::Dialog>, on_closed: impl Fn() + 'static) -> Self {
        let closed = Rc::new(Cell::new(false));
        dialog.connect_closed({
            let closed = Rc::clone(&closed);
            move |_dialog| {
                closed.set(true);
                on_closed();
            }
        });
        Self(closed)
    }

    pub fn get(&self) -> bool {
        self.0.get()
    }
}

/// The help on the search syntax, which closes itself, unlike the dialogs above
pub struct SearchSyntax {
    dialog: adw::Dialog,
    closed: Closed,
}

impl SearchSyntax {
    /// Whether it has closed itself (see [`Closed`])
    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }

    pub fn close(&self) {
        self.dialog.force_close();
    }
}

/// Opens the help on the search syntax, which runs `on_closed` when it closes itself
pub fn search_syntax(parent: &gtk::Widget, on_closed: impl Fn() + 'static) -> SearchSyntax {
    let page = adw::PreferencesPage::new();
    for section in fragbook_app::screens::search_syntax::sections() {
        // Both are markup, and the examples have < and >
        let group = adw::PreferencesGroup::builder()
            .title(gtk::glib::markup_escape_text(section.title))
            .description(gtk::glib::markup_escape_text(section.description))
            .build();
        for row in section.rows {
            group.add(
                &adw::ActionRow::builder()
                    .title(&row.syntax)
                    .subtitle(&row.description)
                    .use_markup(false)
                    .title_selectable(true)
                    .activatable(false)
                    .css_classes(["syntax"])
                    .build(),
            );
        }
        page.add(&group);
    }
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));

    let dialog = adw::Dialog::builder()
        .title("Search Syntax")
        .content_width(600)
        .content_height(640)
        .child(&view)
        .build();
    let closed = Closed::watch(&dialog, on_closed);
    dialog.present(Some(parent));
    SearchSyntax { dialog, closed }
}

/// The about dialog
pub fn about(parent: &gtk::Widget) {
    let dialog = adw::AboutDialog::builder()
        .application_name("Fragbook")
        .application_icon(fragbook_core::paths::APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .comments("A manager for Team Fortress 2 demos, based on DemoMan")
        .website("https://github.com/dachshund7/fragbook")
        .issue_url("https://github.com/dachshund7/fragbook/issues")
        .license_type(gtk::License::Gpl30Only)
        .build();
    dialog.add_link("DemoMan", "https://github.com/DemomanApp/DemoMan");
    dialog.add_acknowledgement_section(
        Some("Built on"),
        &["demostf/parser by icewind1991 https://github.com/demostf/parser"],
    );
    dialog.present(Some(parent));
}
