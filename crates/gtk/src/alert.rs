//! A dialog laid out like an alert, whose buttons send messages
//!
//! `adw::AlertDialog` closes itself on a response, or, with `can-close` off, attempts to close
//! both before and after emitting it, so a close attempt can't tell Escape from a button. This
//! one can't close itself either, but only Escape and its close button attempt to.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;

mod imp {
    use adw::subclass::prelude::*;
    use gtk::{CompositeTemplate, glib};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/alert.ui")]
    pub struct Alert {
        #[template_child]
        pub heading: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub body: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub extra: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub cancel: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub confirm: gtk::TemplateChild<gtk::Button>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Alert {
        const NAME: &'static str = "FragbookAlert";
        type Type = super::Alert;
        type ParentType = adw::Dialog;

        fn class_init(class: &mut Self::Class) {
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Alert {}
    impl WidgetImpl for Alert {}
    impl AdwDialogImpl for Alert {}
}

glib::wrapper! {
    pub struct Alert(ObjectSubclass<imp::Alert>)
        @extends adw::Dialog, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

/// How the confirming button looks
#[derive(Clone, Copy)]
pub enum Appearance {
    Suggested,
    Destructive,
}

impl Alert {
    /// An alert whose confirming button reads `confirm`. `on_confirm` runs for that button,
    /// `on_close` for Cancel, Escape and the close button.
    pub fn new(
        heading: &str,
        body: &str,
        confirm: &str,
        appearance: Appearance,
        on_confirm: impl Fn() + 'static,
        on_close: impl Fn() + Clone + 'static,
    ) -> Self {
        let alert: Self = glib::Object::new();
        let imp = alert.imp();

        imp.heading.set_label(heading);
        imp.body.set_label(body);
        imp.body.set_visible(!body.is_empty());
        imp.confirm.set_label(confirm);
        match appearance {
            Appearance::Suggested => {
                imp.confirm.add_css_class("suggested-action");
                // So that Return in its fields confirms
                alert.set_default_widget(Some(&*imp.confirm));
            }
            // Never the default, which Return pressed on a selectable label, as an error is,
            // presses too
            Appearance::Destructive => imp.confirm.add_css_class("destructive-action"),
        }

        imp.confirm.connect_clicked(move |_button| on_confirm());
        imp.cancel.connect_clicked({
            let on_close = on_close.clone();
            move |_button| on_close()
        });
        alert.connect_close_attempt(move |_alert| on_close());

        alert
    }

    pub fn extra(&self) -> gtk::Box {
        self.imp().extra.get()
    }

    pub fn set_confirm_label(&self, label: &str) {
        let confirm = &self.imp().confirm;
        // Each render sets it
        if confirm.label().as_deref() != Some(label) {
            confirm.set_label(label);
        }
    }

    pub fn set_confirm_enabled(&self, enabled: bool) {
        self.imp().confirm.set_sensitive(enabled);
    }

    /// Shows that Cancel was taken, while what it stops ends
    pub fn set_canceling(&self, canceling: bool) {
        let cancel = &self.imp().cancel;
        let label = if canceling { "Canceling…" } else { "_Cancel" };
        if cancel.label().as_deref() != Some(label) {
            cancel.set_label(label);
        }
        cancel.set_sensitive(!canceling);
    }

    /// Leaves only a Close button, as once a batch lists its failures
    pub fn only_close(&self) {
        let imp = self.imp();
        imp.confirm.set_visible(false);
        imp.cancel.set_label("_Close");
    }
}
