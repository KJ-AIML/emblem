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
//! - `layout`: where the sidebar, the page's card and the traffic-light room go (pure);
//! - `window`: the root view; the sidebar or the strip, the fold, the peek, the width handle, the page
//!   slot, the focus moves;
//! - `tab_row`: the strip of tabs across the top (`settings.tabs_position`), and the tab itself,
//!   which the sidebar draws too;
//! - `sidebar`: the sidebar, which the tabs, the field and the navigation go in; its pure part says
//!   which tabs are tiles and which rows;
//! - `foot`: the foot of the sidebar (P5), the space icons and the profile badge under "New tab",
//!   behind the `spaces` flag; its model (`FootModel`) is pure;
//! - `popover`: a small panel over the sidebar (a menu or a card) with its pure state machine; it
//!   is drawn inside the sidebar's own tree, so it works in the peek's panel too;
//! - `space_forms`: the foot's menus and cards (a space's menu, the profile menu, New Space, Rename,
//!   Delete, New Profile, Delete Profile): their words, and the engine command each answer runs;
//! - `peek`: the state machine of a folded sidebar that comes out at the window's left edge;
//! - `peek_panel`: the sidebar drawn in a child window over the page, for that peek;
//! - `field`: the address field, a single-line text input; `field_text` its text and caret maths;
//! - `suggestions`: the list under the field, drawn in an `Overlay` child window because a page
//!   covers anything GPUI paints in the main window;
//! - `page_slot`: where the selected tab's page is placed (`HostView::place`), or its internal
//!   page drawn (`pages`);
//! - `pages`: the internal pages (`emblem://history`, ...), drawn by GPUI instead of a web view;
//! - `theme`: the colours, light and dark.
//!
//! R5 and the listeners (F-5): GPUI's macOS layer does not catch a panic, so one that unwinds out
//! of a listener leaves an AppKit-called `extern "C"` function and aborts the process. A listener
//! that does more than forward to `Browser` (`with_browser` guards that) is wrapped in `guarded`:
//! the address field's and the text input's editing listeners are, all of them. The other views
//! guard their handlers where they are written (`trampoline::guard` around the body, or
//! `with_browser`). The input-handler and element callbacks that GPUI makes into `Field` and
//! `TextInput` (`EntityInputHandler`, `Element`) are not listeners and are not wrapped.

use emblem_sys_mac::trampoline;
use gpui::{Context, Window};

/// `f` as a GPUI listener body that cannot unwind into AppKit: a panic in it is caught, reported
/// once through the trampoline's sink, and the listener does nothing (R5). Use it as
/// `cx.listener(guarded(Self::backspace))`; a closure needs its parameter types written out
/// (`|this: &mut Field, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Field>|`).
pub fn guarded<V: 'static, E: ?Sized>(
    f: impl Fn(&mut V, &E, &mut Window, &mut Context<V>) + 'static,
) -> impl Fn(&mut V, &E, &mut Window, &mut Context<V>) + 'static {
    move |view, event, window, cx| guard_listener(&f, view, event, window, cx)
}

/// What `guarded` does on each call, with the window and the context left generic so that it can
/// be tested without a window (GPUI's `Context` carries a lifetime that a generic parameter of the
/// returned closure could not name).
fn guard_listener<V, E: ?Sized, W: ?Sized, C: ?Sized>(
    f: &impl Fn(&mut V, &E, &mut W, &mut C),
    view: &mut V,
    event: &E,
    window: &mut W,
    cx: &mut C,
) {
    trampoline::guard(|| f(view, event, window, cx));
}

pub mod blocked_popups;
pub mod bookmarks_bar;
pub mod dialog_banner;
pub mod field;
pub mod field_text;
pub mod find_bar;
pub mod foot;
pub mod layout;
pub mod notice;
pub mod page_slot;
pub mod pages;
pub mod peek;
pub mod peek_panel;
pub mod popover;
pub mod sidebar;
pub mod space_forms;
pub mod suggestions;
pub mod tab_row;
pub mod text_input;
pub mod theme;
pub mod window;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn record(message: &str) {
        if let Ok(mut log) = LOG.lock() {
            log.push(message.to_owned());
        }
    }

    /// R-10 of the review of part B: nothing but review kept every listener of the two files under
    /// `guarded`, and the xtask unsafe gate does not look at GPUI closures. This does: every
    /// `cx.listener(` in `field.rs` and `text_input.rs` is directly followed by `guarded(`, so a new
    /// listener that forgets it fails here. (The input-handler callbacks AppKit makes are not
    /// listeners and are not in scope; `app.rs` says so.) P5 adds the foot's files: the popover's
    /// keys, its rows, its buttons and the cards' fields are listeners too.
    #[test]
    fn every_listener_of_the_field_and_the_text_input_is_guarded() {
        for (name, source, at_least) in [
            ("field.rs", include_str!("field.rs"), 14),
            ("text_input.rs", include_str!("text_input.rs"), 14),
            ("foot.rs", include_str!("foot.rs"), 6),
            ("space_forms.rs", include_str!("space_forms.rs"), 6),
        ] {
            let mut listeners = 0;
            for (at, _) in source.match_indices("cx.listener(") {
                listeners += 1;
                let after = source[at + "cx.listener(".len()..].trim_start();
                let line = source[..at].matches('\n').count() + 1;
                assert!(
                    after.starts_with("guarded("),
                    "{name}:{line}: a listener that is not wrapped in `guarded(`"
                );
            }
            // The scan found them (a rename of `cx.listener` would otherwise pass it empty).
            assert!(
                listeners >= at_least,
                "{name}: only {listeners} listeners found"
            );
        }
    }

    /// R5: a panic in a listener body is a no-op and one log line, and the next call works.
    #[test]
    fn a_listener_that_panics_does_nothing_and_logs_one_line() {
        trampoline::set_sink(record);
        let body = |count: &mut u32, event: &&str, _: &mut (), _: &mut ()| {
            *count += 1;
            assert!(*event != "boom", "listener body: {event}");
        };
        let listener =
            |count: &mut u32, event: &&str| guard_listener(&body, count, event, &mut (), &mut ());
        let mut count = 0_u32;
        listener(&mut count, &"fine");
        assert_eq!(count, 1);
        // The body ran up to its panic (it is half done, which is the price of not crashing), the
        // caller got its thread back, and the report names the panic once.
        listener(&mut count, &"boom");
        assert_eq!(count, 2);
        let seen: Vec<String> = LOG
            .lock()
            .map(|log| {
                log.iter()
                    .filter(|m| m.contains("listener body: boom"))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(seen.len(), 1, "{seen:?}");
        // And the next event is handled as if nothing happened.
        listener(&mut count, &"fine");
        assert_eq!(count, 3);
    }
}
