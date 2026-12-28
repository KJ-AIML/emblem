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
//! - `ask_bar`: the asking pill, an overlay the address bar grows into: an agent's ask, a page's
//!   dialog or the bookmark card, one at a time;
//! - `bookmark_card`: the card that edits a bookmark (⇧⌘B on a bookmarked page, **Edit…** on the
//!   Bookmarks page); `bookmark_edit` its model, which is pure and which `Browser` holds;
//! - `layout`: where the sidebar, the page's card and the traffic-light room go (pure);
//! - `window`: the root view; the sidebar or the strip, the fold, the peek, the width handle, the page
//!   slot, the focus moves;
//! - `tab_row`: the strip of tabs across the top (`settings.tabs_position`), and the tab itself,
//!   which the sidebar draws too;
//! - `sidebar`: the sidebar, which the space name and the tabs go in; its pure part says which tabs
//!   are tiles and which rows;
//! - `toolbar`: the toolbar at the top of the page's card (P6): the sidebar toggle, back, forward,
//!   reload and the address pill; its pure part places the pill and says which buttons act;
//! - `capture`: what uses the camera, the microphone or the screen now: the toolbar's indicator with
//!   its **Stop**, and the mark in a tab's row (#80);
//! - `foot`: the bottom bar of the sidebar (P6) on every left-tabs window: the downloads button, and
//!   with the `spaces` flag on the space dots and the chevron that opens the space menu; its model
//!   (`FootModel`) is pure;
//! - `icons`: the thirteen embedded outline icons (P6) and the asset source that serves them;
//! - `popover`: a small panel over the sidebar (a menu or a card) with its pure state machine; it
//!   is drawn inside the sidebar's own tree, so it works in the peek's panel too;
//! - `space_menu`: the rows of the space menu the chevron, a "…" and a right click on a dot open, and
//!   of the profile menu the new-tab page's chip opens (pure);
//! - `space_forms`: the foot's cards (New Space, Rename, Icon, Colour, Delete, New Profile, Rename
//!   and Delete Profile) and the profile menu: their words, and the engine command each answer runs;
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

use crate::platform::sys::trampoline;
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

