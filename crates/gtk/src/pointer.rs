//! The hand pointer over what can be clicked, as in DemoMan
//!
//! GTK's CSS has no `cursor` property, and widgets come and go (list rows, popovers, dialogs), so
//! an emission hook on `GtkWidget::map` gives each clickable widget the `pointer` cursor when it
//! first shows: buttons of every kind (toggles, menu buttons, the tabs, the window's controls),
//! check buttons, switches, menu items, and the rows libadwaita highlights on hover, which carry
//! the `activatable` style class. Children inherit it, except those with a cursor of their own,
//! such as text fields. GTK doesn't pick insensitive widgets for the pointer, so a disabled button
//! shows the arrow.

use std::{ffi::c_uint, ptr};

use gtk::{
    gdk,
    glib::{self, gobject_ffi, subclass::signal::SignalId, translate::IntoGlib},
    prelude::*,
};

/// Adds the hook, once, after GTK is initialized
pub fn install() {
    // A class's signals exist once the class is initialized, which no widget may have done yet
    let _class = glib::Class::<gtk::Widget>::from_type(gtk::Widget::static_type());
    let Some(map) = SignalId::lookup("map", gtk::Widget::static_type()) else {
        log::warn!("No map signal: buttons keep the arrow pointer");
        return;
    };
    // SAFETY: `on_map` has the signature of a `GSignalEmissionHook`, uses no data, and lives as
    // long as the program; the hook is never removed
    unsafe {
        gobject_ffi::g_signal_add_emission_hook(
            map.into_glib(),
            0,
            Some(on_map),
            ptr::null_mut(),
            None,
        );
    }
}

/// Gives the widget being mapped the hand pointer if it's clickable and has no cursor yet, and
/// keeps the hook
unsafe extern "C" fn on_map(
    _hint: *mut gobject_ffi::GSignalInvocationHint,
    n_values: c_uint,
    values: *const gobject_ffi::GValue,
    _data: glib::ffi::gpointer,
) -> glib::ffi::gboolean {
    if n_values > 0 && !values.is_null() {
        // SAFETY: the first of the signal's values is the instance it's emitted on, and
        // `glib::Value` is a transparent wrapper of `GValue`
        let instance = unsafe { &*values.cast::<glib::Value>() };
        if let Ok(widget) = instance.get::<gtk::Widget>()
            && widget.cursor().is_none()
            && is_clickable(&widget)
        {
            HAND.with(|hand| widget.set_cursor(hand.as_ref()));
        }
    }

    glib::ffi::GTRUE
}

thread_local! {
    /// The theme's hand, else X's own: without a cursor theme (X11 with no XSETTINGS daemon,
    /// `XCURSOR_THEME` or `Xcursor.theme`), GTK finds no `pointer`, and would show the arrow
    static HAND: Option<gdk::Cursor> =
        gdk::Cursor::from_name("pointer", gdk::Cursor::from_name("hand2", None).as_ref());
}

/// Gives the hand pointer to a widget the hook can't tell is clickable, as one with a gesture of
/// its own
pub fn set_hand(widget: &impl IsA<gtk::Widget>) {
    HAND.with(|hand| widget.set_cursor(hand.as_ref()));
}

fn is_clickable(widget: &gtk::Widget) -> bool {
    widget.is::<gtk::Button>()
        || widget.is::<gtk::CheckButton>()
        || widget.is::<gtk::Switch>()
        || widget.has_css_class("activatable")
        // A menu's items, whose type isn't public
        || widget.type_().name() == "GtkModelButton"
}
