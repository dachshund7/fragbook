//! The settings dialog, which changes the settings directly: each change is a message
//!
//! The password applies with the row's apply button or Return, so that the RCON monitor isn't
//! given each keystroke, and only one TF2's launch options can take (`validate::rcon_password`),
//! which the row says as it's typed.

use std::{cell::Cell, rc::Rc};

use adw::{prelude::*, subclass::prelude::*};
use async_channel::Sender;
use fragbook_app::{
    screens::Msg,
    settings::{self, ColorScheme, DemoDir, Settings, SettingsChange},
    validate,
};
use gtk::glib;

use crate::{dialogs::show_error, rendering::Rendering};

mod imp {
    use adw::subclass::prelude::*;
    use gtk::{CompositeTemplate, glib};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/settings.ui")]
    pub struct SettingsDialog {
        #[template_child]
        pub color_scheme: gtk::TemplateChild<adw::ComboRow>,
        #[template_child]
        pub password: gtk::TemplateChild<adw::EntryRow>,
        #[template_child]
        pub password_error: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub generate: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub skip_trash: gtk::TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub background_analysis: gtk::TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub folders: gtk::TemplateChild<adw::PreferencesGroup>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SettingsDialog {
        const NAME: &'static str = "FragbookSettingsDialog";
        type Type = super::SettingsDialog;
        type ParentType = adw::PreferencesDialog;

        fn class_init(class: &mut Self::Class) {
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for SettingsDialog {}
    impl WidgetImpl for SettingsDialog {}
    impl AdwDialogImpl for SettingsDialog {}
    impl PreferencesDialogImpl for SettingsDialog {}
}

glib::wrapper! {
    pub struct SettingsDialog(ObjectSubclass<imp::SettingsDialog>)
        @extends adw::PreferencesDialog, adw::Dialog, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

/// The dialog and what it shows
pub struct SettingsView {
    dialog: SettingsDialog,
    sender: Sender<Msg>,
    folder_rows: Vec<adw::ActionRow>,
    shown: Option<Settings>,
    /// Set while rendering, so that the switches' own signals don't come back as changes
    rendering: Rendering,
    closed: Rc<Cell<bool>>,
}

impl SettingsView {
    /// Opens the dialog over `parent`
    pub fn open(parent: &gtk::Widget, sender: &Sender<Msg>) -> Self {
        let dialog: SettingsDialog = glib::Object::new();
        let imp = dialog.imp();
        let rendering = Rendering::default();
        let change = {
            let sender = sender.clone();
            move |change: SettingsChange| {
                let _closed = sender.try_send(Msg::ChangeSettings(change));
            }
        };

        // The model first, as setting one selects its first item
        imp.color_scheme.set_model(Some(&gtk::StringList::new(
            &ColorScheme::ALL.map(ColorScheme::label),
        )));
        imp.color_scheme.connect_selected_notify({
            let change = change.clone();
            let rendering = rendering.clone();
            move |row| {
                let scheme = usize::try_from(row.selected())
                    .ok()
                    .and_then(|index| ColorScheme::ALL.get(index));
                if let Some(scheme) = scheme
                    && !rendering.is_on()
                {
                    change(SettingsChange::ColorScheme(*scheme));
                }
            }
        });
        // As it's typed, but not as a render shows the password the settings hold, which may be
        // DemoMan's, that its launch options took
        imp.password.connect_changed({
            let label = imp.password_error.get();
            let rendering = rendering.clone();
            move |row| {
                if !rendering.is_on() {
                    show_password_error(row, &label, validate::rcon_password(&row.text()).err());
                }
            }
        });
        imp.password.connect_apply({
            let change = change.clone();
            let label = imp.password_error.get();
            move |row| {
                let password = row.text();
                let checked = validate::rcon_password(&password);
                show_password_error(row, &label, checked.err());
                if checked.is_ok() {
                    change(SettingsChange::RconPassword(password.as_str().into()));
                }
            }
        });
        imp.generate.connect_clicked({
            let change = change.clone();
            move |_button| change(SettingsChange::RconPassword(settings::random_password()))
        });
        imp.skip_trash.connect_active_notify({
            let change = change.clone();
            let rendering = rendering.clone();
            move |row| {
                if !rendering.is_on() {
                    change(SettingsChange::SkipTrash(row.is_active()));
                }
            }
        });
        imp.background_analysis.connect_active_notify({
            let rendering = rendering.clone();
            move |row| {
                if !rendering.is_on() {
                    change(SettingsChange::BackgroundAnalysis(row.is_active()));
                }
            }
        });
        let closed = Rc::new(Cell::new(false));
        dialog.connect_closed({
            let sender = sender.clone();
            let closed = Rc::clone(&closed);
            move |_dialog| {
                closed.set(true);
                let _closed = sender.try_send(Msg::ShowSettings(false));
            }
        });
        dialog.present(Some(parent));

        Self {
            dialog,
            sender: sender.clone(),
            folder_rows: Vec::new(),
            shown: None,
            rendering,
            closed,
        }
    }

    /// Whether it has closed itself. The message it sent then can come in the same batch as
    /// one that opens it again, whose render would otherwise keep it as though it showed.
    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }

    pub fn close(&self) {
        self.dialog.force_close();
    }

    pub fn render(&mut self, settings: &Settings) {
        if self.shown.as_ref() == Some(settings) {
            return;
        }
        let imp = self.dialog.imp();

        self.rendering.during(|| {
            // The row keeps what's being typed until it's applied
            if self
                .shown
                .as_ref()
                .is_none_or(|shown| shown.rcon_password != settings.rcon_password)
            {
                imp.password.set_text(settings.rcon_password.as_str());
                show_password_error(&imp.password, &imp.password_error, None);
            }
            if let Some(index) = ColorScheme::ALL
                .iter()
                .position(|scheme| *scheme == settings.color_scheme)
                .and_then(|index| u32::try_from(index).ok())
            {
                imp.color_scheme.set_selected(index);
            }
            imp.skip_trash.set_active(settings.skip_trash);
            imp.background_analysis
                .set_active(settings.background_analysis);
        });

        if self
            .shown
            .as_ref()
            .is_none_or(|shown| shown.demo_dirs != settings.demo_dirs)
        {
            self.render_folders(&settings.demo_dirs);
        }
        self.shown = Some(settings.clone());
    }

    fn render_folders(&mut self, demo_dirs: &[DemoDir]) {
        let group = &self.dialog.imp().folders;
        for row in self.folder_rows.drain(..) {
            group.remove(&row);
        }

        for dir in demo_dirs {
            let row = adw::ActionRow::builder()
                .title(dir.label.as_str())
                .subtitle(dir.path.as_str())
                .use_markup(false)
                .build();
            let remove = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove Folder")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            remove.connect_clicked({
                let sender = self.sender.clone();
                let path = dir.path.clone();
                move |_button| {
                    let _closed =
                        sender.try_send(Msg::ChangeSettings(SettingsChange::RemoveDemoDir {
                            path: path.clone(),
                        }));
                }
            });
            row.add_suffix(&remove);
            group.add(&row);
            self.folder_rows.push(row);
        }
    }
}

/// Shows `error` under the password row, which is marked invalid meanwhile, or that it has none
fn show_password_error(row: &adw::EntryRow, label: &gtk::Label, error: Option<&str>) {
    show_error(label, error);
    // Every widget is accessible, which the binding of `AdwEntryRow` doesn't say
    let row = row.upcast_ref::<gtk::Widget>();
    if error.is_some() {
        row.add_css_class("error");
        row.update_state(&[gtk::accessible::State::Invalid(
            gtk::AccessibleInvalidState::True,
        )]);
    } else {
        row.remove_css_class("error");
        row.reset_state(gtk::AccessibleState::Invalid);
    }
}
