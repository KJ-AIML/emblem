//! The lists of the menu bar built from the state (P3e decision 10): History > Recently Visited,
//! History > Recently Closed and Bookmarks > All Bookmarks. `menu.rs` builds each as an empty
//! submenu with the names here; after every bar build `attach_all` gives each its lazy filler
//! (`emblem_sys_mac::lazy_menu::attach`), whose rows are read from the browser's state only when
//! the menu opens. R4: the rows come from the history and the reopen list, which never hold a
//! private tab's page.
//!
//! Stream C of P3e builds `attach_all` and the row builders; the skeleton attaches nothing.

use gpui::{App, Entity};

use crate::app::Browser;

/// History > Recently Visited: the last 8 pages.
pub const RECENTLY_VISITED: &str = "Recently Visited";

/// History > Recently Closed: up to 10 of the reopen list, newest first.
pub const RECENTLY_CLOSED: &str = "Recently Closed";

/// Bookmarks > All Bookmarks: the tree, folders as submenus.
pub const ALL_BOOKMARKS: &str = "All Bookmarks";

/// Attaches the lazy filler to each of the three submenus of the bar just set.
pub fn attach_all(browser: &Entity<Browser>, cx: &mut App) {
    let _ = (browser, cx);
}
