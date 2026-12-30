//! The offer list (P4 decisions 6, 7 and 24): the saved accounts for the page's site, under the
//! focused sign-in field, as a native overlay window above the page (never DOM: a page cannot read
//! it, and cannot learn whether an account exists before a click).
//!
//! - **What it shows** (`rows`): while `state.vault.offer` is `Some` for the selected tab, one row
//!   per account: a 22 pt letter mark, the username (or "No username") in ink and the site in grey;
//!   the exact group first, then the siblings group under "Other accounts on <registrable>"; a
//!   footer "From your keychain". Search's `Accounts.swift` look: 240 to 360 pt wide.
//! - **Where** (`place`): at the page view's origin plus the field's rect (points of the page view,
//!   top-left; web-wk multiplied it by the page zoom), 6 pt under the field, inside the page view:
//!   moved left at its right edge, above the field when there is no room under it, and hidden when
//!   the page scrolled the field out of view. It follows the rect: every new `SignInField` moves
//!   the offer (and re-arms the engine's 500 ms guard).
//! - **Clicks.** A row's mouse-up is the ONLY place `Call::ui_with_gesture()` is made for
//!   `vault.fill` (R7): GPUI's input handler, nowhere else. The row also ignores clicks for
//!   `dialog_banner::CLICK_GUARD` after the list appeared or moved (the engine checks the same with
//!   its own clock). A press anywhere in the main window's GPUI chrome runs `vault.closeOffer`
//!   (`OfferList`'s listener); a click in the page moves the page's caret, which the forms script
//!   reports, and Esc in the field is the script's `left`.
//! - **No offer, no window.** The overlay window is made when an offer shows and closed when it
//!   goes (idle cost 0). It is placed from the page slot's canvas (`anchor`, mounted in
//!   `page_slot`), after the frame, as the suggestions panel is (`window::apply_overlay`: AppKit's
//!   resize must not happen inside GPUI's draw). One in the app, in the front window, so the overlay's
//!   state is the main thread's (`PLACE`).

use std::cell::RefCell;
use std::time::Instant;

use crate::platform::sys::{Overlay, trampoline};
use emblem_domain::BrowserState;
use emblem_domain::vault::{Kept, OfferShown, PageRect, Site};
use emblem_engine::Call;
use emblem_primitives::{LoginId, TabId, WindowId};
use gpui::{
    App, AsyncApp, Bounds, Context, DispatchPhase, Entity, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, Pixels, Render, Window, canvas, div, point, prelude::*, px, size,
};
use serde_json::json;

use crate::app::{Browser, with_browser};
use crate::ui::dialog_banner::click_counts;
use crate::ui::page_slot::{self, SharedHost};
use crate::ui::split_view;
use crate::ui::theme::Theme;

/// The list is at least this wide, and at most that (Search's `Accounts.swift`).
pub const MIN_W: f32 = 240.;
pub const MAX_W: f32 = 360.;
/// The gap between the field and the list.
pub const GAP: f32 = 6.;
/// One account's row, the siblings' label and the footer, in points.
pub const ROW_H: f32 = 36.;
pub const LABEL_H: f32 = 24.;
pub const FOOT_H: f32 = 26.;
/// The letter mark's side.
pub const MARK: f32 = 22.;
/// The footer's words.
pub const FOOTER: &str = "From your keychain";
/// What a row says for an account with no username.
pub const NO_USERNAME: &str = "No username";

/// A rectangle in points (the page slot, the list).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Frame {
    pub(crate) fn of(b: Bounds<Pixels>) -> Frame {
        Frame {
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            w: f32::from(b.size.width),
            h: f32::from(b.size.height),
        }
    }

    /// What the overlays over the page (this list, the save prompt) anchor on, from the page
    /// slot's bounds `b`: the slot, or while a pair is on screen the focused pane (#28: the page
    /// the offer or the prompt is for is the focused one, and its coordinates are its pane's).
    pub(crate) fn anchor(state: &BrowserState, b: Bounds<Pixels>) -> Frame {
        let r = split_view::anchor_rect(
            &state.strip,
            state.settings.flags.split_view,
            page_slot::rect_of(b),
            None,
        );
        Frame {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        }
    }

    pub(crate) fn bounds(self) -> Bounds<Pixels> {
        Bounds::new(point(px(self.x), px(self.y)), size(px(self.w), px(self.h)))
    }
}

