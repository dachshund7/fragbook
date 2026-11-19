//! The timeline's rows, drawn from the segments `fragbook_app::describe` makes of a highlight

use fragbook_app::describe::{self, Align, Row, Segment};
use fragbook_core::demo::analyser::Team;
use gtk::prelude::*;

use crate::images::Images;

/// The CSS class of a team's colour
pub const fn team_class(team: Team) -> &'static str {
    match team {
        Team::Red => "team-red",
        Team::Blue => "team-blue",
        Team::Other | Team::Spectator => "team-other",
    }
}

/// Fills `content` with `row`'s segments, aligned as the row says
pub fn render(content: &gtk::Box, row: &Row, images: &Images) {
    while let Some(child) = content.first_child() {
        content.remove(&child);
    }
    content.set_halign(match row.align {
        Align::Left => gtk::Align::Start,
        Align::Center => gtk::Align::Center,
        Align::Right => gtk::Align::End,
    });

    for segment in &row.segments {
        let widget: gtk::Widget = match segment {
            Segment::Text(text) => label(text, &[]).upcast(),
            Segment::Player { name, team } => label(name, &[team_class(*team)]).upcast(),
            Segment::Team(team) => label(describe::team_name(*team), &[team_class(*team)]).upcast(),
            Segment::KillIcon(name) => {
                let (texture, width, height) = images.kill_icon(name);
                let picture = gtk::Picture::builder()
                    .width_request(width)
                    .height_request(height)
                    .can_shrink(false)
                    .valign(gtk::Align::Center)
                    .margin_start(4)
                    .margin_end(4)
                    .build();
                picture.set_paintable(texture.as_ref());
                picture.upcast()
            }
            Segment::Killstreak(count) => {
                let streak = gtk::Box::builder()
                    .spacing(2)
                    .valign(gtk::Align::Center)
                    .margin_start(4)
                    .build();
                streak.append(&label(&count.to_string(), &["heading"]));
                let icon = gtk::Picture::builder()
                    .width_request(17)
                    .height_request(16)
                    .can_shrink(true)
                    .build();
                icon.set_paintable(images.killstreak_icon().as_ref());
                streak.append(&icon);
                streak.upcast()
            }
            Segment::Note { text, tooltip } => {
                let note = label(text, &["dim-label"]);
                note.set_tooltip_text(Some(tooltip));
                note.upcast()
            }
        };
        content.append(&widget);
    }
}

fn label(text: &str, css_classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .use_markup(false)
        .css_classes(css_classes)
        .build()
}
