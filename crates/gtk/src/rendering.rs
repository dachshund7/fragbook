//! What views share as they render: the flag a view raises meanwhile, which the handlers of
//! widgets whose state the model owns check, so that a render doesn't come back as a click, and
//! setting tooltips only as they change, or making them as they show

use std::{cell::Cell, rc::Rc};

use gtk::prelude::*;

/// Shared by a view and the handlers it connects
#[derive(Clone, Default)]
pub struct Rendering(Rc<Cell<bool>>);

impl Rendering {
    /// Whether a render is setting the widgets, rather than the user
    pub fn is_on(&self) -> bool {
        self.0.get()
    }

    /// Runs `render` with the flag up
    pub fn during<T>(&self, render: impl FnOnce() -> T) -> T {
        self.0.set(true);
        let rendered = render();
        self.0.set(false);
        rendered
    }
}

/// Sets `widget`'s tooltip where it changes. Setting one on a visible widget queries the
/// pointer's position, a round trip to the X server, even to the text it has before GTK 4.20,
/// and every message renders. An empty one is none, as GTK keeps it.
pub fn set_tooltip(widget: &impl IsA<gtk::Widget>, text: Option<&str>) {
    let text = text.filter(|text| !text.is_empty());
    if widget.tooltip_text().as_deref() != text {
        widget.set_tooltip_text(text);
    }
}

/// Gives `widget` the style class `class`, or takes it away, where that changes: setting a class
/// restyles a widget even when it has it
pub fn set_css_class(widget: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if widget.has_css_class(class) != on {
        if on {
            widget.add_css_class(class);
        } else {
            widget.remove_css_class(class);
        }
    }
}

/// Marks `widget` as holding what's invalid, or not: the `error` style class, and the accessible
/// Invalid state
pub fn set_invalid(widget: &impl IsA<gtk::Widget>, invalid: bool) {
    // Every widget is accessible, which the bindings of some (`AdwEntryRow`) don't say
    let widget = widget.upcast_ref::<gtk::Widget>();
    if invalid {
        widget.add_css_class("error");
        widget.update_state(&[gtk::accessible::State::Invalid(
            gtk::AccessibleInvalidState::True,
        )]);
    } else {
        widget.remove_css_class("error");
        widget.reset_state(gtk::AccessibleState::Invalid);
    }
}

/// Gives `widget` a tooltip of `text` made as it shows, for the widgets of a list's rows, which
/// a `ListView` builds by the 200 as it first shows. Setting a tooltip on a visible widget, even
/// one not in a window yet, grabs the X server and queries the pointer's position, about 150 µs
/// under Xvfb, whatever GTK's version, as the text changes from none. The text is the widget's
/// accessible label too, which GTK would otherwise take from the tooltip.
pub fn set_tooltip_on_demand(widget: &impl IsA<gtk::Widget>, text: &'static str) {
    let widget = widget.upcast_ref::<gtk::Widget>();
    widget.update_property(&[gtk::accessible::Property::Label(text)]);
    widget.set_has_tooltip(true);
    widget.connect_query_tooltip(move |_widget, _x, _y, _keyboard, tooltip| {
        tooltip.set_text(Some(text));
        true
    });
}