/// One account in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub login: LoginId,
    /// The letter mark: the username's first letter, upper case, or "•".
    pub mark: String,
    /// The username, or `NO_USERNAME`.
    pub name: String,
    /// The account's site, without its scheme (`example.com`, `127.0.0.1:8123`).
    pub site: String,
}

/// What the list shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rows {
    pub exact: Vec<Row>,
    pub siblings: Vec<Row>,
    /// "Other accounts on <registrable>", when there are siblings.
    pub siblings_label: Option<String>,
}

impl Rows {
    pub fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.siblings.is_empty()
    }

    /// The list's height: its rows, the siblings' label, the footer and the 1 pt border.
    pub fn height(&self) -> f32 {
        let rows = u16::try_from(self.exact.len() + self.siblings.len()).unwrap_or(u16::MAX);
        let label = if self.siblings.is_empty() {
            0.
        } else {
            LABEL_H
        };
        f32::from(rows) * ROW_H + label + FOOT_H + 2.
    }
}

/// `site` as a row shows it: its host, and its port when it has one.
pub fn site_label(site: &Site) -> String {
    match site.port() {
        Some(port) => format!("{}:{port}", site.host()),
        None => site.host().to_owned(),
    }
}

fn row_of(kept: &Kept) -> Row {
    let user = kept.user.as_str();
    Row {
        login: kept.id,
        mark: user
            .chars()
            .next()
            .map_or_else(|| "\u{2022}".to_owned(), |c| c.to_uppercase().collect()),
        name: if user.is_empty() {
            NO_USERNAME.to_owned()
        } else {
            user.to_owned()
        },
        site: site_label(&kept.site),
    }
}

/// The rows of `offer`, from the index (an id the index no longer has is left out).
pub fn rows(offer: &OfferShown, index: &[Kept]) -> Rows {
    let pick = |ids: &[LoginId]| -> Vec<Row> {
        ids.iter()
            .filter_map(|id| index.iter().find(|k| k.id == *id))
            .map(row_of)
            .collect()
    };
    let exact = pick(&offer.offers.exact);
    let siblings = pick(&offer.offers.siblings);
    let siblings_label = (!siblings.is_empty()).then(|| {
        let name = offer
            .site
            .registrable()
            .unwrap_or_else(|| offer.site.host().to_owned());
        format!("Other accounts on {name}")
    });
    Rows {
        exact,
        siblings,
        siblings_label,
    }
}

/// Where the list goes for a field at `field` (points of the page view, top-left) in the page
/// view `slot` (points of the window), the list `height` tall: 6 pt under the field, left-aligned
/// to it, as wide as the field within 240 to 360 pt and never wider than the page view, kept
/// inside the page view (moved left at its right edge; above the field when there is no room
/// under it; at the bottom when there is room nowhere). `None` when the field is out of view.
pub fn place(slot: Frame, field: PageRect, height: f32) -> Option<Frame> {
    if slot.w <= 0. || slot.h <= 0. {
        return None;
    }
    let out = field.y + field.h <= 0.
        || field.y >= slot.h
        || field.x >= slot.w
        || field.x + field.w <= 0.;
    if out {
        return None;
    }
    let w = field.w.clamp(MIN_W, MAX_W).min(slot.w);
    let h = height.min(slot.h);
    let x = (slot.x + field.x).min(slot.x + slot.w - w).max(slot.x);
    let below = slot.y + field.y + field.h + GAP;
    let above = slot.y + field.y - GAP - h;
    let y = if below + h <= slot.y + slot.h {
        below
    } else if above >= slot.y {
        above
    } else {
        slot.y + slot.h - h
    };
    Some(Frame { x, y, w, h })
}

/// The selected tab's offer, if it has one.
pub fn shown_offer(state: &BrowserState) -> Option<&OfferShown> {
    let offer = state.vault.offer.as_ref()?;
    let selected = state.strip.selected_tab()?;
    (selected.id == offer.tab).then_some(offer)
}

/// What the overlay should be: where, for which tab, with which rows.
#[derive(Debug, Clone, PartialEq)]
struct Want {
    frame: Frame,
    tab: TabId,
    rows: Rows,
}

fn want_of(state: &BrowserState, slot: Frame) -> Option<Want> {
    let offer = shown_offer(state)?;
    let rows = rows(offer, state.vault.index.as_deref().unwrap_or(&[]));
    if rows.is_empty() {
        return None;
    }
    let frame = place(slot, offer.rect, rows.height())?;
    Some(Want {
        frame,
        tab: offer.tab,
        rows,
    })
}