pub mod agent_sheet;
pub mod ask_bar;
pub mod blocked_popups;
pub mod bookmark_card;
pub mod bookmark_edit;
pub mod bookmarks_bar;
pub mod capture;
pub mod dialog_banner;
pub mod field;
pub mod field_text;
pub mod find_bar;
pub mod foot;
pub mod icons;
pub mod layout;
pub mod mark;
pub mod notice;
pub mod offer_list;
pub mod os_copy;
#[cfg(windows)]
pub mod page_menu;
pub mod page_slot;
pub mod pages;
pub mod peek;
pub mod peek_panel;
pub mod popover;
pub mod save_prompt;
pub mod sidebar;
pub mod space_forms;
pub mod space_menu;
pub mod space_motion;
pub mod split_view;
pub mod suggestions;
pub mod switcher;
pub mod tab_row;
pub mod text_input;
pub mod theme;
pub mod toolbar;
pub mod win_caption;
pub mod win_menu;
pub mod window;
#[cfg(any(windows, test))]
pub mod wv2_missing;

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

    /// The part of `source` before its tests.
    fn production(source: &str) -> &str {
        &source[..source.find("#[cfg(test)]").unwrap_or(source.len())]
    }

    /// P6, the frame's colours: the window's ground, the sidebar, the card, the peek's panel, the
    /// toolbar and the new-tab page are painted from `theme::frame_colours(current_accent(state),
    /// dark)` (one call, `window.rs`) and from veils of the ink, never from the neutral greys of
    /// P3c (`theme.frame`, `side_*`, `card_edge`, `page`), which do not follow a space's tint: a
    /// maroon sidebar with a grey hover, or a teal card behind a grey page, is what this catches.
    /// (The Top window's strip is not restyled in this wave and keeps `theme.chrome` and
    /// `theme.page`: `window.rs` may name those.)
    #[test]
    fn the_chrome_is_painted_from_frame_colours_and_veils_never_the_neutral_greys() {
        const NEUTRAL: [&str; 6] = [
            "theme.frame",
            ".side_selected",
            ".side_hover",
            ".side_tile",
            "theme.card_edge",
            "theme.page",
        ];
        let mut found = Vec::new();
        for (name, source, allowed) in [
            ("window.rs", include_str!("window.rs"), &["theme.page"][..]),
            ("sidebar.rs", include_str!("sidebar.rs"), &[][..]),
            ("toolbar.rs", include_str!("toolbar.rs"), &[][..]),
            ("peek_panel.rs", include_str!("peek_panel.rs"), &[][..]),
            ("page_slot.rs", include_str!("page_slot.rs"), &[][..]),
            ("pages/newtab.rs", include_str!("pages/newtab.rs"), &[][..]),
        ] {
            let source = production(source);
            let line = |at: usize| source[..at].matches('\n').count() + 1;
            for token in NEUTRAL.into_iter().filter(|t| !allowed.contains(t)) {
                for (at, _) in source.match_indices(token) {
                    found.push(format!("{name}:{}: `{token}`", line(at)));
                }
            }
        }
        assert!(
            found.is_empty(),
            "these paint a grey that does not follow the space's tint (use `frame_colours` or a \
             veil, `tab_row::tints`): {found:#?}"
        );
        // The peek's panel hangs from the toolbar with the card's hairline between it and the page.
        let peek = production(include_str!("peek_panel.rs"));
        assert!(
            peek.contains("colours.hairline") && !peek.contains("theme.rule"),
            "the panel's edge is the hairline of the space's frame"
        );
    }

    /// P6 integration (review theme L2): the tint of a space does not stop at the toolbar. An internal
    /// page paints no ground of its own (the page slot's ground is the card in the Left window and
    /// the neutral page colour in the Top one: a page that paints `theme.page` covers it with the
    /// neutral grey), and a bar inside the card (bookmarks, notice, blocked pop-ups) paints
    /// `theme.bar`, which `theme::card_theme` makes the space's card, from a theme it was handed by
    /// the window or made by `card_theme`: never `theme.chrome` and never a `Theme` of its own.
    #[test]
    fn no_page_and_no_bar_in_the_card_hard_codes_the_neutral_ground() {
        // The six pages (the one `theme.page` of the settings page and of the history page's Clear
        // card is the knob of a switch, a knob and not a ground).
        let mut found = Vec::new();
        for (name, source, knobs) in [
            ("pages/mod.rs", include_str!("pages/mod.rs"), 0),
            ("pages/history.rs", include_str!("pages/history.rs"), 1),
            ("pages/bookmarks.rs", include_str!("pages/bookmarks.rs"), 0),
            ("pages/downloads.rs", include_str!("pages/downloads.rs"), 0),
            ("pages/hidden.rs", include_str!("pages/hidden.rs"), 0),
            ("pages/settings.rs", include_str!("pages/settings.rs"), 1),
        ] {
            let source = production(source);
            for token in ["theme.page", "theme.chrome", "theme.bar"] {
                let count = source.matches(token).count();
                let allowed = if token == "theme.page" { knobs } else { 0 };
                if count != allowed {
                    found.push(format!("{name}: {count} x `{token}` (allowed {allowed})"));
                }
            }
        }
        // The knob is the switch's, and nothing else of those two pages.
        for (name, source, start) in [
            (
                "settings.rs",
                include_str!("pages/settings.rs"),
                "fn switch(",
            ),
            (
                "history.rs",
                include_str!("pages/history.rs"),
                "fn kind_row(",
            ),
        ] {
            let page = production(source);
            let switch = &page[page.find(start).expect("the switch")..];
            let switch = &switch[..switch.find("\n    }\n").expect("the switch's end")];
            assert!(
                switch.contains(".bg(theme.page)"),
                "{name}: its one `theme.page` is no longer the switch's knob"
            );
        }
        // The slot under every page is painted from the card: `page_slot` paints its `background`,
        // and the window hands it `colours.card` in the Left window.
        let slot = production(include_str!("page_slot.rs"));
        assert!(slot.contains(".bg(background)"), "the slot's own ground");
        let window: String = production(include_str!("window.rs"))
            .split_whitespace()
            .collect();
        assert!(
            window.contains("letground:Hsla=ifleft{colours.card}else{theme.page.into()};"),
            "the page slot's ground is the card's in the Left window"
        );
        // The bars: the card's ground, from the card theme.
        for (name, source) in [
            ("notice.rs", include_str!("notice.rs")),
            ("blocked_popups.rs", include_str!("blocked_popups.rs")),
            ("bookmarks_bar.rs", include_str!("bookmarks_bar.rs")),
        ] {
            // (`notice.rs` has a `#[cfg(test)]` helper before its bar: scan the whole file, tests
            // after the last production item are not in it.)
            let source = source
                .split("\n#[cfg(test)]\nmod tests")
                .next()
                .unwrap_or(source);
            if source.contains("theme.chrome") {
                found.push(format!("{name}: paints `theme.chrome`"));
            }
            if !source.contains(".bg(theme.bar)") {
                found.push(format!("{name}: does not paint `theme.bar`"));
            }
        }
        // The bookmarks bar makes its own theme: the card's. The other two are handed one.
        let bar = production(include_str!("bookmarks_bar.rs"));
        if bar.contains("Theme::for_appearance(") || !bar.contains("card_theme(") {
            found.push("bookmarks_bar.rs: its theme is not `theme::card_theme(..)`".to_owned());
        }
        for call in [
            "notice::bar(n,card_theme,",
            "blocked_popups::bar(state,card_theme,",
        ] {
            if !window.contains(call) {
                found.push(format!("window.rs: no `{call}`"));
            }
        }
        assert!(
            window.contains("letcard_theme=theme::card_theme(window.appearance(),state);"),
            "the window builds the card's theme once"
        );
        assert!(
            found.is_empty(),
            "the space's tint stops here (an internal page or a bar painting the neutral ground, \
             P6 review theme L2): {found:#?}"
        );
    }

    /// P6: the current space's accent is read in ONE place, `theme::current_accent` (flag off: 0,
    /// else the current space's), and every painter calls it: a copy of the rule in a view would
    /// drift (a tint showing with the flag off breaks R6).
    #[test]
    fn the_current_spaces_accent_is_read_in_one_place() {
        for (name, source) in [
            ("window.rs", include_str!("window.rs")),
            ("peek_panel.rs", include_str!("peek_panel.rs")),
            ("sidebar.rs", include_str!("sidebar.rs")),
            ("foot.rs", include_str!("foot.rs")),
            ("tab_row.rs", include_str!("tab_row.rs")),
            ("toolbar.rs", include_str!("toolbar.rs")),
            ("pages/newtab.rs", include_str!("pages/newtab.rs")),
        ] {
            assert!(
                !production(source).contains("current_space().accent"),
                "{name} reads the space's accent itself: call `theme::current_accent`"
            );
        }
        for (name, source) in [
            ("window.rs", include_str!("window.rs")),
            ("peek_panel.rs", include_str!("peek_panel.rs")),
            ("pages/newtab.rs", include_str!("pages/newtab.rs")),
        ] {
            assert!(
                production(source).contains("current_accent("),
                "{name} paints the frame but does not call `theme::current_accent`"
            );
        }
    }

    /// P5 review L1: the scan above only looked at `cx.listener(`, so a closure handed to GPUI by
    /// another hook (`defer_in`, `on_focus_out`, `observe`, `subscribe_in`, `on_release`, the window
    /// activation observer) escaped it, and one of them (`foot.rs`'s deferred hand-back) did real
    /// work unguarded. In the three files of the foot and its cards:
    /// - every closure hook's body starts under `trampoline::guard(` (nothing runs before it);
    /// - every element hook (`on_mouse_down`, `on_mouse_up`, `on_mouse_move`, `on_mouse_down_out`,
    ///   `on_key_down`, `on_click`, `on_hover`, `on_scroll_wheel`, `on_action`) is handed a
    ///   `cx.listener(guarded(...))`, which the scan above holds to `guarded(`.
    #[test]
    fn every_gpui_hook_of_the_foot_and_its_cards_is_guarded() {
        const CLOSURE_HOOKS: [&str; 7] = [
            "cx.defer_in(",
            "cx.on_focus_out(",
            "cx.observe_window_activation(",
            "cx.observe(",
            "cx.subscribe_in(",
            "cx.subscribe(",
            "cx.on_release(",
        ];
        const ELEMENT_HOOKS: [&str; 9] = [
            ".on_mouse_down(",
            ".on_mouse_up(",
            ".on_mouse_move(",
            ".on_mouse_down_out(",
            ".on_key_down(",
            ".on_click(",
            ".on_hover(",
            ".on_scroll_wheel(",
            ".on_action(",
        ];
        let mut closures = 0;
        let mut elements = 0;
        for (name, source) in [
            ("foot.rs", include_str!("foot.rs")),
            ("popover.rs", include_str!("popover.rs")),
            ("space_forms.rs", include_str!("space_forms.rs")),
        ] {
            let source = production(source);
            let line = |at: usize| source[..at].matches('\n').count() + 1;
            for hook in CLOSURE_HOOKS {
                for (at, _) in source.match_indices(hook) {
                    closures += 1;
                    let rest = &source[at + hook.len()..];
                    let guard_at = rest.find("trampoline::guard(").unwrap_or(usize::MAX);
                    // Between the hook's name and its guard there are the call's arguments and the
                    // closure's parameters, and no statement.
                    let before = &rest[..guard_at.min(rest.len())];
                    assert!(
                        guard_at != usize::MAX && !before.contains(';'),
                        "{name}:{}: `{hook}` runs something outside `trampoline::guard(`",
                        line(at)
                    );
                }
            }
            for hook in ELEMENT_HOOKS {
                for (at, _) in source.match_indices(hook) {
                    elements += 1;
                    let rest = source[at + hook.len()..].trim_start();
                    // A mouse hook names its button first.
                    let rest = rest
                        .strip_prefix("MouseButton::Left,")
                        .or_else(|| rest.strip_prefix("MouseButton::Right,"))
                        .unwrap_or(rest)
                        .trim_start();
                    assert!(
                        rest.starts_with("cx.listener("),
                        "{name}:{}: `{hook}` is not handed `cx.listener(guarded(`",
                        line(at)
                    );
                }
            }
        }
        // The scan found the foot's hooks (a rename of `cx.defer_in` would pass it empty): the
        // foot has the focus-out, the activation, the browser observer, the release, the card's
        // subscription, the deferred settle; the card the input's subscription and observer.
        assert!(closures >= 8, "only {closures} closure hooks found");
        assert!(elements >= 8, "only {elements} element hooks found");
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
