//! The timeline's rows, drawn from the segments `fragbook_app::describe` makes of a highlight
//!
//! The list binds about ten rows for each step of the scroll wheel (see `library.rs`), so a row
//! keeps the widgets it has built, hiding those a highlight doesn't use, and shows each segment in
//! one of the kind that shows it, and its tooltips are made as they show: setting one has GTK
//! look for the pointer, a round trip to the display server, even for a label not in a window
//! yet.

use fragbook_app::describe::{self, Align, Row, Segment};
use fragbook_core::demo::analyzer::Team;
use gtk::{gdk, glib, prelude::*};

use crate::images::{Images, ThemedTexture};

/// The CSS class of a team's color
pub const fn team_class(team: Team) -> &'static str {
    match team {
        Team::Red => "team-red",
        Team::Blue => "team-blue",
        Team::Other | Team::Spectator => "team-other",
    }
}

/// Shows `row`'s segments in `content`, aligned as the row says, in order at its start: each in
/// the first widget after the previous segment's that can show it, else in a new one. The
/// widgets left over are hidden, for the highlights to come.
pub fn render(content: &gtk::Box, row: &Row, images: &Images) {
    content.set_halign(match row.align {
        Align::Left => gtk::Align::Start,
        Align::Center => gtk::Align::Center,
        Align::Right => gtk::Align::End,
    });

    // The widget after the previous segment's, or the first
    let after = |before: Option<&gtk::Widget>| {
        before.map_or_else(|| content.first_child(), WidgetExt::next_sibling)
    };
    // The widget of the segment before, after which the next goes
    let mut before: Option<gtk::Widget> = None;
    for segment in &row.segments {
        let next = after(before.as_ref());
        let widget = if let Some(widget) =
            std::iter::successors(next.clone(), WidgetExt::next_sibling)
                .find(|widget| show(widget, segment, images))
        {
            if Some(&widget) != next.as_ref() {
                content.reorder_child_after(&widget, before.as_ref());
            }
            widget.set_visible(true);
            widget
        } else {
            let widget = new_widget(segment, images);
            content.insert_child_after(&widget, before.as_ref());
            widget
        };
        before = Some(widget);
    }

    for widget in std::iter::successors(after(before.as_ref()), WidgetExt::next_sibling) {
        widget.set_visible(false);
    }
}

/// Shows the tooltips of the segments in `content`, those of the row `shown` gives, as they show
pub fn show_tooltips(content: &gtk::Box, shown: impl Fn() -> Option<Row> + 'static) {
    content.set_has_tooltip(true);
    content.connect_query_tooltip(move |content, x, y, _keyboard, tooltip| {
        // Only labels show segments with tooltips: the row isn't described for the others
        let Some((index, widget)) =
            segment_at(content, x, y).filter(|(_index, widget)| widget.is::<gtk::Label>())
        else {
            return false;
        };
        let row = shown();
        let Some(text) = row
            .as_ref()
            .and_then(|row| row.segments.get(index)?.tooltip())
        else {
            return false;
        };

        tooltip.set_text(Some(text));
        // So that another segment's tooltip shows anew, as a widget's own would
        if let Some(bounds) = widget.compute_bounds(content) {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a widget's place in its row fits in its type"
            )]
            let (x, y) = (bounds.x().round() as i32, bounds.y().round() as i32);
            tooltip.set_tip_area(&gdk::Rectangle::new(x, y, widget.width(), widget.height()));
        }
        true
    });
}

/// The position of the segment at `x`, `y` in `content`, and its widget
fn segment_at(content: &gtk::Box, x: i32, y: i32) -> Option<(usize, gtk::Widget)> {
    let mut widget = content.pick(f64::from(x), f64::from(y), gtk::PickFlags::DEFAULT)?;
    // The segment's own, which holds the widget picked in a killstreak
    while widget.parent().as_ref() != Some(content.upcast_ref()) {
        widget = widget.parent()?;
    }
    // Those of the segments are the shown ones, at the start
    let index = std::iter::successors(widget.prev_sibling(), WidgetExt::prev_sibling)
        .filter(WidgetExt::is_visible)
        .count();

    Some((index, widget))
}

/// A widget of the kind that shows `segment`, showing it
fn new_widget(segment: &Segment, images: &Images) -> gtk::Widget {
    let widget: gtk::Widget = match segment {
        // Ellipsized, so that the longest chat message doesn't set the list's width, and the
        // window's with it. Not wrapping: a horizontal box of wrapping labels measures a natural
        // height below its minimum, which GTK warns of.
        Segment::Text(_) | Segment::Player { .. } | Segment::Team(_) | Segment::Note { .. } => {
            gtk::Label::builder()
                .use_markup(false)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build()
                .upcast()
        }
        Segment::KillIcon(_) => {
            let picture = ThemedTexture::picture(None);
            picture.set_margin_start(4);
            picture.set_margin_end(4);
            picture.upcast()
        }
        Segment::Killstreak(_) => {
            let streak = gtk::Box::builder()
                .spacing(2)
                .valign(gtk::Align::Center)
                .margin_start(4)
                .build();
            streak.append(&gtk::Label::builder().css_classes(["heading"]).build());
            streak.append(&ThemedTexture::picture(images.killstreak_icon().as_ref()));
            streak.upcast()
        }
    };
    show(&widget, segment, images);

    widget
}

/// Shows `segment` in `widget` if it's of the kind that shows it, and says whether it was
fn show(widget: &gtk::Widget, segment: &Segment, images: &Images) -> bool {
    match segment {
        Segment::Text(text) => show_label(widget, text, None, None),
        Segment::Player { name, team } => show_label(widget, name, Some(team_class(*team)), None),
        Segment::Team(team) => show_label(
            widget,
            describe::team_name(*team),
            Some(team_class(*team)),
            None,
        ),
        // Its explanation for screen readers too, which would otherwise read it from a tooltip
        // set as text
        Segment::Note { text, tooltip } => {
            show_label(widget, text, Some("dim-label"), Some(tooltip))
        }
        Segment::KillIcon(name) => widget
            .downcast_ref::<gtk::Picture>()
            .map(|picture| picture.set_paintable(images.kill_icon(name).as_ref()))
            .is_some(),
        Segment::Killstreak(count) => widget
            .downcast_ref::<gtk::Box>()
            .and_then(gtk::Box::first_child)
            .and_downcast::<gtk::Label>()
            .map(|label| label.set_label(&count.to_string()))
            .is_some(),
    }
}

/// Shows `text` in `widget` if it's a label, with the CSS class and the accessible description,
/// and says whether it was
fn show_label(
    widget: &gtk::Widget,
    text: &str,
    class: Option<&str>,
    description: Option<&str>,
) -> bool {
    let Some(label) = widget.downcast_ref::<gtk::Label>() else {
        return false;
    };
    label.set_label(text);
    // Only when it changes, as setting the classes restyles the label even when they're the same
    if !label
        .css_classes()
        .iter()
        .map(glib::GString::as_str)
        .eq(class)
    {
        label.set_css_classes(class.as_slice());
    }
    if let Some(description) = description {
        label.update_property(&[gtk::accessible::Property::Description(description)]);
    } else {
        label.reset_property(gtk::AccessibleProperty::Description);
    }

    true
}
