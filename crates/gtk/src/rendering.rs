//! The flag a view raises while it renders, which the handlers of widgets whose state the model
//! owns check, so that a render doesn't come back as a click

use std::{cell::Cell, rc::Rc};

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
