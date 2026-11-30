//! What every page's header bar ends with: the RCON indicator and the main menu

use adw::subclass::prelude::*;
use fragbook_app::rcon_monitor::RconStatus;
use gtk::{glib, prelude::*};

mod imp {
    use std::cell::RefCell;

    use adw::subclass::prelude::*;
    use fragbook_app::rcon_monitor::RconStatus;
    use gtk::{CompositeTemplate, glib, prelude::*};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/header-end.ui")]
    pub struct HeaderEnd {
        #[template_child]
        pub rcon_button: gtk::TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub rcon_popover: gtk::TemplateChild<gtk::Popover>,
        #[template_child]
        pub status: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub reason: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub help: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub set_up: gtk::TemplateChild<gtk::Button>,
        pub shown: RefCell<Option<RconStatus>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HeaderEnd {
        const NAME: &'static str = "FragbookHeaderEnd";
        type Type = super::HeaderEnd;
        type ParentType = gtk::Box;

        fn class_init(class: &mut Self::Class) {
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for HeaderEnd {
        fn constructed(&self) {
            self.parent_constructed();
            // The button runs an action of the window, which the popover doesn't close for.
            // Weak, as the popover holds the button, and the button the handler.
            let popover = self.rcon_popover.downgrade();
            self.set_up.connect_clicked(move |_button| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            });
            self.obj().render(&RconStatus::Unknown);
        }
    }

    impl WidgetImpl for HeaderEnd {}
    impl BoxImpl for HeaderEnd {}
}

glib::wrapper! {
    pub struct HeaderEnd(ObjectSubclass<imp::HeaderEnd>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl HeaderEnd {
    pub fn render(&self, status: &RconStatus) {
        let imp = self.imp();
        if imp.shown.borrow().as_ref() == Some(status) {
            return;
        }
        imp.shown.replace(Some(status.clone()));

        let (name, help, class) = match status {
            RconStatus::Unknown => ("unknown", "RCON connection not yet tested", None),
            RconStatus::Connected => (
                "connected",
                "Successfully connected to TF2.",
                Some("success"),
            ),
            RconStatus::Failed(_) => (
                "connection error",
                "Make sure TF2 is running and has the correct launch options set.",
                Some("error"),
            ),
        };
        imp.status.set_label(&format!("RCON status: {name}"));
        imp.help.set_label(help);
        match status {
            RconStatus::Failed(reason) => {
                imp.reason.set_label(&format!("Reason: {reason}"));
                imp.reason.set_visible(true);
            }
            RconStatus::Unknown | RconStatus::Connected => imp.reason.set_visible(false),
        }
        imp.set_up
            .set_visible(matches!(status, RconStatus::Failed(_)));

        let button = &imp.rcon_button;
        for css_class in ["success", "error"] {
            button.remove_css_class(css_class);
        }
        if let Some(class) = class {
            button.add_css_class(class);
        }
        button.set_tooltip_text(Some(&format!("RCON status: {name}")));
    }
}
