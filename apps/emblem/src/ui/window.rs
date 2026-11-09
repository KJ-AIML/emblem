//! The window: the tab row (top or left), the toolbar with the address field, and the page slot.
//! It renders `engine.snapshot()` and redraws only when the browser notifies (a command ran, a
//! web event came) or the system appearance changes.
//!
//! **Focus** (P0 findings 2 to 4). GPUI focus is always on the field or on the page slot, never
//! blurred. Each move also moves AppKit's first responder:
//! - to the field (⌘L, a click on it): `HostView::focus_gpui`;
//! - to the page (Enter, Escape, Tab, a pick): GPUI focus on the slot and `HostView::focus_page`;
//! - a click on a page makes it first responder through AppKit; `HostView::on_page_click` tells
//!   us, and a deferred task moves GPUI focus to the slot;
//! - an internal page (`emblem://…`) is a GPUI view in the slot: "to the page" is GPUI focus on
//!   the slot and `HostView::focus_gpui`, never a web view.
//!
//! **Suggestions.** Each edit runs `field.suggest` (a query, from the window); the lines go to the
//! `Suggestions` overlay, which a canvas under the field places right below it on every frame
//! while it has lines (so it follows a resize). Up and Down choose a line, Enter or a click picks
//! it, Escape closes it. The overlay window is closed when this view is released.

use std::cell::RefCell;
use std::rc::Rc;

use emblem_blueprint::TabsPosition;
use emblem_domain::Life;
use emblem_primitives::SurfaceId;
use emblem_sys_mac::{HostView, Overlay, trampoline};
use gpui::{
    App, AppContext as _, AsyncApp, AsyncWindowContext, Bounds, Context, Entity, FocusHandle,
    MouseButton, Pixels, Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions,
    canvas, div, point, prelude::*, px, size,
};
use serde_json::json;

use crate::app::{Browser, BrowserEvent, with_browser};
use crate::ui::blocked_popups;
use crate::ui::bookmarks_bar::{self, BookmarksBar};
use crate::ui::dialog_banner::{BannerEvent, DialogBanner};
use crate::ui::field::{Field, FieldEvent};
use crate::ui::find_bar::{FindBar, FindEvent};
use crate::ui::notice;
use crate::ui::page_slot::{SharedHost, page_slot, prune_pages};
use crate::ui::pages::bookmarks::BookmarksPage;
use crate::ui::pages::history::HistoryPage;
use crate::ui::pages::settings::SettingsPage;
use crate::ui::pages::slot_page;
use crate::ui::suggestions::{self, Line, Suggestions};
use crate::ui::tab_row::{IconImages, tab_row};
use crate::ui::theme::Theme;
use crate::wiring::log;

type SharedOverlay = Rc<RefCell<Option<Overlay<Suggestions>>>>;

/// The gap between the field and the suggestions panel.
const PANEL_GAP: f32 = 4.;

/// `DRAWABLES` on a GPUI window.
fn limit_drawables(window: &Window) {
    match emblem_sys_mac::window::limit_drawables(window, DRAWABLES) {
        Ok(true) => {}
        Ok(false) => log("drawable count: the window's layer is not a CAMetalLayer"),
        Err(e) => log(&format!("drawable count: {e}")),
    }
}

/// `n` points as GPUI's `f32` (sizes here are at most 4000, exact in an `f32`).
fn f32_of(n: u32) -> f32 {
    u16::try_from(n).map_or(f32::from(u16::MAX), f32::from)
}

