//! The details page's players: the teams' tables, the spectators, and the chosen player's
//! classes and scoreboard

use std::{rc::Rc, sync::Arc};

use adw::subclass::prelude::*;
use fragbook_app::{
    players::{self, SCOREBOARD_STATS, ScoreboardTab, Teams},
    screens::details::{Details, Msg},
};
use fragbook_core::demo::analyzer::{GameSummary, PlayerSummary, UserId};
use gtk::{glib, prelude::*};

use crate::{class_bar::ClassBar, images::Images, rendering::Rendering, segments::team_class};

mod imp {
    use std::cell::{Cell, RefCell};

    use adw::subclass::prelude::*;
    use gtk::{CompositeTemplate, glib};

    #[derive(CompositeTemplate, Default)]
    #[template(resource = "/io/github/dachshund7/Fragbook/ui/players.ui")]
    pub struct PlayersTab {
        #[template_child]
        pub blue_score: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub red_score: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub teams: gtk::TemplateChild<gtk::Box>,
        /// Whether the details page has its narrow layout
        pub narrow: Cell<bool>,
        /// The scoreboard's cells, with their rows and columns in `SCOREBOARD_STATS`
        pub cells: RefCell<Vec<(gtk::Widget, i32, i32)>>,
        #[template_child]
        pub blue_list: gtk::TemplateChild<gtk::ListBox>,
        #[template_child]
        pub red_list: gtk::TemplateChild<gtk::ListBox>,
        #[template_child]
        pub spectators: gtk::TemplateChild<gtk::FlowBox>,
        #[template_child]
        pub player_box: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub player_name: gtk::TemplateChild<gtk::Label>,
        #[template_child]
        pub steam: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub copy_steam_id: gtk::TemplateChild<gtk::Button>,
        #[template_child]
        pub class_bar: gtk::TemplateChild<crate::class_bar::ClassBar>,
        #[template_child]
        pub scoreboard_tabs: gtk::TemplateChild<gtk::Box>,
        #[template_child]
        pub scoreboard: gtk::TemplateChild<gtk::Grid>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PlayersTab {
        const NAME: &'static str = "FragbookPlayersTab";
        type Type = super::PlayersTab;
        type ParentType = gtk::Box;

        fn class_init(class: &mut Self::Class) {
            <crate::class_bar::ClassBar as glib::prelude::StaticTypeExt>::ensure_type();
            class.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PlayersTab {}
    impl WidgetImpl for PlayersTab {}
    impl BoxImpl for PlayersTab {}
}

glib::wrapper! {
    pub struct PlayersTab(ObjectSubclass<imp::PlayersTab>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

/// What the tab shows: a parse, a player and a scoreboard. The parse is held, not only its
/// address, which a parse loaded again could have once this one was freed.
type Shown = (Arc<GameSummary>, Option<UserId>, ScoreboardTab);

pub struct Players {
    tab: PlayersTab,
    empty: adw::StatusPage,
    stack: gtk::Stack,
    shown: Option<Shown>,
    /// The teams' rows, by player
    rows: Vec<(UserId, gtk::ListBoxRow)>,
    /// Set while rendering, so that the toggle buttons' own signals don't come back as clicks
    rendering: Rendering,
}

impl Players {
    pub fn new(send: &Rc<dyn Fn(Msg)>) -> Self {
        let stack = gtk::Stack::new();
        let tab: PlayersTab = glib::Object::new();
        // A row's name is its player's user ID
        for list in [&tab.imp().blue_list, &tab.imp().red_list] {
            list.connect_row_activated({
                let send = Rc::clone(send);
                move |_list, row| {
                    if let Ok(user_id) = row.widget_name().parse::<u16>() {
                        send(Msg::Player(user_id.into()));
                    }
                }
            });
        }
        let empty = adw::StatusPage::builder()
            .icon_name("system-users-symbolic")
            .title("No Players in This Demo")
            .build();
        stack.add_named(&tab, Some("players"));
        stack.add_named(&empty, Some("empty"));

        Self {
            tab,
            empty,
            stack,
            shown: None,
            rows: Vec::new(),
            rendering: Rendering::default(),
        }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.stack.upcast_ref()
    }

    pub const fn tab(&self) -> &PlayersTab {
        &self.tab
    }

    pub fn render(
        &mut self,
        details: &Details,
        summary: &Arc<GameSummary>,
        images: &Images,
        send: &Rc<dyn Fn(Msg)>,
    ) {
        let (player, scoreboard) = (details.player(), details.scoreboard());
        let summary_changed = match &self.shown {
            Some((shown, shown_player, shown_scoreboard)) if Arc::ptr_eq(shown, summary) => {
                if (*shown_player, *shown_scoreboard) == (player, scoreboard) {
                    return;
                }
                false
            }
            _ => true,
        };
        self.shown = Some((Arc::clone(summary), player, scoreboard));

        if summary.players.is_empty() {
            self.stack.set_visible_child(&self.empty);
            return;
        }
        self.stack.set_visible_child(&self.tab);

        if summary_changed {
            self.rows = self.render_teams(summary, images, send);
        }
        for (user_id, row) in &self.rows {
            if Some(*user_id) == details.player() {
                row.add_css_class("chosen-player");
            } else {
                row.remove_css_class("chosen-player");
            }
        }
        let player = details.player().and_then(|user_id| {
            summary
                .players
                .iter()
                .find(|player| player.user_id == user_id)
        });
        self.render_player(summary, player, details.scoreboard(), images, send);
    }

    /// Fills the teams' tables and the spectators, and returns the tables' rows
    fn render_teams(
        &self,
        summary: &GameSummary,
        images: &Images,
        send: &Rc<dyn Fn(Msg)>,
    ) -> Vec<(UserId, gtk::ListBoxRow)> {
        let imp = self.tab.imp();
        imp.blue_score
            .set_label(&format!("BLU {}", summary.blue_team_score));
        imp.red_score
            .set_label(&format!("{} RED", summary.red_team_score));

        let teams = Teams::of(summary);
        let mut rows = Vec::new();
        for (list, team) in [(&imp.blue_list, &teams.blue), (&imp.red_list, &teams.red)] {
            list.remove_all();
            list.append(&header_row());
            for player in team {
                let row = player_row(player, images);
                list.append(&row);
                rows.push((player.user_id, row));
            }
        }

        while let Some(child) = imp.spectators.first_child() {
            imp.spectators.remove(&child);
        }
        if !teams.others.is_empty() {
            imp.spectators.append(&gtk::Label::new(Some("Spectators:")));
        }
        for player in &teams.others {
            let button = gtk::Button::builder()
                .label(player.name.as_str())
                .css_classes(["flat"])
                .build();
            let user_id = player.user_id;
            button.connect_clicked({
                let send = Rc::clone(send);
                move |_button| send(Msg::Player(user_id))
            });
            imp.spectators.append(&button);
        }
        imp.spectators.set_visible(!teams.others.is_empty());

        rows
    }

    fn render_player(
        &self,
        summary: &GameSummary,
        player: Option<&PlayerSummary>,
        tab: ScoreboardTab,
        images: &Images,
        send: &Rc<dyn Fn(Msg)>,
    ) {
        let imp = self.tab.imp();
        let Some(player) = player else {
            imp.player_box.set_visible(false);
            return;
        };
        imp.player_box.set_visible(true);

        imp.player_name.set_label(&player.name);
        let has_steam_id = players::steam_id(player).is_some();
        for (button, action) in [
            (&imp.steam, "details.steam-profile"),
            (&imp.copy_steam_id, "details.copy-steam-id"),
        ] {
            button.set_visible(has_steam_id);
            // The target first: the action takes one
            button.set_action_target_value(Some(&u16::from(player.user_id).to_variant()));
            button.set_action_name(Some(action));
        }
        let class_bar: &ClassBar = &imp.class_bar;
        class_bar.set_classes(
            &players::class_times(player, summary.interval_per_tick),
            images,
        );

        let (scoreboard, shown_tab) = players::scoreboard(player, tab);
        self.rendering.during(|| {
            while let Some(child) = imp.scoreboard_tabs.first_child() {
                imp.scoreboard_tabs.remove(&child);
            }
            let tabs = std::iter::once((ScoreboardTab::Match, "Match".to_owned(), true)).chain(
                players::round_tabs(summary, player)
                    .into_iter()
                    .map(|round| {
                        (
                            ScoreboardTab::Round(round.round),
                            round.label,
                            round.enabled,
                        )
                    }),
            );
            let mut group: Option<gtk::ToggleButton> = None;
            for (scoreboard_tab, label, enabled) in tabs {
                let button = gtk::ToggleButton::builder()
                    .label(label.as_str())
                    .sensitive(enabled)
                    .active(scoreboard_tab == shown_tab)
                    .build();
                button.set_group(group.as_ref());
                group.get_or_insert_with(|| button.clone());
                button.connect_toggled({
                    let send = Rc::clone(send);
                    let rendering = self.rendering.clone();
                    move |button| {
                        if button.is_active() && !rendering.is_on() {
                            send(Msg::Scoreboard(scoreboard_tab));
                        }
                    }
                });
                imp.scoreboard_tabs.append(&button);
            }
        });

        while let Some(child) = imp.scoreboard.first_child() {
            imp.scoreboard.remove(&child);
        }
        let mut cells = imp.cells.borrow_mut();
        cells.clear();
        for (row, stats) in (0..).zip(SCOREBOARD_STATS) {
            for (column, (label, value)) in (0..).zip(stats) {
                let value = value(scoreboard);
                let cell = gtk::Box::builder().spacing(12).build();
                cell.append(
                    &gtk::Label::builder()
                        .label(label)
                        .xalign(0.0)
                        .hexpand(true)
                        .css_classes(["dim-label"])
                        .build(),
                );
                let value_label = gtk::Label::new(Some(&value.to_string()));
                if value > 0 {
                    value_label.add_css_class("stat-nonzero");
                }
                cell.append(&value_label);
                let (x, y) = cell_position(row, column, imp.narrow.get());
                imp.scoreboard.attach(&cell, x, y, 1, 1);
                cells.push((cell.upcast(), row, column));
            }
        }
    }
}

impl PlayersTab {
    /// Lays the tab out for the details page's narrow layout, or back: the teams' tables one
    /// above the other, and the scoreboard in two columns
    pub fn set_narrow(&self, narrow: bool) {
        let imp = self.imp();
        if imp.narrow.replace(narrow) == narrow {
            return;
        }
        imp.teams.set_orientation(if narrow {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        });
        for (cell, row, column) in imp.cells.borrow().iter() {
            imp.scoreboard.remove(cell);
            let (x, y) = cell_position(*row, *column, narrow);
            imp.scoreboard.attach(cell, x, y, 1, 1);
        }
    }
}

/// Where the scoreboard's stat at `row` and `column` of `SCOREBOARD_STATS` goes: there, or in
/// a narrow layout in two columns, the right half under the left, so that each column of related
/// stats stays together
fn cell_position(row: i32, column: i32, narrow: bool) -> (i32, i32) {
    // 4, from the type
    let rows = i32::try_from(SCOREBOARD_STATS.len()).unwrap_or(i32::MAX);

    if narrow {
        (column % 2, row + rows * (column / 2))
    } else {
        (column, row)
    }
}

/// The columns' names, as a row that can't be chosen
fn header_row() -> gtk::ListBoxRow {
    gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&columns(
            "Name",
            ["Score", "K", "A", "D"],
            None,
            &["dim-label", "caption-heading"],
        ))
        .build()
}

fn player_row(player: &PlayerSummary, images: &Images) -> gtk::ListBoxRow {
    let scoreboard = &player.scoreboard;
    let values = [
        scoreboard.points,
        scoreboard.kills,
        scoreboard.assists,
        scoreboard.deaths,
    ]
    .map(|value| value.to_string());
    let icon = players::primary_class(player).and_then(|class| images.class_icon(class));
    let team = team_class(players::primary_team(player));
    let content = columns(
        &player.name,
        [&values[0], &values[1], &values[2], &values[3]].map(String::as_str),
        icon.as_ref(),
        &[],
    );
    if let Some(name) = content.first_child().and_then(|first| first.next_sibling()) {
        name.add_css_class(team);
    }

    gtk::ListBoxRow::builder()
        .child(&content)
        .name(u16::from(player.user_id).to_string())
        .build()
}

/// A row of the teams' tables: a class icon, the name, and four numbers in fixed columns
fn columns(
    name: &str,
    values: [&str; 4],
    icon: Option<&gtk::gdk::Texture>,
    css_classes: &[&str],
) -> gtk::Box {
    let row = gtk::Box::builder()
        .spacing(12)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .build();
    // An image, not a picture: a picture of the square icon is as high as it is wide, so a row
    // grew when its table had height to spare, which the shorter team's table does
    let image = gtk::Image::builder().pixel_size(24).build();
    image.set_paintable(icon);
    row.append(&image);
    row.append(
        &gtk::Label::builder()
            .label(name)
            .use_markup(false)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(css_classes)
            .build(),
    );
    for value in values {
        row.append(
            &gtk::Label::builder()
                .label(value)
                .width_chars(5)
                .xalign(1.0)
                .css_classes(css_classes)
                .build(),
        );
    }

    row
}
