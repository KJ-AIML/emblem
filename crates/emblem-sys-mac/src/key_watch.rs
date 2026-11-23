//! The keys the recent-tab switcher (⌃Tab, P3e) needs while it runs: an `NSEvent` local monitor for
//! key-down and flags-changed, installed by `start` and removed by `stop` (the page may have the
//! keyboard, and `flagsChanged:` goes to its first responder, not to GPUI). No monitor at rest.
//!
//! Stream C of P3e builds this; the skeleton installs nothing.

/// A key the switcher reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchedKey {
    /// Tab (`back`: with ⇧).
    Tab {
        back: bool,
    },
    Up,
    Down,
    Escape,
    /// ⌃ was let go: the switch commits.
    ControlUp,
    /// Any other key.
    Other,
}

/// Starts watching: `on_event` gets each key and answers whether it took it (`true`: the key goes
/// no further). `false` when no monitor was installed (off the main thread, the skeleton).
pub fn start(on_event: Box<dyn FnMut(WatchedKey) -> bool>) -> bool {
    drop(on_event);
    false
}

/// Stops watching: the monitor goes. Nothing to do when none runs.
pub fn stop() {}