/// How many drawables each GPUI window's `CAMetalLayer` may hold (GPUI asks for 3), the main
/// window's and the suggestions overlay's (`emblem_sys_mac::window::limit_drawables`). Each is a
/// window-sized `IOSurface` in our own footprint: 15 MB at 1200×800 pt on a 2× display.
///
/// Measured in Task 19, own footprint in MB, 1200×800 pt at 2×:
/// - `cargo xtask bench demo-local`, 10 runs each: with 3, median 76.3 and p90 91.1 (4 runs of 10
///   held a third 15 MB surface); with 2, median 76.0 and p90 76.3.
/// - `cargo xtask bench footprint --runs 10`: no third surface with either (median 77.5 both; p90
///   77.6 with 3, 77.9 with 2).
///
/// A resize and a self-scrolling page draw correctly with 2 (`footprint --smoke`).
pub const DRAWABLES: usize = 2;

pub struct WindowView {
    browser: Entity<Browser>,
    field: Entity<Field>,
    /// The selected tab's waiting dialog, over the top of the page slot.
    banner: Entity<DialogBanner>,
    /// The find bar (⌘F), between the dialog banner and the page slot while it is open.
    find: Entity<FindBar>,
    /// The history page's view (`emblem://history`): it keeps its search between redraws.
    history: Entity<HistoryPage>,
    /// The bookmarks page's view (`emblem://bookmarks`), as the history's.
    bookmarks: Entity<BookmarksPage>,
    /// The settings page's view (`emblem://settings`): it keeps its search and its open picker.
    settings: Entity<SettingsPage>,
    /// The bookmarks bar under the toolbar, drawn only while its flag is on.
    bar: Entity<BookmarksBar>,
    slot_focus: FocusHandle,
    host: SharedHost,
    overlay: SharedOverlay,
    overlay_place: SharedPlace,
    lines: Vec<Line>,
    chosen: Option<usize>,
    /// The site icons' images, kept between redraws of the tab row.
    icons: IconImages,
    _subscriptions: Vec<Subscription>,
}

/// Opens the browser window (and its suggestions overlay, hidden).
pub fn open(browser: Entity<Browser>, cx: &mut App) -> Result<(), String> {
    let host: SharedHost = Rc::default();
    let overlay: SharedOverlay = Rc::default();
    let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Emblem".into()),
            ..TitlebarOptions::default()
        }),
        ..WindowOptions::default()
    };
    let (built_host, built_overlay) = (host.clone(), overlay.clone());
    let handle = cx
        .open_window(options, move |window, cx| {
            limit_drawables(window);
            match HostView::attach(window) {
                Ok(view) => *built_host.borrow_mut() = Some(view),
                Err(e) => log(&format!("no native view for pages: {e}")),
            }
            cx.new(|cx| WindowView::new(browser, built_host, built_overlay, window, cx))
        })
        .map_err(|e| e.to_string())?;

    let opened = match host.try_borrow() {
        Ok(view) => view.as_ref().map(|view| {
            Overlay::open(cx, view, |window, cx| {
                limit_drawables(window);
                cx.new(|_| Suggestions {
                    main: Some(handle),
                    ..Suggestions::new()
                })
            })
        }),
        Err(_) => None,
    };
    match opened {
        Some(Ok(panel)) => *overlay.borrow_mut() = Some(panel),
        Some(Err(e)) => log(&format!("no suggestions panel: {e}")),
        None => {}
    }
    handle
        .update(cx, |root, window, cx| root.opened(window, cx))
        .map_err(|e| e.to_string())
}

