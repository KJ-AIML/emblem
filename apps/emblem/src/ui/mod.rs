//! The window's views. They render `engine.snapshot()` and never change state themselves: what a
//! person does becomes a command through `Browser::ui`.
//!
//! - `bookmarks_bar`: the Bar folder's links under the toolbar, behind the `bookmarks_bar` flag;
//! - `blocked_popups`: the pop-ups a page tried to open without a gesture: a badge in the tab
//!   row and a bar under the toolbar, with **Open** and **Always allow**;
//! - `notice`: one line under the address field for what a command the person ran did ("Bookmarked",
//!   "Can't bookmark this page: ...") and for what could not be read at launch; it goes after 5
//!   seconds;
//! - `find_bar`: the find bar (⌘F), between the dialog banner and the page: a text field, "3 of 17",
//!   a case toggle and a whole-word toggle, previous and next; its model (`FindModel`) is pure and
//!   `Browser` holds it;
//! - `dialog_banner`: the selected tab's waiting dialog (a page's `alert`, a sign-in, a
//!   certificate warning, "open this app?"), over the top of the page slot; `text_input` its
//!   fields;
//! - `window`: the root view; the tab row, the field and the page slot, the focus moves;
//! - `tab_row`: the tabs, at the top or on the left (`settings.tabs_position`);
//! - `field`: the address field, a single-line text input; `field_text` its text and caret maths;
//! - `suggestions`: the list under the field, drawn in an `Overlay` child window because a page
//!   covers anything GPUI paints in the main window;
//! - `page_slot`: where the selected tab's page is placed (`HostView::place`), or its internal
//!   page drawn (`pages`);
//! - `pages`: the internal pages (`emblem://history`, ...), drawn by GPUI instead of a web view;
//! - `theme`: the colours, light and dark.

pub mod blocked_popups;
pub mod bookmarks_bar;
pub mod dialog_banner;
pub mod field;
pub mod field_text;
pub mod find_bar;
pub mod notice;
pub mod page_slot;
pub mod pages;
pub mod suggestions;
pub mod tab_row;
pub mod text_input;
pub mod theme;
pub mod window;