/// The overlay and what was asked of it (see the module docs).
#[derive(Default)]
struct Place {
    overlay: Option<Overlay<OfferRows>>,
    wanted: Option<Want>,
    applied: Option<Option<Want>>,
    /// The browser window the overlay is a child of: another one in front needs its own.
    of: Option<WindowId>,
    scheduled: bool,
}

thread_local! {
    /// The offer overlay: one in the app, in the front window (main thread only).
    static PLACE: RefCell<Place> = RefCell::new(Place::default());
    /// The page slot as the last frame measured it (points of the window): a test world's
    /// `window.probe` adds it (`save_prompt::probe_ui`), so a drive can turn
    /// `OfferShown.rect` into a place to click.
    static SLOT: std::cell::Cell<Option<Frame>> = const { std::cell::Cell::new(None) };
}

/// The page slot the last frame measured (points of the window), if one was drawn.
pub fn last_slot() -> Option<Frame> {
    SLOT.with(std::cell::Cell::get)
}

/// The page slot's canvas: it measures the slot every frame and asks for the overlay the state
/// wants there (mounted in `page_slot`).
pub fn anchor(browser: &Entity<Browser>, host: &SharedHost) -> impl IntoElement {
    let (browser, host) = (browser.clone(), host.clone());
    canvas(
        move |bounds, _, cx| {
            trampoline::guard(|| {
                if browser.read(cx).behind() {
                    return;
                }
                let slot = Frame::anchor(browser.read(cx).state(), bounds);
                want(&browser, &host, slot, cx);
            });
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Records what this frame wants; starts a task when that differs from what is applied, so a
/// still page starts none (and with no offer and no overlay, nothing happens at all).
fn want(browser: &Entity<Browser>, host: &SharedHost, slot: Frame, cx: &mut App) {
    SLOT.with(|s| s.set(Some(slot)));
    let wanted = want_of(browser.read(cx).state(), slot);
    let of = browser.read(cx).state().windows.front();
    let go = PLACE.with(|p| {
        let Ok(mut p) = p.try_borrow_mut() else {
            return false;
        };
        let applied_none = p.applied.is_none() && p.overlay.is_none();
        let moved = p.overlay.is_some() && p.of != Some(of);
        p.wanted = wanted;
        if (applied_none && p.wanted.is_none())
            || (p.applied.as_ref() == Some(&p.wanted) && !moved)
            || p.scheduled
        {
            return false;
        }
        p.scheduled = true;
        true
    });
    if go {
        let (browser, host) = (browser.clone(), host.clone());
        cx.spawn(async move |cx: &mut AsyncApp| {
            trampoline::guard(|| apply(&browser, &host, of, cx));
        })
        .detach();
    }
}

/// Shows, moves or closes the overlay as the latest frame wanted, outside any GPUI update.
fn apply(browser: &Entity<Browser>, host: &SharedHost, of: WindowId, cx: &mut AsyncApp) {
    let (wanted, overlay) = PLACE.with(|p| match p.try_borrow_mut() {
        Ok(mut p) => {
            p.scheduled = false;
            p.applied = Some(p.wanted.clone());
            let left = p.of.replace(of) != Some(of);
            (p.wanted.clone(), p.overlay.take().map(|o| (o, left)))
        }
        Err(_) => (None, None),
    });
    let overlay = match overlay {
        // It hangs from the window that was in front.
        Some((overlay, true)) => {
            cx.update(|cx| overlay.close(cx));
            None
        }
        Some((overlay, false)) => Some(overlay),
        None => None,
    };
    let Some(want) = wanted else {
        // No offer: no window.
        if let Some(overlay) = overlay {
            cx.update(|cx| overlay.close(cx));
        }
        return;
    };
    let overlay = match overlay {
        Some(overlay) => Some(overlay),
        None => {
            let browser = browser.clone();
            cx.update(|cx| {
                let host = host.try_borrow().ok()?;
                let view = host.as_ref()?;
                Overlay::open(cx, view, move |_, cx| cx.new(|_| OfferRows::new(browser)))
                    .map_err(|e| crate::wiring::log(&format!("no offer list: {e}")))
                    .ok()
            })
        }
    };
    let Some(overlay) = overlay else {
        return;
    };
    overlay.show_at(want.frame.bounds());
    let _gone = overlay.handle().update(cx, |rows, window, cx| {
        rows.show(want.tab, want.rows.clone());
        window.bounds_changed(cx);
        window.refresh();
        cx.notify();
    });
    PLACE.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            p.overlay = Some(overlay);
        }
    });
}