impl WindowView {
    fn new(
        browser: Entity<Browser>,
        host: SharedHost,
        overlay: SharedOverlay,
        window: &mut Window,
        cx: &mut Context<WindowView>,
    ) -> WindowView {
        let field = cx.new(|cx| Field::new(browser.clone(), cx));
        let banner = cx.new(|cx| DialogBanner::new(browser.clone(), cx));
        let find = cx.new(|cx| FindBar::new(browser.clone(), window, cx));
        let history = cx.new(|cx| HistoryPage::new(browser.clone(), cx));
        let bookmarks = cx.new(|cx| BookmarksPage::new(browser.clone(), cx));
        let settings = cx.new(|cx| SettingsPage::new(browser.clone(), cx));
        let bar = cx.new(|cx| BookmarksBar::new(browser.clone(), cx));
        let subscriptions = vec![
            cx.subscribe_in(&banner, window, |this, _, e: &BannerEvent, window, cx| {
                trampoline::guard(|| match e {
                    // A prompt or a sign-in: its field takes the keyboard from the page.
                    BannerEvent::WantsKeyboard(focus) => {
                        this.leave_field(cx);
                        window.focus(focus, cx);
                        this.with_host(|host| host.focus_gpui());
                    }
                    BannerEvent::Answered => this.focus_page(window, cx),
                });
            }),
            // Every engine notify (a command, a web event, a timer, the pressure, the tick):
            // pages the engine dropped leave the window now, not at the next paint, which a
            // hidden window never gets (I1).
            cx.observe(&browser, |this, browser, cx| {
                trampoline::guard(|| prune_pages(&browser, &this.host, cx));
                cx.notify();
            }),
            cx.subscribe_in(&browser, window, |this, _, e: &BrowserEvent, window, cx| {
                trampoline::guard(|| match e {
                    BrowserEvent::FocusField => this.focus_field(window, cx),
                    BrowserEvent::FocusFind => this.focus_find(window, cx),
                    // A pick began: Esc must reach the page's picker.
                    BrowserEvent::FocusPage => {
                        this.leave_field(cx);
                        this.focus_page(window, cx);
                    }
                    BrowserEvent::ResizeWindow { width, height } => {
                        let to = size(px(f32_of(*width)), px(f32_of(*height)));
                        window.resize(to);
                    }
                });
            }),
            cx.subscribe_in(&find, window, |this, _, e: &FindEvent, window, cx| {
                trampoline::guard(|| match e {
                    FindEvent::FocusPage => this.focus_page(window, cx),
                });
            }),
            cx.subscribe_in(&field, window, |this, _, e: &FieldEvent, window, cx| {
                trampoline::guard(|| this.on_field(e, window, cx));
            }),
            cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            cx.on_release(|this: &mut WindowView, cx| {
                let panel = this.overlay.borrow_mut().take();
                if let Some(panel) = panel {
                    panel.close(cx);
                }
            }),
        ];
        WindowView {
            browser,
            field,
            banner,
            find,
            history,
            bookmarks,
            settings,
            bar,
            slot_focus: cx.focus_handle(),
            host,
            overlay,
            overlay_place: SharedPlace::default(),
            lines: Vec::new(),
            chosen: None,
            icons: IconImages::default(),
            _subscriptions: subscriptions,
        }
    }

    /// After the window is up: the page-click report, closing quits, and the first focus.
    fn opened(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        let weak = cx.entity().downgrade();
        let async_cx = window.to_async(cx);
        if let Ok(mut host) = self.host.try_borrow_mut()
            && let Some(host) = host.as_mut()
        {
            host.on_page_click(move |surface| {
                let weak = weak.clone();
                // Deferred: the click can arrive inside a GPUI update.
                async_cx
                    .spawn(async move |cx: &mut AsyncWindowContext| {
                        trampoline::guard(|| {
                            let _gone = weak.update_in(cx, |root, window, cx| {
                                root.page_clicked(surface, window, cx);
                            });
                        });
                    })
                    .detach();
            });
        }
        let browser = self.browser.clone();
        window.on_window_should_close(cx, move |_, cx| {
            trampoline::guard(|| Browser::quit(&browser, cx));
            true
        });
        // A blank tab starts in the field, a page with the keyboard.
        let blank = self
            .browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .is_none_or(|t| t.url.is_none());
        if blank {
            self.focus_field(window, cx);
        } else {
            self.focus_page(window, cx);
        }
    }

    // ---- focus --------------------------------------------------------------------------------

    fn selected_surface(&self, cx: &App) -> Option<SurfaceId> {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .and_then(|t| t.surface)
    }

