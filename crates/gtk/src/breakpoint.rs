//! The breakpoints below whose width a page switches to its narrow layout

use std::rc::Rc;

/// A breakpoint for `condition` that calls `follow(true)` as it applies and `follow(false)` as it
/// stops applying, for what its setters can't change; `None`, with an error logged, if the
/// condition doesn't parse. The caller adds the setters and adds it to a breakpoint bin.
pub fn narrow(condition: &str, follow: impl Fn(bool) + 'static) -> Option<adw::Breakpoint> {
    let parsed = adw::BreakpointCondition::parse(condition)
        .inspect_err(|error| log::error!("Bad breakpoint condition {condition:?}: {error}"))
        .ok()?;
    let breakpoint = adw::Breakpoint::new(parsed);
    let follow = Rc::new(follow);
    breakpoint.connect_apply({
        let follow = Rc::clone(&follow);
        move |_breakpoint| follow(true)
    });
    breakpoint.connect_unapply(move |_breakpoint| follow(false));

    Some(breakpoint)
}
