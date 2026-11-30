//! What views share as they render: the flag a view raises meanwhile, which the handlers of
//! widgets whose state the model owns check, so that a render doesn't come back as a click, and
//! setting tooltips only as they change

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