/// The overlay's root view: the rows, and their clicks.
pub struct OfferRows {
    browser: Entity<Browser>,
    tab: Option<TabId>,
    rows: Rows,
    /// When the list appeared or last moved: clicks count only `CLICK_GUARD` after it.
    armed_at: Instant,
}

impl OfferRows {
    fn new(browser: Entity<Browser>) -> OfferRows {
        OfferRows {
            browser,
            tab: None,
            rows: Rows::default(),
            armed_at: Instant::now(),
        }
    }

    /// New rows or a new place: the guard starts again.
    fn show(&mut self, tab: TabId, rows: Rows) {
        self.tab = Some(tab);
        self.rows = rows;
        self.armed_at = Instant::now();
    }

    /// The person clicked `login`'s row: `vault.fill` with the gesture GPUI's input handler gives.
    fn pick(&mut self, login: LoginId, cx: &mut Context<Self>) {
        let Some(tab) = self.tab else {
            return;
        };
        if !click_counts(self.armed_at, Instant::now()) {
            return;
        }
        let params = json!({ "tab": tab, "login": login });
        with_browser(&self.browser, cx, |b, cx| {
            if let Err(e) = b.run("vault.fill", params, Call::ui_with_gesture(), cx) {
                crate::wiring::log(&format!("vault.fill: {:?}", e.code));
            }
        });
    }

    fn row(&self, n: usize, row: &Row, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let login = row.login;
        div()
            .id(("offer-row", n))
            .h(px(ROW_H))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .hover(|r| r.bg(theme.panel_chosen))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(crate::ui::guarded(
                    move |this: &mut OfferRows,
                          _: &gpui::MouseUpEvent,
                          _: &mut Window,
                          cx: &mut Context<OfferRows>| this.pick(login, cx),
                )),
            )
            .child(
                div()
                    .flex_none()
                    .size(px(MARK))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(theme.tile)
                    .text_color(theme.ink)
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(row.mark.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w(px(0.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.ink)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(row.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(theme.ink_dim)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(row.site.clone()),
                    ),
            )
    }
}

impl Render for OfferRows {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let rows = self.rows.clone();
        let mut list = div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.panel)
            .border_1()
            .border_color(theme.rule)
            .rounded(px(10.));
        for (n, row) in rows.exact.iter().enumerate() {
            list = list.child(self.row(n, row, theme, cx));
        }
        if let Some(label) = rows.siblings_label.clone() {
            list = list.child(
                div()
                    .h(px(LABEL_H))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .text_color(theme.ink_dim)
                    .border_t_1()
                    .border_color(theme.rule)
                    .child(label),
            );
        }
        let first = rows.exact.len();
        for (n, row) in rows.siblings.iter().enumerate() {
            list = list.child(self.row(first + n, row, theme, cx));
        }
        list.child(
            div()
                .h(px(FOOT_H))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(10.5))
                .text_color(theme.ink_dim)
                .border_t_1()
                .border_color(theme.rule)
                .child("\u{1f511}\u{fe0e}")
                .child(FOOTER),
        )
    }
}

/// The window's offer list: the overlay is driven from the page slot (`anchor`); this view, in the
/// card, closes the offer on a press anywhere in the window's own chrome.
pub struct OfferList {
    browser: Entity<Browser>,
    _browser: gpui::Subscription,
}

impl OfferList {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<OfferList>) -> OfferList {
        let observed = cx.observe(&browser, |_, _, cx| trampoline::guard(|| cx.notify()));
        OfferList {
            browser,
            _browser: observed,
        }
    }
}

