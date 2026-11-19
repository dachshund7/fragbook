//! The RCON setup page, and the RCON console of debug builds

use adw::{prelude::*, subclass::prelude::*};
use async_channel::Sender;
use fragbook_app::screens::{
    Context, Msg, PageId, PageMsg,
    rcon_pages::{ConsoleMsg, Line, RconConsole, RconSetup, SetupMsg, TestResult},
};
use gtk::{gio, glib};

use crate::header::HeaderEnd;

mod imp {
    use adw::subclass::prelude::*;
    use gtk::{CompositeTemplate, glib};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/rcon-setup.ui")]
    pub struct RconSetupPage {
        #[template_child]
        pub header_end: gtk::TemplateChild<crate::header::HeaderEnd>,
        #[template_child]
        pub launch_options: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub test: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub result: gtk::TemplateChild<gtk::Label>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RconSetupPage {
        const NAME: &'static str = "FragbookRconSetupPage";
        type Type = super::RconSetupPage;
        type ParentType = adw::NavigationPage;

        fn class_init(class: &mut Self::Class) {
            <crate::header::HeaderEnd as glib::prelude::StaticTypeExt>::ensure_type();
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for RconSetupPage {}
    impl WidgetImpl for RconSetupPage {}
    impl NavigationPageImpl for RconSetupPage {}

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/rcon-console.ui")]
    pub struct RconConsolePage {
        #[template_child]
        pub header_end: gtk::TemplateChild<crate::header::HeaderEnd>,
        #[template_child]
        pub scroller: gtk::TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub lines: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub command: gtk::TemplateChild<gtk::Entry>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RconConsolePage {
        const NAME: &'static str = "FragbookRconConsolePage";
        type Type = super::RconConsolePage;
        type ParentType = adw::NavigationPage;

        fn class_init(class: &mut Self::Class) {
            <crate::header::HeaderEnd as glib::prelude::StaticTypeExt>::ensure_type();
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for RconConsolePage {}
    impl WidgetImpl for RconConsolePage {}
    impl NavigationPageImpl for RconConsolePage {}
}

glib::wrapper! {
    pub struct RconSetupPage(ObjectSubclass<imp::RconSetupPage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

glib::wrapper! {
    pub struct RconConsolePage(ObjectSubclass<imp::RconConsolePage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

pub struct RconSetupView {
    page: RconSetupPage,
}

impl RconSetupView {
    pub fn new(id: PageId, sender: &Sender<Msg>) -> Self {
        let page: RconSetupPage = glib::Object::new();

        let actions = gio::SimpleActionGroup::new();
        for (name, msg) in [
            ("copy", SetupMsg::Copy),
            ("open-properties", SetupMsg::OpenProperties),
            ("test", SetupMsg::Test),
        ] {
            let action = gio::SimpleAction::new(name, None);
            let sender = sender.clone();
            action.connect_activate(move |_action, _parameter| {
                let _closed = sender.try_send(Msg::Page(id, PageMsg::RconSetup(msg)));
            });
            actions.add_action(&action);
        }
        page.insert_action_group("setup", Some(&actions));

        Self { page }
    }

    pub fn page(&self) -> &adw::NavigationPage {
        self.page.upcast_ref()
    }

    pub fn header_end(&self) -> HeaderEnd {
        self.page.imp().header_end.get()
    }

    pub fn render(&self, setup: &RconSetup, context: &Context) {
        let imp = self.page.imp();
        imp.launch_options
            .set_label(&RconSetup::launch_options(context));
        imp.test
            .set_sensitive(setup.test() != Some(&TestResult::Running));

        let result = &imp.result;
        for css_class in ["success", "error"] {
            result.remove_css_class(css_class);
        }
        match setup.test() {
            None | Some(TestResult::Running) => result.set_visible(false),
            Some(TestResult::Succeeded) => {
                result.set_label("Success! Fragbook can control TF2.");
                result.add_css_class("success");
                result.set_visible(true);
            }
            Some(TestResult::Failed(reason)) => {
                result.set_label(reason);
                result.add_css_class("error");
                result.set_visible(true);
            }
        }
    }
}

pub struct RconConsoleView {
    page: RconConsolePage,
    shown_lines: usize,
}

impl RconConsoleView {
    pub fn new(id: PageId, sender: Sender<Msg>) -> Self {
        let page: RconConsolePage = glib::Object::new();
        page.connect_shown(|page| {
            page.imp().command.grab_focus();
        });
        page.imp().command.connect_activate(move |entry| {
            let command = entry.text().to_string();
            entry.set_text("");
            let _closed = sender.try_send(Msg::Page(
                id,
                PageMsg::RconConsole(ConsoleMsg::Send(command)),
            ));
        });

        Self {
            page,
            shown_lines: 0,
        }
    }

    pub fn page(&self) -> &adw::NavigationPage {
        self.page.upcast_ref()
    }

    pub fn header_end(&self) -> HeaderEnd {
        self.page.imp().header_end.get()
    }

    pub fn render(&mut self, console: &RconConsole) {
        let imp = self.page.imp();
        let new_lines = console.lines().get(self.shown_lines..).unwrap_or_default();
        if new_lines.is_empty() {
            return;
        }

        for line in new_lines {
            let (text, css_class) = match line {
                Line::Request(command) => (format!("> {command}"), "console-request"),
                Line::Response(answer) => (answer.clone(), "monospace"),
                Line::Error(error) => (error.clone(), "error"),
            };
            imp.lines.append(
                &gtk::Label::builder()
                    .label(text)
                    .use_markup(false)
                    .xalign(0.0)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .selectable(true)
                    .css_classes(["monospace", css_class])
                    .build(),
            );
        }
        self.shown_lines = console.lines().len();

        // Scroll to the end once the new lines are laid out
        let scroller = imp.scroller.get();
        glib::idle_add_local_once(move || {
            let adjustment = scroller.vadjustment();
            adjustment.set_value(adjustment.upper() - adjustment.page_size());
        });
    }
}
