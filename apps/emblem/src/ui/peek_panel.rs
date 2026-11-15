//! The peek's panel: the folded sidebar shown over the page's left edge (P3c Task 4).
//!
//! The page is a native view above everything GPUI paints in the window, so a sidebar the window
//! draws itself cannot cover it. The panel is the root view of an `Overlay` (a child window, as the
//! suggestions panel is) that shows the same `sidebar` for the same state: the same address field
//! (the one `Field` entity, which paints in whichever window shows it), the same tabs, the same
//! "New tab" row. It is created on the first peek and hidden after; `WindowView` places it.
//!
//! The panel is a window of its own, so its clicks are its own: a tab clicked here ends an edit of
//! the field and gives the page the keyboard in the main window (`WindowView::tab_clicked` looks
//! at which window the click came from), and the address field here takes the keyboard by making
//! the panel the key window (`Overlay::make_key`, from `WindowView::focus_field`).

use std::cell::RefCell;
use std::rc::Rc;

use emblem_sys_mac::Overlay;
use gpui::{Context, Entity, UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px};

use crate::app::Browser;
use crate::ui::field::Field;
use crate::ui::layout::{self, Rect};
use crate::ui::sidebar::{self, ScrollKey};
use crate::ui::tab_row::IconImages;
use crate::ui::theme::Theme;
use crate::ui::window::{SharedOverlay, SharedPlace, WindowView, field_box, nav_buttons};

/// The overlay that holds the panel.
pub type PeekOverlay = Overlay<SidebarPanel>;

/// The width of the line on the panel's right edge, in points: it lies on the page, so it needs
/// an edge of its own.
const EDGE_W: f32 = 1.;

pub struct SidebarPanel {
    pub(super) browser: Entity<Browser>,
    pub(super) field: Entity<Field>,
    /// The main window's view: a tab's clicks report to it, and it knows the suggestions.
    pub(super) root: WeakEntity<WindowView>,
    /// The site icons' images, shared with the main window's sidebar.
    pub(super) icons: Rc<RefCell<IconImages>>,
    /// The suggestions panel and where it goes: the field here places it, as it does in the
    /// main window (the panel's origin is the main window's, so the coordinates agree).
    pub(super) suggestions: SharedOverlay,
    pub(super) place: SharedPlace,
    pub(super) scroll: UniformListScrollHandle,
    pub(super) scroll_key: Option<ScrollKey>,
}

impl Render for SidebarPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let state = self.browser.read(cx).state();
        let width = f32::from(window.viewport_size().width) - EDGE_W;
        // The list scrolls to the selected tab when the panel first draws it and when the
        // selection or the tab count changes, as the window's does.
        let (key, row) = sidebar::scroll_step(self.scroll_key, &state.strip);
        self.scroll_key = Some(key);
        if let Some(row) = row {
            self.scroll
                .scroll_to_item(row, gpui::ScrollStrategy::Nearest);
        }
        let focused = self.field.read(cx).focus_handle().is_focused(window);
        let rows = if focused {
            self.root
                .read_with(cx, |root, _| root.suggestion_count())
                .unwrap_or(0)
        } else {
            0
        };
        let field = field_box(
            &self.field,
            self.suggestions.clone(),
            self.place.clone(),
            rows,
        );
        let parts = sidebar::parts(
            state,
            theme,
            &self.browser,
            &self.root,
            &self.icons,
            &self.scroll,
        );
        let nav = nav_buttons(&self.browser, theme, theme.side_hover);
        div()
            .size_full()
            .flex()
            .bg(theme.frame)
            .child(sidebar::sidebar(
                state,
                theme,
                field.into_any_element(),
                nav,
                parts,
                width,
                // The lights' place is under the panel (it covers them); in full screen there is
                // none.
                (!emblem_sys_mac::is_full_screen(window)).then_some(Rect {
                    x: 0.,
                    y: 0.,
                    w: layout::TRAFFIC_ROOM_W,
                    h: layout::TRAFFIC_ROW_H,
                }),
            ))
            .child(div().flex_none().w(px(EDGE_W)).h_full().bg(theme.rule))
    }
}