    fn focus_field(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        self.field.update(cx, |field, cx| {
            if !field.is_editing() {
                let address = field.address(cx);
                field.begin(address, cx);
            }
        });
        let focus = self.field.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
        self.with_host(|host| host.focus_gpui());
    }

    /// The find bar's field takes the keyboard from the page or the address field (⌘F), with its
    /// text selected. Done again on the next frame: the bar is drawn from this frame on.
    fn focus_find(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        self.leave_field(cx);
        self.find.update(cx, |find, cx| find.select_all(cx));
        let focus = self.find.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.with_host(|host| host.focus_gpui());
        cx.on_next_frame(window, |this, window, cx| {
            trampoline::guard(|| {
                let focus = this.find.read(cx).focus_handle(cx);
                if this.browser.read(cx).find().is_open() {
                    window.focus(&focus, cx);
                }
            });
        });
    }

    /// The page gets the keyboard: GPUI focus on the slot, the selected page first responder (on
    /// the next frame when it is not placed yet).
    fn focus_page(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        window.focus(&self.slot_focus, cx);
        if !self.focus_selected_page(cx) {
            cx.on_next_frame(window, |this, _, cx| {
                trampoline::guard(|| {
                    this.focus_selected_page(cx);
                });
            });
        }
    }

    /// The selected tab's page takes the keyboard: its web view, or GPUI for an internal page
    /// (which the slot draws; the slot has GPUI focus already). False when the web view is not
    /// placed yet.
    fn focus_selected_page(&self, cx: &App) -> bool {
        if self.selected_is_internal(cx) {
            return self.with_host(|host| host.focus_gpui());
        }
        match self.selected_surface(cx) {
            Some(surface) => self.with_host(|host| host.focus_page(surface)),
            None => false,
        }
    }

    fn selected_is_internal(&self, cx: &App) -> bool {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .is_some_and(|t| t.life == Life::Internal)
    }

    fn with_host(&self, f: impl FnOnce(&mut HostView) -> bool) -> bool {
        match self.host.try_borrow_mut() {
            Ok(mut host) => host.as_mut().is_some_and(f),
            Err(_) => false,
        }
    }

    /// A tab in the row was clicked (selected, closed, or a new one): an edit in the field ends,
    /// with its suggestions, and the page has the keyboard.
    pub fn tab_clicked(&mut self, window: &mut Window, cx: &mut Context<WindowView>) {
        if self.field.read(cx).is_editing() {
            self.leave_field(cx);
            self.focus_page(window, cx);
        }
    }

    /// A page took the keyboard by a click.
    fn page_clicked(&mut self, _: SurfaceId, window: &mut Window, cx: &mut Context<WindowView>) {
        self.leave_field(cx);
        window.focus(&self.slot_focus, cx);
    }

    // ---- the field and its suggestions ---------------------------------------------------

    fn on_field(&mut self, e: &FieldEvent, window: &mut Window, cx: &mut Context<WindowView>) {
        match e {
            FieldEvent::Edited(text) => self.suggest(text, cx),
            FieldEvent::Submit(text) => match self.chosen {
                Some(i) => self.pick(i, window, cx),
                None => self.submit(text, window, cx),
            },
            FieldEvent::Cancel | FieldEvent::FocusPage => {
                self.leave_field(cx);
                self.focus_page(window, cx);
            }
            FieldEvent::Up => self.choose(-1, cx),
            FieldEvent::Down => self.choose(1, cx),
            FieldEvent::Clicked => self.focus_field(window, cx),
        }
    }

    fn suggest(&mut self, text: &str, cx: &mut Context<WindowView>) {
        let answer = with_browser(&self.browser, cx, |b, cx| {
            b.ui("field.suggest", json!({ "text": text }), cx)
        });
        self.lines = suggestions::lines_of(answer);
        self.chosen = None;
        self.sync_overlay(cx);
    }