impl Render for OfferList {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = shown_offer(self.browser.read(cx).state()).map(|o| o.tab);
        let browser = self.browser.clone();
        div().children(tab.map(|tab| {
            canvas(
                |_, _, _| {},
                move |_, (), window, _| {
                    let browser = browser.clone();
                    window.on_mouse_event(
                        move |_: &MouseDownEvent,
                              phase: DispatchPhase,
                              _: &mut Window,
                              cx: &mut App| {
                            trampoline::guard(|| {
                                if phase == DispatchPhase::Capture {
                                    let params = json!({ "tab": tab });
                                    with_browser(&browser, cx, |b, cx| {
                                        b.ui("vault.closeOffer", params, cx);
                                    });
                                }
                            });
                        },
                    );
                },
            )
            .size_0()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::vault::{FieldKind, Offers};
    use emblem_primitives::{Millis, Username};

    fn kept(id: u64, site: &str, user: &str) -> Kept {
        Kept {
            id: LoginId(id),
            site: Site::parse(site).unwrap(),
            user: Username::new(user).unwrap(),
            last_used_s: None,
        }
    }

    fn offer(exact: &[u64], siblings: &[u64]) -> OfferShown {
        OfferShown {
            tab: TabId(4),
            site: Site::parse("https://accounts.example.com").unwrap(),
            kind: FieldKind::Password,
            rect: PageRect {
                x: 20.,
                y: 100.,
                w: 240.,
                h: 28.,
            },
            offers: Offers {
                exact: exact.iter().map(|i| LoginId(*i)).collect(),
                siblings: siblings.iter().map(|i| LoginId(*i)).collect(),
            },
            shown_at: Millis(0),
        }
    }

    #[test]
    fn rows_have_a_mark_a_name_and_a_site_in_two_groups() {
        let index = [
            kept(1, "https://accounts.example.com", "t4-user"),
            kept(2, "https://accounts.example.com", ""),
            kept(3, "https://mail.example.com", "\u{e9}lodie"),
            kept(4, "http://127.0.0.1:8123", "t4-other"),
        ];
        let got = rows(&offer(&[1, 2, 9], &[3]), &index);
        assert_eq!(
            got.exact,
            vec![
                Row {
                    login: LoginId(1),
                    mark: "T".into(),
                    name: "t4-user".into(),
                    site: "accounts.example.com".into()
                },
                Row {
                    login: LoginId(2),
                    mark: "\u{2022}".into(),
                    name: NO_USERNAME.into(),
                    site: "accounts.example.com".into()
                },
            ],
            "an id the index lost is left out"
        );
        assert_eq!(got.siblings.len(), 1);
        assert_eq!(got.siblings[0].mark, "\u{c9}");
        // Task 0's `registrable` is none: the label falls back to the page's host.
        let label = got.siblings_label.clone().unwrap();
        assert!(label.starts_with("Other accounts on "), "{label}");
        assert_eq!(
            site_label(&Site::parse("http://127.0.0.1:8123").unwrap()),
            "127.0.0.1:8123"
        );
        // Heights: rows, the label only with siblings, the footer and the border.
        assert_eq!(got.height(), 3. * ROW_H + LABEL_H + FOOT_H + 2.);
        let alone = rows(&offer(&[1], &[]), &index);
        assert_eq!(alone.siblings_label, None);
        assert_eq!(alone.height(), ROW_H + FOOT_H + 2.);
        assert!(rows(&offer(&[9], &[]), &index).is_empty());
    }

    fn field(x: f32, y: f32, w: f32, h: f32) -> PageRect {
        PageRect { x, y, w, h }
    }

    /// The overlay stays in the page view, in a narrow (520 pt) and a wide (1,400 pt) window.
    #[test]
    fn the_list_hangs_under_the_field_and_stays_in_the_page_view() {
        for width in [520., 1400.] {
            let slot = Frame {
                x: 200.,
                y: 80.,
                w: width,
                h: 600.,
            };
            let inside = |f: Frame| {
                f.x >= slot.x - 0.01
                    && f.x + f.w <= slot.x + slot.w + 0.01
                    && f.y >= slot.y - 0.01
                    && f.y + f.h <= slot.y + slot.h + 0.01
            };
            // Under a field near the top left: 6 pt under it, its left edge, its width.
            let f = place(slot, field(20., 100., 300., 28.), 100.).unwrap();
            assert_eq!(
                f,
                Frame {
                    x: 220.,
                    y: 80. + 128. + GAP,
                    w: 300.,
                    h: 100.
                }
            );
            // A narrow field: 240; a wide one: 360.
            assert_eq!(
                place(slot, field(20., 100., 80., 28.), 100.).unwrap().w,
                MIN_W
            );
            assert_eq!(
                place(slot, field(20., 100., 900., 28.), 100.).unwrap().w,
                MAX_W
            );
            // At the right edge it moves left, never out.
            let f = place(slot, field(width - 50., 100., 200., 28.), 100.).unwrap();
            assert!(inside(f), "{width}: {f:?}");
            assert!((f.x + f.w - (slot.x + slot.w)).abs() < 0.01);
            // Near the bottom it goes above the field.
            let f = place(slot, field(20., 560., 240., 28.), 100.).unwrap();
            assert_eq!(f.y, 80. + 560. - GAP - 100.);
            assert!(inside(f));
            // Too tall for either side: inside, at the bottom.
            let f = place(slot, field(20., 250., 240., 28.), 590.).unwrap();
            assert!(inside(f), "{f:?}");
            // Out of view: hidden.
            assert_eq!(place(slot, field(20., -40., 240., 28.), 100.), None);
            assert_eq!(place(slot, field(20., 600., 240., 28.), 100.), None);
            assert_eq!(place(slot, field(width, 100., 240., 28.), 100.), None);
        }
        // A page view narrower than the list: as wide as the view.
        let tiny = Frame {
            x: 0.,
            y: 0.,
            w: 200.,
            h: 300.,
        };
        let f = place(tiny, field(10., 10., 240., 28.), 100.).unwrap();
        assert_eq!((f.x, f.w), (0., 200.));
        assert_eq!(
            place(Frame { w: 0., ..tiny }, field(10., 10., 1., 1.), 1.),
            None
        );
    }

    /// R7: `vault.fill` gets its gesture in exactly one place, a row's mouse-up.
    #[test]
    fn the_fill_gesture_is_made_only_in_the_rows_click() {
        let source = include_str!("offer_list.rs");
        let source = source.split("#[cfg(test)]").next().unwrap();
        // Its code, not its comments.
        let code: String = source
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(code.matches("Call::ui_with_gesture()").count(), 1);
        let pick = &source[source.find("fn pick(").unwrap()..];
        let pick = &pick[..pick.find("\n    }\n").unwrap()];
        assert!(pick.contains("Call::ui_with_gesture()") && pick.contains("\"vault.fill\""));
        assert!(pick.contains("click_counts(self.armed_at, Instant::now())"));
        assert!(
            source.contains("move |this: &mut OfferRows,")
                && source.contains("this.pick(login, cx)")
        );
        // The click is a mouse-up of a row, through `guarded`.
        let row = &source[source.find("fn row(").unwrap()..];
        assert!(row.contains(".on_mouse_up(") && row.contains("cx.listener(crate::ui::guarded("));
    }

    #[test]
    fn no_offer_for_another_tab_and_no_rows_no_window() {
        let mut state = BrowserState::default();
        assert!(shown_offer(&state).is_none());
        state.vault.offer = Some(offer(&[1], &[]));
        // No tab 4 is selected (none is): nothing.
        assert!(shown_offer(&state).is_none());
        let slot = Frame {
            x: 0.,
            y: 0.,
            w: 800.,
            h: 600.,
        };
        assert_eq!(want_of(&state, slot), None);
    }

    /// #28: with a pair on screen the list anchors on the focused pane, whose page the offer's
    /// field rect is relative to; with the flag off, on the whole slot.
    #[test]
    fn the_anchor_is_the_focused_pane_in_a_split() {
        use emblem_domain::tabs::TabPair;
        let mut state = BrowserState::default();
        for id in [1, 2] {
            state
                .strip
                .tabs
                .push(emblem_domain::Tab::new(TabId(id), Millis(0)));
        }
        state.strip.selected = Some(TabId(2));
        state.strip.splits = vec![TabPair::new(TabId(1), TabId(2), 250)];
        let b = Bounds::new(
            gpui::point(px(220.), px(52.)),
            gpui::size(px(808.), px(600.)),
        );
        let whole = Frame::of(b);
        state.settings.flags.split_view = false;
        assert_eq!(Frame::anchor(&state, b), whole, "flag off: the slot");
        state.settings.flags.split_view = true;
        let pane = split_view::panes(
            page_slot::rect_of(b),
            250,
            emblem_domain::tabs::SplitAxis::Columns,
            split_view::Side::Right,
        )
        .right;
        let got = Frame::anchor(&state, b);
        assert_eq!(
            (got.x, got.y, got.w, got.h),
            (pane.x, pane.y, pane.w, pane.h)
        );
        state.strip.selected = Some(TabId(1));
        let pane = split_view::panes(
            page_slot::rect_of(b),
            250,
            emblem_domain::tabs::SplitAxis::Columns,
            split_view::Side::Left,
        )
        .left;
        assert_eq!(Frame::anchor(&state, b).w, pane.w);
        assert_eq!(Frame::anchor(&state, b).x, 220.);
    }
}
