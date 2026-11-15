//! The colours of the window: one light/dark pair per colour, chosen by the system appearance
//! (`Window::appearance`, which follows System Settings and redraws when it changes).

use gpui::{Rgba, WindowAppearance, rgba};

/// One colour in a light and a dark appearance (`0xRRGGBBAA`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    pub light: u32,
    pub dark: u32,
}

impl Pair {
    const fn new(light: u32, dark: u32) -> Pair {
        Pair { light, dark }
    }

    fn pick(self, dark: bool) -> Rgba {
        rgba(if dark { self.dark } else { self.light })
    }
}

/// The window's background behind the tab row and the field.
pub const CHROME: Pair = Pair::new(0xf2f2f4ff, 0x232326ff);
/// The page slot before a page has drawn.
pub const PAGE: Pair = Pair::new(0xffffffff, 0x1b1b1dff);
/// Lines between the parts.
pub const RULE: Pair = Pair::new(0xd9d9deff, 0x3a3a3fff);
/// Strong text: titles, the registrable domain.
pub const INK: Pair = Pair::new(0x1d1d1fff, 0xf2f2f4ff);
/// Weak text: the subdomain, placeholders, a sleeping tab.
pub const INK_DIM: Pair = Pair::new(0x8a8a90ff, 0x8e8e94ff);
/// A tab under the pointer.
pub const TAB_HOVER: Pair = Pair::new(0xe4e4e8ff, 0x2e2e32ff);
/// The selected tab.
pub const TAB_SELECTED: Pair = Pair::new(0xffffffff, 0x3a3a3fff);
/// The letter tile of a tab.
pub const TILE: Pair = Pair::new(0xdcdce2ff, 0x46464cff);
/// The address field.
pub const FIELD: Pair = Pair::new(0xffffffff, 0x2c2c30ff);
/// The field's ring and caret when it has the keyboard; the chosen suggestion's mark.
pub const ACCENT: Pair = Pair::new(0x0a64d8ff, 0x4c9bffff);
/// Selected text in the field.
pub const SELECTION: Pair = Pair::new(0x0a64d833, 0x4c9bff55);
/// "Not secure".
pub const WARN: Pair = Pair::new(0xc0392bff, 0xff6b5bff);
/// The suggestions panel.
pub const PANEL: Pair = Pair::new(0xffffffff, 0x2c2c30ff);
/// The chosen suggestion.
pub const PANEL_CHOSEN: Pair = Pair::new(0xe8f0fcff, 0x33415aff);

// The page as a card on a frame, with the tabs down the side (P3c). The greys are Search's
// `Palette.NS` (`frame` 0.955/0.075, `sideWash` 0.895/0.155, `sideHover` 0.915/0.13, `sideTile`
// 0.925/0.115 as 0 to 1 greys, light/dark), rounded to 8 bits.

/// Around the page's card, behind the sidebar and the toolbar: a touch off the page's own colour,
/// so the card reads as one.
pub const FRAME: Pair = Pair::new(0xf4f4f4ff, 0x131313ff);
/// The selected tab in the sidebar (Search `sideWash`).
pub const SIDE_SELECTED: Pair = Pair::new(0xe4e4e4ff, 0x282828ff);
/// A sidebar row under the pointer.
pub const SIDE_HOVER: Pair = Pair::new(0xe9e9e9ff, 0x212121ff);
/// The resting tile of a sidebar row (a letter, a pin's square).
pub const SIDE_TILE: Pair = Pair::new(0xecececff, 0x1d1d1dff);
/// The card's edge: the primary colour (black, white) at 8 % (Search `CardEdge.edge`), a veil that
/// the frame shows through. A [decided-by-agent] choice: Search strokes it over the page; a web view
/// covers anything GPUI paints inside the card, so the edge is a one-point ring around the page,
/// painted by GPUI from this pair on every frame (`window::card_overlay`): an appearance change
/// needs no layer colour.
pub const CARD_EDGE: Pair = Pair::new(0x00000014, 0xffffff14);

/// The colours for one appearance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub dark: bool,
    pub chrome: Rgba,
    pub page: Rgba,
    pub rule: Rgba,
    pub ink: Rgba,
    pub ink_dim: Rgba,
    pub tab_hover: Rgba,
    pub tab_selected: Rgba,
    pub tile: Rgba,
    pub field: Rgba,
    pub accent: Rgba,
    pub selection: Rgba,
    pub warn: Rgba,
    pub panel: Rgba,
    pub panel_chosen: Rgba,
    pub frame: Rgba,
    pub side_selected: Rgba,
    pub side_hover: Rgba,
    pub side_tile: Rgba,
    pub card_edge: Rgba,
}

impl Theme {
    pub fn for_appearance(appearance: WindowAppearance) -> Theme {
        Theme::new(matches!(
            appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ))
    }

    pub fn new(dark: bool) -> Theme {
        Theme {
            dark,
            chrome: CHROME.pick(dark),
            page: PAGE.pick(dark),
            rule: RULE.pick(dark),
            ink: INK.pick(dark),
            ink_dim: INK_DIM.pick(dark),
            tab_hover: TAB_HOVER.pick(dark),
            tab_selected: TAB_SELECTED.pick(dark),
            tile: TILE.pick(dark),
            field: FIELD.pick(dark),
            accent: ACCENT.pick(dark),
            selection: SELECTION.pick(dark),
            warn: WARN.pick(dark),
            panel: PANEL.pick(dark),
            panel_chosen: PANEL_CHOSEN.pick(dark),
            frame: FRAME.pick(dark),
            side_selected: SIDE_SELECTED.pick(dark),
            side_hover: SIDE_HOVER.pick(dark),
            side_tile: SIDE_TILE.pick(dark),
            card_edge: CARD_EDGE.pick(dark),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_appearance_has_its_own_colours() {
        let light = Theme::for_appearance(WindowAppearance::Light);
        let dark = Theme::for_appearance(WindowAppearance::Dark);
        assert!(!light.dark && dark.dark);
        assert_eq!(Theme::for_appearance(WindowAppearance::VibrantDark), dark);
        assert_eq!(Theme::for_appearance(WindowAppearance::VibrantLight), light);
        for pair in [
            CHROME,
            PAGE,
            RULE,
            INK,
            INK_DIM,
            TAB_HOVER,
            TAB_SELECTED,
            TILE,
            FIELD,
            ACCENT,
            SELECTION,
            WARN,
            PANEL,
            PANEL_CHOSEN,
            FRAME,
            SIDE_SELECTED,
            SIDE_HOVER,
            SIDE_TILE,
            CARD_EDGE,
        ] {
            assert_ne!(pair.light, pair.dark, "{pair:?}");
        }
    }

    /// The card must read as a card: the frame around it is not the page's own colour, in either
    /// appearance, and the sidebar's greys are steps away from the frame they lie on.
    #[test]
    fn the_frame_is_not_the_page() {
        assert_ne!(FRAME.light, PAGE.light);
        assert_ne!(FRAME.dark, PAGE.dark);
        for dark in [false, true] {
            let theme = Theme::new(dark);
            assert_ne!(theme.frame, theme.page, "dark {dark}");
            for grey in [theme.side_selected, theme.side_hover, theme.side_tile] {
                assert_ne!(grey, theme.frame, "dark {dark}");
            }
            // The edge is a veil over the frame, not a solid line.
            assert!(theme.card_edge.a > 0. && theme.card_edge.a < 0.2);
        }
    }
}