    /// Moves the chosen line by `step` (wrapping; none chosen before goes to the first or last).
    fn choose(&mut self, step: isize, cx: &mut Context<WindowView>) {
        let n = self.lines.len();
        if n == 0 {
            return;
        }
        self.chosen = Some(match (self.chosen, step < 0) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        });
        self.sync_overlay(cx);
    }

    /// Runs line `i` of the suggestions (Enter on a chosen line, or a click in the panel).
    pub fn pick(&mut self, i: usize, window: &mut Window, cx: &mut Context<WindowView>) {
        let Some(line) = self.lines.get(i).cloned() else {
            return;
        };
        let (id, params) = line.command();
        self.leave_field(cx);
        with_browser(&self.browser, cx, |b, cx| b.ui(id, params, cx));
        self.focus_page(window, cx);
    }

    fn submit(&mut self, text: &str, window: &mut Window, cx: &mut Context<WindowView>) {
        self.leave_field(cx);
        if !text.trim().is_empty() {
            with_browser(&self.browser, cx, |b, cx| {
                b.ui("field.submit", json!({ "text": text }), cx)
            });
        }
        self.focus_page(window, cx);
    }

    /// The field stops editing and the suggestions close.
    fn leave_field(&mut self, cx: &mut Context<WindowView>) {
        self.field.update(cx, |field, cx| field.end(cx));
        self.lines.clear();
        self.chosen = None;
        self.sync_overlay(cx);
    }

    /// Gives the overlay the lines, and redraws this window (whose canvas shows or hides it).
    fn sync_overlay(&mut self, cx: &mut Context<WindowView>) {
        let handle = self
            .overlay
            .try_borrow()
            .ok()
            .and_then(|o| o.as_ref().map(Overlay::handle));
        if let Some(handle) = handle {
            let (lines, chosen) = (self.lines.clone(), self.chosen);
            let _gone = handle.update(cx, |panel, _, cx| {
                panel.lines = lines;
                panel.chosen = chosen;
                cx.notify();
            });
        }
        cx.notify();
    }

    fn nav_button(&self, label: &'static str, id: &'static str, theme: Theme) -> impl IntoElement {
        let browser = self.browser.clone();
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(26.))
            .rounded(px(6.))
            .text_color(theme.ink_dim)
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                with_browser(&browser, cx, |b, cx| b.ui(id, json!({}), cx));
            })
            .child(label)
    }
}

/// Where the suggestions panel should be. A frame decides it (`want_overlay`, from the field's
/// canvas prepaint); a task applies it after the frame (`apply_overlay`).
///
/// Why not in the frame: `Overlay::show_at` resizes the panel's NSWindow, and AppKit tells the
/// panel's GPUI view at once; GPUI then needs the `App`, which the main window's draw holds, so
/// the panel never learnt its new size and laid out at its old one (1×1 pt at first).
#[derive(Debug, Default)]
struct OverlayPlace {
    /// What the latest frame wants: the panel's rect, or `None` to hide it.
    wanted: Option<Bounds<Pixels>>,
    /// What was applied last (`None` before the first time).
    applied: Option<Option<Bounds<Pixels>>>,
    /// A task to apply `wanted` is on its way.
    scheduled: bool,
}

type SharedPlace = Rc<RefCell<OverlayPlace>>;

/// Records where the panel should be: right under the field (`field` is its bounds) with `rows`
/// lines, or hidden. Starts a task when that differs from what is applied, so a still window
/// starts none.
fn want_overlay(
    overlay: &SharedOverlay,
    place: &SharedPlace,
    field: Bounds<Pixels>,
    rows: usize,
    cx: &mut App,
) {
    let wanted = (rows > 0).then(|| {
        Bounds::new(
            point(field.left(), field.bottom() + px(PANEL_GAP)),
            size(field.size.width, suggestions::panel_height(rows)),
        )
    });
    let Ok(mut p) = place.try_borrow_mut() else {
        return;
    };
    p.wanted = wanted;
    if p.applied == Some(wanted) || p.scheduled {
        return;
    }
    p.scheduled = true;
    drop(p);
    let (overlay, place) = (overlay.clone(), place.clone());
    cx.spawn(async move |cx: &mut AsyncApp| {
        trampoline::guard(|| apply_overlay(&overlay, &place, cx));
    })
    .detach();
}

