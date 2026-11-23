//! Submenus filled when they open (P3e: History > Recently Visited, History > Recently Closed,
//! Bookmarks > All Bookmarks). GPUI builds each as an empty submenu; after every bar build the app
//! calls `attach`, which sets an `NSMenuDelegate` of this module on that submenu: when it opens it
//! asks `provider` for the rows of `root` (a folder's rows when a `Submenu` row opens), and a click
//! on a `Pick` row calls `on_pick` with its tag. A key press never builds rows.
//!
//! Stream C of P3e builds this; the skeleton attaches nothing and answers `false`.

use std::rc::Rc;

/// One row of a lazy submenu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyItem {
    pub title: String,
    pub kind: LazyKind,
}

/// What a row of a lazy submenu is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LazyKind {
    /// A row that calls `on_pick` with this tag.
    Pick(u64),
    /// A submenu whose rows the provider gives for this tag, when it opens.
    Submenu(u64),
    /// A row that cannot be clicked ("Nothing yet").
    Disabled,
    /// A separator line.
    Separator,
}

/// Attaches the lazy filler to the submenu titled `submenu` of the top menu titled `menu` in the
/// app's main menu. `false` when there is no such submenu (or off the main thread, or the
/// skeleton).
pub fn attach(
    menu: &str,
    submenu: &str,
    root: u64,
    provider: Rc<dyn Fn(u64) -> Vec<LazyItem>>,
    on_pick: Rc<dyn Fn(u64)>,
) -> bool {
    let _ = (menu, submenu, root, provider, on_pick);
    false
}
