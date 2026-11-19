//! The demo folders, the first page

use adw::{prelude::*, subclass::prelude::*};
use async_channel::Sender;
use fragbook_app::{
    screens::{Msg, Route},
    settings::DemoDir,
};
use gtk::glib;

use crate::header::HeaderEnd;

mod imp {
    use adw::subclass::prelude::*;
    use gtk::{CompositeTemplate, glib};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/folders.ui")]
    pub struct FoldersPage {
        #[template_child]
        pub header_end: gtk::TemplateChild<crate::header::HeaderEnd>,
        #[template_child]
        pub stack: gtk::TemplateChild<gtk::Stack>,
        #[template_child]
        pub group: gtk::TemplateChild<adw::PreferencesGroup>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FoldersPage {
        const NAME: &'static str = "FragbookFoldersPage";
        type Type = super::FoldersPage;
        type ParentType = adw::NavigationPage;

        fn class_init(class: &mut Self::Class) {
            <crate::header::HeaderEnd as glib::prelude::StaticTypeExt>::ensure_type();
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for FoldersPage {}
    impl WidgetImpl for FoldersPage {}
    impl NavigationPageImpl for FoldersPage {}
}

glib::wrapper! {
    pub struct FoldersPage(ObjectSubclass<imp::FoldersPage>)
        @extends adw::NavigationPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The page and what it shows
pub struct Folders {
    page: FoldersPage,
    sender: Sender<Msg>,
    rows: Vec<adw::ActionRow>,
    shown: Option<Vec<DemoDir>>,
}

impl Folders {
    pub fn new(sender: Sender<Msg>) -> Self {
        Self {
            page: glib::Object::new(),
            sender,
            rows: Vec::new(),
            shown: None,
        }
    }

    pub fn page(&self) -> &adw::NavigationPage {
        self.page.upcast_ref()
    }

    pub fn header_end(&self) -> HeaderEnd {
        self.page.imp().header_end.get()
    }

    pub fn render(&mut self, demo_dirs: &[DemoDir]) {
        if self.shown.as_deref() == Some(demo_dirs) {
            return;
        }
        self.shown = Some(demo_dirs.to_vec());

        let imp = self.page.imp();
        for row in self.rows.drain(..) {
            imp.group.remove(&row);
        }
        for dir in demo_dirs {
            let row = adw::ActionRow::builder()
                .title(&dir.label)
                .subtitle(&dir.path)
                .activatable(true)
                .use_markup(false)
                .build();
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            row.connect_activated({
                let sender = self.sender.clone();
                let dir = dir.clone();
                move |_row| {
                    let _closed = sender.try_send(Msg::Open(Route::DemoList(dir.clone())));
                }
            });
            imp.group.add(&row);
            self.rows.push(row);
        }

        imp.stack.set_visible_child_name(if demo_dirs.is_empty() {
            "empty"
        } else {
            "list"
        });
    }
}
