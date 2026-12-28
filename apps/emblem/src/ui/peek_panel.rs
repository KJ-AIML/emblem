//! The peek's panel: the folded sidebar shown over the page's left edge (P3c Task 4).
//!
//! The page is a native view above everything GPUI paints in the window, so a sidebar the window
//! draws itself cannot cover it. The panel is the root view of an `Overlay` (a child window, as the
//! suggestions panel is) that shows the same `sidebar` for the same state: the same tabs, the same
//! "+ New Tab" row, the foot. It is created on the first peek and hidden after; `WindowView` places
//! it.
//!
//! **Under the toolbar (P6).** The toolbar is the page card's top and stays in view while the
//! sidebar is folded: its toggle (which unfolds the sidebar for good) and the traffic lights above
//! it must never be covered. The panel therefore hangs from the toolbar's bottom edge, with no top
//! row of its own (`Frame::top_row`); the address pill is in the main window, so the panel holds no
//! text field and holds the peek out only through a popover of the foot.
//!
//! The panel is a window of its own, so its clicks are its own: a tab clicked here ends an edit of
//! the field and gives the page the keyboard in the main window (`WindowView::tab_clicked` looks
//! at which window the click came from). A popover of the foot open here takes the keyboard by making
//! the panel the key window (`BrowserEvent::FootOpened { panel: true }`) and holds the panel out
//! while it is open.

use std::cell::RefCell;
use std::rc::Rc;

use crate::platform::sys::Overlay;
use gpui::{
    Context, Entity, ScrollHandle, UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px,
};

use crate::app::Browser;
use crate::ui::foot;
use crate::ui::sidebar::{self, Frame, ScrollKey};
use crate::ui::tab_row::IconImages;
use crate::ui::theme;
use crate::ui::window::{WindowView, frame_gradient};

/// The overlay that holds the panel.
pub type PeekOverlay = Overlay<SidebarPanel>;

/// The radius of the panel's bottom-left corner, in points: the window's own corners are rounded
/// and the panel is a rectangle over the bottom-left one, so its corner is cut to the window's (the
/// window's radius on macOS is about this; the area outside the radius is transparent).
const PANEL_CORNER_R: f32 = 16.;

/// The width of the line on the panel's right edge, in points: it lies on the page, so it needs
/// an edge of its own.
const EDGE_W: f32 = 1.;

pub struct SidebarPanel {
    pub(super) browser: Entity<Browser>,
    /// The main window's view: a tab's clicks report to it.
    pub(super) root: WeakEntity<WindowView>,
    /// The site icons' images, shared with the main window's sidebar.
    pub(super) icons: Rc<RefCell<IconImages>>,
    pub(super) scroll: UniformListScrollHandle,
    pub(super) pin_scroll: ScrollHandle,
    pub(super) scroll_key: Option<ScrollKey>,
}

impl Render for SidebarPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme::chrome_theme(window.appearance(), self.browser.read(cx).state());
        let width = f32::from(window.viewport_size().width) - EDGE_W;
        // The foot (P5): this window's own view of it (a popover open here is the panel's), made
        // before the frame reads the state.
        let foot = foot::entity(window, cx, &self.browser, self.root.clone(), width, true);
        let state = self.browser.read(cx).state();
        // The list scrolls to the selected tab when the panel first draws it and when the
        // selection or the tab count changes, as the window's does.
        let pin_row = sidebar::pin_row_to_scroll(self.scroll_key, &state.strip);
        let (key, row) = sidebar::scroll_step(
            self.scroll_key,
            &state.strip,
            state.settings.flags.split_view,
        );
        self.scroll_key = Some(key);
        if let Some(pin_row) = pin_row {
            // As the window's: asked again on the next frame, once the block has been laid out.
            self.pin_scroll.scroll_to_item(pin_row);
            let again = self.pin_scroll.clone();
            cx.on_next_frame(window, move |_, window, _| {
                again.scroll_to_item(pin_row);
                window.refresh();
            });
        }
        if let Some(row) = row {
            self.scroll
                .scroll_to_item(row, gpui::ScrollStrategy::Nearest);
        }
        let colours = theme::frame_colours(theme::current_accent(state), theme.dark, theme.finish);
        let mut parts = sidebar::parts(
            state,
            theme,
            &self.browser,
            &self.root,
            &self.icons,
            &self.scroll,
            &self.pin_scroll,
        );
        parts.foot = foot::part(&foot);
        let sidebar = sidebar::sidebar(
            state,
            theme,
            parts,
            Frame {
                width,
                chrome: crate::ui::layout::Chrome::current(),
                // The toolbar above has the lights' place and the window's row; the panel hangs
                // from under it.
                traffic_room: None,
                // The panel is a child window: it cannot move the window it lies on.
                drags: false,
                corner: PANEL_CORNER_R,
                top_row: false,
            },
        );
        div()
            .size_full()
            .flex()
            .rounded_bl(px(PANEL_CORNER_R))
            .bg(frame_gradient(&colours))
            .child(sidebar)
            .child(
                div()
                    .flex_none()
                    .w(px(EDGE_W))
                    .h_full()
                    .bg(colours.hairline),
            )
    }
}
