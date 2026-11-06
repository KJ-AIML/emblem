//! The page slot: the part of the window the selected tab's page covers.
//!
//! The slot is a `div` with its own `FocusHandle` (GPUI focus on it means "a page has the
//! keyboard"; the window is never blurred, so the app's actions stay on the dispatch path, P0
//! finding 3). Inside it a `canvas` gets the slot's bounds on every frame, and its prepaint
//! reconciles the native page views with the state (`place_pages`):
//! - the selected tab's view is placed over the slot (`HostView::place`; nothing changes when
//!   nothing moved);
//! - every other placed view is hidden;
//! - a placed surface no tab holds any more (closed, slept, crashed) is removed;
//! - if a page that had the keyboard was hidden or removed, the keyboard goes to the selected
//!   page (or to GPUI when there is none).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use emblem_primitives::SurfaceId;
use emblem_sys_mac::{HostView, trampoline};
use gpui::{App, Bounds, Entity, FocusHandle, Pixels, Rgba, canvas, div, prelude::*};

use crate::app::Browser;

/// The window's `HostView`, shared by the window and the slot's canvas.
pub type SharedHost = Rc<RefCell<Option<HostView>>>;

/// The slot element.
pub fn page_slot(
    browser: &Entity<Browser>,
    host: &SharedHost,
    focus: &FocusHandle,
    background: Rgba,
) -> impl IntoElement {
    let browser = browser.clone();
    let host = host.clone();
    div()
        .id("page-slot")
        .track_focus(focus)
        .flex_1()
        .size_full()
        .bg(background)
        .child(
            canvas(
                move |bounds, _, cx| {
                    trampoline::guard(|| place_pages(&browser, &host, bounds, cx));
                },
                |_, (), _, _| {},
            )
            .size_full(),
        )
}

/// See the module docs.
fn place_pages(browser: &Entity<Browser>, host: &SharedHost, bounds: Bounds<Pixels>, cx: &App) {
    let Ok(mut host) = host.try_borrow_mut() else {
        return;
    };
    let Some(host) = host.as_mut() else {
        return;
    };
    let b = browser.read(cx);
    let strip = &b.state().strip;
    let selected = strip.selected_tab().and_then(|t| t.surface);
    let live: BTreeSet<SurfaceId> = strip.tabs.iter().filter_map(|t| t.surface).collect();
    let had_keyboard = host.page_has_focus();

    for surface in host.surfaces() {
        if !live.contains(&surface) || b.wk().ns_view(surface).is_none() {
            host.remove(surface);
        }
    }
    if let Some(surface) = selected
        && let Some(view) = b.wk().ns_view(surface)
    {
        host.place(surface, view, bounds);
    }
    for surface in host.surfaces() {
        if Some(surface) != selected {
            host.hide(surface);
        }
    }
    // The page that had the keyboard is gone from view: the selected page takes it.
    if let Some(lost) = had_keyboard
        && Some(lost) != selected
    {
        let moved = selected.is_some_and(|s| host.focus_page(s));
        if !moved {
            host.focus_gpui();
        }
    }
}