/// Moves (or hides) the panel as the latest frame wanted. It runs outside any GPUI update, so the
/// panel's GPUI window takes its new size from AppKit's resize call; it is then told again
/// (`bounds_changed`) and redrawn, in case AppKit sent nothing (same frame size).
fn apply_overlay(overlay: &SharedOverlay, place: &SharedPlace, cx: &mut AsyncApp) {
    let wanted = {
        let Ok(mut p) = place.try_borrow_mut() else {
            return;
        };
        p.scheduled = false;
        p.applied = Some(p.wanted);
        p.wanted
    };
    let handle = {
        let Ok(overlay) = overlay.try_borrow() else {
            return;
        };
        let Some(panel) = overlay.as_ref() else {
            return;
        };
        match wanted {
            Some(rect) => panel.show_at(rect),
            None if panel.is_shown() => panel.hide(),
            None => {}
        }
        panel.handle()
    };
    if wanted.is_some() {
        let _gone = handle.update(cx, |_, window, cx| {
            window.bounds_changed(cx);
            window.refresh();
        });
    }
}

impl Render for WindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let state = self.browser.read(cx).state();
        let vertical = state.settings.tabs_position == TabsPosition::Left;
        let loading = state.strip.selected_tab().is_some_and(|t| t.loading);
        let tabs = tab_row(
            state,
            theme,
            &self.browser,
            cx.weak_entity(),
            &mut self.icons,
        );

        let field_focused = self.field.read(cx).focus_handle().is_focused(window);
        let rows = if field_focused { self.lines.len() } else { 0 };
        let (overlay, place) = (self.overlay.clone(), self.overlay_place.clone());
        let field = div()
            .relative()
            .flex()
            .flex_1()
            .child(self.field.clone())
            .child(
                canvas(
                    move |bounds, _, cx| {
                        trampoline::guard(|| want_overlay(&overlay, &place, bounds, rows, cx));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        let toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(40.))
            .px(px(8.))
            .bg(theme.chrome)
            .border_b_1()
            .border_color(if loading { theme.accent } else { theme.rule })
            .child(self.nav_button("\u{2039}", "tab.back", theme))
            .child(self.nav_button("\u{203a}", "tab.forward", theme))
            .child(self.nav_button("\u{21bb}", "tab.reload", theme))
            .child(field);
        let notice = self
            .browser
            .read(cx)
            .notice()
            .map(|n| notice::bar(n, theme, &self.browser));
        let bookmarks_bar = bookmarks_bar::visible(state).then(|| self.bar.clone());
        let blocked = blocked_popups::bar(state, theme, &self.browser);
        let banner = self.banner.clone();
        let page = page_slot(
            &self.browser,
            &self.host,
            &self.slot_focus,
            theme.page,
            slot_page(
                state,
                theme,
                &self.browser,
                &self.history,
                &self.bookmarks,
                &self.settings,
            ),
        );

        let root = div()
            .size_full()
            .flex()
            .bg(theme.chrome)
            .text_color(theme.ink);
        if vertical {
            root.flex_row().child(tabs).child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .h_full()
                    .child(toolbar)
                    .children(notice)
                    .children(bookmarks_bar)
                    .children(blocked)
                    .child(banner)
                    .child(self.find.clone())
                    .child(page),
            )
        } else {
            root.flex_col()
                .child(div().border_b_1().border_color(theme.rule).child(tabs))
                .child(toolbar)
                .children(notice)
                .children(bookmarks_bar)
                .children(blocked)
                .child(banner)
                .child(self.find.clone())
                .child(page)
        }
    }
}
