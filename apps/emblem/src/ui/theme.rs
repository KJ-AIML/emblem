//! The colours of the window: one light/dark pair per colour, chosen by the system appearance
//! (`Window::appearance`, which follows System Settings and redraws when it changes).

use emblem_blueprint::{TabsPosition, TintStrength, WindowStyle};
use emblem_domain::BrowserState;
use gpui::{BoxShadow, Hsla, Rgba, WindowAppearance, hsla, px, rgba};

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

/// The last accent index (`emblem_domain::spaces::SPACE_ACCENT_NAMES` has 8).
const MAX_ACCENT: u8 = 7;

/// The window's background behind the tab row and the field.
pub const CHROME: Pair = Pair::new(0xf2f2f4ff, 0x232326ff);
/// The page slot before a page has drawn.
pub const PAGE: Pair = Pair::new(0xffffffff, 0x1b1b1dff);
/// Lines between the parts.
pub const RULE: Pair = Pair::new(0xd9d9deff, 0x3a3a3fff);
/// Strong text: titles, the registrable domain.
pub const INK: Pair = Pair::new(0x1d1d1fff, 0xf2f2f4ff);
/// Weak text: the subdomain, placeholders, a sleeping tab, hints, tile labels. Small text (11 to 13
/// pt), so the light one is held to 4.5:1 on every light ground (it was #8a8a90, 3.0:1 on the frame
/// and 2.8:1 on a hovered row: P6 review L1; `the_light_muted_ink_is_aa_on_every_light_ground`).
pub const INK_DIM: Pair = Pair::new(0x65656bff, 0x8e8e94ff);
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
/// "This needs you": an agent asks (the asking pill). Red (`WARN`) is for what is wrong.
pub const ATTENTION: Pair = Pair::new(0x8a5000ff, 0xffb454ff);
/// The ground of a filled button, and the words on it.
pub const ACCENT_FILL: Pair = Pair::new(0x0a64d8ff, 0x1f6fe0ff);
pub const ON_ACCENT_FILL: Pair = Pair::new(0xffffffff, 0xffffffff);
/// The suggestions panel.
pub const PANEL: Pair = Pair::new(0xffffffff, 0x2c2c30ff);
/// The chosen suggestion.
pub const PANEL_CHOSEN: Pair = Pair::new(0xe8f0fcff, 0x33415aff);

// The page as a card on a frame, with the tabs down the side (P3c). The frame's grey is Search's
// `Palette.NS` (`frame` 0.955/0.075 as a 0 to 1 grey, light/dark), rounded to 8 bits. The sidebar's
// selected, hover and tile greys of P3c are gone: the sidebar's pills are veils of the ink
// (`tab_row::tints`), which follow a space's tint.

/// Around the page's card, behind the sidebar and the toolbar: a touch off the page's own colour,
/// so the card reads as one.
pub const FRAME: Pair = Pair::new(0xf4f4f4ff, 0x131313ff);
/// The card's edge: the primary colour (black, white) at 8 % (Search `CardEdge.edge`), a veil that
/// the frame shows through. A [decided-by-agent] choice: Search strokes it over the page; a web view
/// covers anything GPUI paints inside the card, so the edge is a one-point ring around the page,
/// painted by GPUI from this pair on every frame (`window::card_overlay`): an appearance change
/// needs no layer colour.
pub const CARD_EDGE: Pair = Pair::new(0x00000014, 0xffffff14);

/// The new-tab page's search card (P6 tuning): one neutral grey on every space's tint, as the
/// reference's card is (#2d2d2d on its maroon and on its teal), not a veil of the ink that would
/// follow the tint. #2f2f2f in the dark appearance, a light neutral grey in the light one. The one
/// hard-coded grey of the page: `neutral_card` reads it, `the_neutral_card_is_readable_...` tests it.
pub const NEUTRAL_CARD: Pair = Pair::new(0xf2f2f2ff, 0x2f2f2fff);

/// The search card's ground for an appearance (`NEUTRAL_CARD`).
pub fn neutral_card(dark: bool) -> Hsla {
    NEUTRAL_CARD.pick(dark).into()
}

/// The colours of the window's frame for one space's accent (P6): the sidebar's two gradient stops,
/// the page's card, the card's edge and the hairlines under the toolbar and between the parts. One
/// place decides them (`frame_colours`); the views read them from here and mix nothing themselves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameColours {
    /// The top of the sidebar's vertical gradient.
    pub sidebar_top: Hsla,
    /// The bottom of the sidebar's vertical gradient.
    pub sidebar_bottom: Hsla,
    /// Where the gradient has reached the bottom's colour, as a part of the window's height: 1 but
    /// for `WindowStyle::Space`, whose light has faded before the foot (`SPACE_FADE`).
    pub fade: f32,
    /// The page's card (what shows before a page has drawn, and behind an internal page).
    pub card: Hsla,
    /// The card's edge: a veil over the frame.
    pub card_edge: Hsla,
    /// The thin lines under the toolbar and between the parts.
    pub hairline: Hsla,
}

/// The three tones a tint changes, in one appearance, as `0xRRGGBB`: the top and the bottom of the
/// sidebar's gradient and the page's card.
#[derive(Debug, Clone, Copy)]
struct Tint {
    top: u32,
    bottom: u32,
    card: u32,
}

impl Tint {
    const fn new(top: u32, bottom: u32, card: u32) -> Tint {
        Tint { top, bottom, card }
    }
}

/// The tints of accents 1 to 7 (Maroon, Orange, Olive, Green, Teal, Blue, Violet) in a dark
/// appearance: the neutral frame (`FRAME` 0x131313 on the sidebar, `PAGE` on the card) with the
/// accent's hue worked in until the frame reads as that colour and no more, the sidebar a step lighter
/// at the bottom than at the top as in the owner's references. Maroon and Teal are the two screenshots
/// of 2026-11-20 ("AI": sidebar about #2b1d1d to #3b2d2d, card about #232020; "KJSC": #151818 to
/// #1b1f1f, card #161919; the pixels of the first read #332121 to #393232 and #221919 to #252121, and
/// this is in the middle of both). The other five are the same family of restraint, between the two
/// in how much they show: HSL saturation 0.18 at the top, 0.14 at the bottom, 0.10 on the card,
/// lightness 0.12, 0.16, 0.10. The muted ink (`INK_DIM`, 4.0:1 on the lightest) and the primary ink
/// are tested on every stop (`text_stays_readable_on_every_accent_in_both_appearances`).
const DARK_TINTS: [Tint; 7] = [
    Tint::new(0x2e1f1f, 0x3a2d2d, 0x231c1c), // Maroon
    Tint::new(0x241e19, 0x302924, 0x1c1917), // Orange
    Tint::new(0x232419, 0x2f3024, 0x1c1c17), // Olive
    Tint::new(0x19241d, 0x243028, 0x171c19), // Green
    Tint::new(0x151818, 0x1b1f1f, 0x161919), // Teal
    Tint::new(0x191e24, 0x242930, 0x17191c), // Blue
    Tint::new(0x1e1924, 0x2a2430, 0x19171c), // Violet
];

/// The same in a light appearance: a whisper (the owner's ruling kept the tints as they were when the
/// muted ink was darkened to 4.5:1, P6 review L1; they could now be stronger: a tint may not take the
/// frame's luminance below about 0.80, where the muted ink would fall under 4.5:1 on it). Lightness
/// 0.953 at the top, 0.968 at the bottom and 0.992 on the card; the saturation is the most each hue
/// allowed within the old floor (0.29 for Violet, 0.37 for Maroon, 0.42 for the rest).
const LIGHT_TINTS: [Tint; 7] = [
    Tint::new(0xf7efef, 0xfaf4f4, 0xfefcfc), // Maroon
    Tint::new(0xf8f2ee, 0xfaf6f3, 0xfefdfc), // Orange
    Tint::new(0xf7f8ee, 0xfafaf3, 0xfefefc), // Olive
    Tint::new(0xeef8f1, 0xf3faf6, 0xfcfefd), // Green
    Tint::new(0xeef8f8, 0xf3fafa, 0xfcfefe), // Teal
    Tint::new(0xeef2f8, 0xf3f6fa, 0xfcfdfe), // Blue
    Tint::new(0xf3f0f6, 0xf7f4f9, 0xfdfcfe), // Violet
];

/// How the window is drawn (Settings > Appearance): what `frame_colours` and the chrome's views read
/// beside the accent. `finish_of` reads it from the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Finish {
    pub style: WindowStyle,
    pub strength: TintStrength,
}

impl Finish {
    /// The look Emblem has had: flat.
    pub const CLASSIC: Finish = Finish {
        style: WindowStyle::Classic,
        strength: TintStrength::Medium,
    };

    /// Are the page's card and the selected tab raised by a shadow?
    pub fn raised(self) -> bool {
        self.style != WindowStyle::Classic
    }

    /// Does the Space's colour light the frame? Slate (accent 0, and Spaces off) has none to give.
    pub fn lit(self, accent: u8) -> bool {
        self.style == WindowStyle::Space && accent != 0
    }
}

/// The finish the window is drawn in: the person's, but only with the tabs down the side. The Top
/// window has no card and no pills, and stays as it is.
pub fn finish_of(state: &BrowserState) -> Finish {
    if state.settings.tabs_position == TabsPosition::Left {
        Finish {
            style: state.settings.window_style,
            strength: state.settings.tint_strength,
        }
    } else {
        Finish::CLASSIC
    }
}

/// One tone of a lit frame: its HSL saturation and its WCAG relative luminance. The hue is the
/// accent's swatch's. The luminance is given, not the lightness, so that a Space is as readable in
/// Olive as in Blue: at one lightness the two are far apart.
#[derive(Debug, Clone, Copy)]
struct Tone {
    saturation: f32,
    luminance: f32,
}

impl Tone {
    const fn new(saturation: f32, luminance: f32) -> Tone {
        Tone {
            saturation,
            luminance,
        }
    }

    /// The opaque colour of this tone in `hue` (degrees).
    fn at(self, hue: f32) -> Hsla {
        let (mut low, mut high) = (0., 1.);
        for _ in 0..14 {
            let middle = (low + high) * 0.5;
            if luminance_of(hsla(hue / 360., self.saturation, middle, 1.)) < self.luminance {
                low = middle;
            } else {
                high = middle;
            }
        }
        hsla(hue / 360., self.saturation, (low + high) * 0.5, 1.)
    }
}

/// WCAG relative luminance of an opaque colour.
fn luminance_of(colour: Hsla) -> f32 {
    let rgb = Rgba::from(colour);
    let linear = |c: f32| {
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
}

/// The top of a lit sidebar for each strength, dark and light. Bound by the text on it: the ink on
/// the selected pill (4.5:1) and the muted ink under the pointer (3:1 dark, 4.5:1 light), which the
/// tests hold for every accent.
const fn space_top(strength: TintStrength, dark: bool) -> Tone {
    match (strength, dark) {
        (TintStrength::Subtle, true) => Tone::new(0.28, 0.026),
        (TintStrength::Medium, true) => Tone::new(0.36, 0.045),
        (TintStrength::Strong, true) => Tone::new(0.44, 0.066),
        (TintStrength::Subtle, false) => Tone::new(0.34, 0.84),
        (TintStrength::Medium, false) => Tone::new(0.42, 0.75),
        (TintStrength::Strong, false) => Tone::new(0.50, 0.665),
    }
}

/// The foot of a lit sidebar and the page's card in it: the same for every strength, about as
/// quiet as the plain tints.
const SPACE_BOTTOM: (Tone, Tone) = (Tone::new(0.28, 0.87), Tone::new(0.17, 0.0145));
const SPACE_CARD: (Tone, Tone) = (Tone::new(0.40, 0.975), Tone::new(0.13, 0.0098));

/// Where the light of a lit sidebar has faded out, down the window's height.
const SPACE_FADE: f32 = 0.7;

/// The muted ink on a lit frame: a step stronger than `INK_DIM`, which was chosen for a frame
/// that is nearly grey.
const SPACE_INK_DIM: Pair = Pair::new(0x505056ff, 0xb2b2b9ff);

/// The luminance `lit_accent` keeps to: at least this in the dark, at most this in the light.
const LIT_ACCENT_LEAST: f32 = 0.18;
const LIT_ACCENT_MOST: f32 = 0.25;

/// The hairline of a raised window, as `HAIRLINE_DARK` and `HAIRLINE_LIGHT`: the shadow already
/// sets the card off, so the line in it is quieter.
const SOFT_HAIRLINE_DARK: f32 = 0.075;
const SOFT_HAIRLINE_LIGHT: f32 = 0.08;

/// How far from the card towards white (dark) or black (light) the hairline of a tinted frame lies:
/// 13 % takes the neutral dark card (`PAGE`) to about the neutral rule (`RULE`), 15 % the light one.
const HAIRLINE_DARK: f32 = 0.13;
const HAIRLINE_LIGHT: f32 = 0.15;

/// An opaque colour from `0xRRGGBB`.
fn opaque(rgb: u32) -> Rgba {
    rgba((rgb << 8) | 0xff)
}

/// `from` moved `by` (0 to 1) of the way to `to`, opaque.
fn mixed(from: Rgba, to: Rgba, by: f32) -> Rgba {
    Rgba {
        r: from.r + (to.r - from.r) * by,
        g: from.g + (to.g - from.g) * by,
        b: from.b + (to.b - from.b) * by,
        a: 1.,
    }
}

/// The frame's colours for the space with this `accent` (0 to 7, `Space::accent`; one above 7 is 7's)
/// in a light or a dark appearance, for a window drawn in `finish`.
///
/// `Classic`: accent 0 (Slate, the home space's) is exactly the neutral frame of P3c: `FRAME` on both
/// gradient stops, `PAGE`, `CARD_EDGE`, `RULE`. The others are tinted (`DARK_TINTS`, `LIGHT_TINTS`): a
/// sidebar whose gradient goes lighter downwards, a card, and a hairline a step off the card; the
/// card's edge stays the neutral veil, which lies on any tint. `Soft` is the same with a quieter
/// hairline. `Space` lights a tinted frame from the top (`space_top`) down to `SPACE_BOTTOM`; accent 0
/// has no colour and is as in `Soft`.
pub fn frame_colours(accent: u8, dark: bool, finish: Finish) -> FrameColours {
    let accent = accent.min(MAX_ACCENT);
    let plain = classic_frame(accent, dark);
    if !finish.raised() {
        return plain;
    }
    let frame = if finish.lit(accent) {
        let (hue, _, _) = swatch_hsl(accent);
        let pick = |(light, dark_tone): (Tone, Tone)| if dark { dark_tone } else { light };
        FrameColours {
            sidebar_top: space_top(finish.strength, dark).at(hue),
            sidebar_bottom: pick(SPACE_BOTTOM).at(hue),
            fade: SPACE_FADE,
            card: pick(SPACE_CARD).at(hue),
            ..plain
        }
    } else {
        plain
    };
    let (pole, by) = if dark {
        (rgba(0xffffffff), SOFT_HAIRLINE_DARK)
    } else {
        (rgba(0x000000ff), SOFT_HAIRLINE_LIGHT)
    };
    FrameColours {
        hairline: mixed(frame.card.into(), pole, by).into(),
        ..frame
    }
}

/// The frame of `WindowStyle::Classic` (see `frame_colours`).
fn classic_frame(accent: u8, dark: bool) -> FrameColours {
    let tints = if dark { &DARK_TINTS } else { &LIGHT_TINTS };
    let Some(tint) = usize::from(accent)
        .checked_sub(1)
        .and_then(|at| tints.get(at))
    else {
        return FrameColours {
            sidebar_top: FRAME.pick(dark).into(),
            sidebar_bottom: FRAME.pick(dark).into(),
            fade: 1.,
            card: PAGE.pick(dark).into(),
            card_edge: CARD_EDGE.pick(dark).into(),
            hairline: RULE.pick(dark).into(),
        };
    };
    let card = opaque(tint.card);
    let (pole, by) = if dark {
        (rgba(0xffffffff), HAIRLINE_DARK)
    } else {
        (rgba(0x000000ff), HAIRLINE_LIGHT)
    };
    FrameColours {
        sidebar_top: opaque(tint.top).into(),
        sidebar_bottom: opaque(tint.bottom).into(),
        fade: 1.,
        card: card.into(),
        card_edge: CARD_EDGE.pick(dark).into(),
        hairline: mixed(card, pole, by).into(),
    }
}

/// The shadow the page's card throws on the frame: none in `Classic`. A near one that draws the
/// edge and a wide one that lifts it. It falls outside the card's box, on the frame that GPUI
/// paints, so the web view (which lies inside the box) cannot cover it.
pub fn card_shadows(finish: Finish, dark: bool) -> Vec<BoxShadow> {
    if !finish.raised() {
        return Vec::new();
    }
    let (near, wide) = if dark { (0.34, 0.30) } else { (0.07, 0.10) };
    vec![
        BoxShadow::new(px(0.), px(1.), hsla(0., 0., 0., near)).blur_radius(px(1.5)),
        BoxShadow::new(px(0.), px(4.), hsla(0., 0., 0., wide)).blur_radius(px(11.)),
    ]
}

/// The frame's colour in the card's two bottom corners, which the window paints over the page
/// (`window::card_overlay`): the foot of the gradient, under the card's shadow where it has one. At
/// its edge a blurred shadow is half as strong as in its middle.
pub fn corner_colour(colours: &FrameColours, finish: Finish, dark: bool) -> Hsla {
    card_shadows(finish, dark)
        .iter()
        .fold(colours.sidebar_bottom, |under, shadow| {
            let shade = Rgba::from(shadow.color);
            mixed(under.into(), Rgba { a: 1., ..shade }, shade.a * 0.5).into()
        })
}

/// The shadow of the selected tab's pill: none in `Classic`. GPUI paints a shadow under the whole
/// box, and the dark pill is a veil that shows it, so the dark one is faint.
pub fn pill_shadows(finish: Finish, dark: bool) -> Vec<BoxShadow> {
    if !finish.raised() {
        return Vec::new();
    }
    let ink = if dark { 0.16 } else { 0.10 };
    vec![BoxShadow::new(px(0.), px(1.5), hsla(0., 0., 0., ink)).blur_radius(px(3.))]
}

/// A colour `t` (0 to 1) of the way from `from` to `to`, channel by channel in sRGB (alpha too).
fn lerp_colour(from: Hsla, to: Hsla, t: f32) -> Hsla {
    // The ends are the colours themselves, not their trip through RGB and back.
    if t <= 0. {
        return from;
    }
    if t >= 1. {
        return to;
    }
    let (a, b) = (Rgba::from(from), Rgba::from(to));
    let at = |x: f32, y: f32| x + (y - x) * t;
    Rgba {
        r: at(a.r, b.r),
        g: at(a.g, b.g),
        b: at(a.b, b.b),
        a: at(a.a, b.a),
    }
    .into()
}

/// The frame's colours `t` (0 to 1) of the way from those of accent `from` to those of accent `to`:
/// what the window draws while the sidebar changes Space (`space_motion`). `0` is exactly
/// `frame_colours(from)` and `1` exactly `frame_colours(to)`.
pub fn blend_frame_colours(from: u8, to: u8, t: f32, dark: bool, finish: Finish) -> FrameColours {
    let (a, b) = (
        frame_colours(from, dark, finish),
        frame_colours(to, dark, finish),
    );
    let t = t.clamp(0., 1.);
    FrameColours {
        sidebar_top: lerp_colour(a.sidebar_top, b.sidebar_top, t),
        sidebar_bottom: lerp_colour(a.sidebar_bottom, b.sidebar_bottom, t),
        fade: if t <= 0. {
            a.fade
        } else if t >= 1. {
            b.fade
        } else {
            a.fade + (b.fade - a.fade) * t
        },
        card: lerp_colour(a.card, b.card, t),
        card_edge: lerp_colour(a.card_edge, b.card_edge, t),
        hairline: lerp_colour(a.hairline, b.hairline, t),
    }
}

/// The accent of the space the person is in, for `frame_colours`: the current space's, or 0 (the
/// neutral look) while the `spaces` flag is off, when there is one implicit space and a stored tint
/// must not show (R6).
pub fn current_accent(state: &BrowserState) -> u8 {
    if state.settings.flags.spaces {
        state.spaces.current_space().accent
    } else {
        0
    }
}

/// The theme of the window's own chrome: the sidebar, the toolbar, the address pill, the foot and the
/// Settings page. The appearance's, with the person's finish; on a lit frame also a stronger muted ink
/// and the Space's colour as the accent (a switch that is on, the line of a loading page, a focus
/// ring).
pub fn chrome_theme(appearance: WindowAppearance, state: &BrowserState) -> Theme {
    let dark = Theme::for_appearance(appearance).dark;
    finished_theme(dark, finish_of(state), current_accent(state))
}

/// `chrome_theme`, from what it reads.
fn finished_theme(dark: bool, finish: Finish, accent: u8) -> Theme {
    let theme = Theme {
        finish,
        ..Theme::new(dark)
    };
    if !finish.lit(accent) {
        return theme;
    }
    Theme {
        ink_dim: SPACE_INK_DIM.pick(dark),
        accent: lit_accent(accent, dark).into(),
        ..theme
    }
}

/// The accent of a lit window: the Space's swatch, darkened in the light and lightened in the dark
/// where it would be fainter than 3:1 on the card.
fn lit_accent(accent: u8, dark: bool) -> Hsla {
    let swatch = accent_swatch(accent);
    let (hue, saturation, _) = swatch_hsl(accent);
    let luminance = luminance_of(swatch);
    let held = if dark {
        luminance.max(LIT_ACCENT_LEAST)
    } else {
        luminance.min(LIT_ACCENT_MOST)
    };
    if held == luminance {
        swatch
    } else {
        Tone::new(saturation, held).at(hue)
    }
}

/// The theme for what is drawn ON the page's card in the Left window (P6 review theme L2): the bars
/// inside it (bookmarks, notice, blocked pop-ups) take the space's card as their ground and its
/// hairline as their line, so the tint does not stop at the toolbar. (The internal pages paint no
/// ground of their own: the page slot's, the card, shows.) The Top window has no card and keeps the
/// neutral greys.
pub fn card_theme(appearance: WindowAppearance, state: &BrowserState) -> Theme {
    let theme = chrome_theme(appearance, state);
    if state.settings.tabs_position != TabsPosition::Left {
        return theme;
    }
    let frame = frame_colours(current_accent(state), theme.dark, theme.finish);
    Theme {
        bar: frame.card.into(),
        rule: frame.hairline.into(),
        ..theme
    }
}

/// The hue, saturation and lightness (hue in degrees) of each accent's swatch, for the row of
/// eight in the space cards. Light enough to stand out from a dark card and dark enough to stand
/// out from a white one (3:1 against `PANEL` in both). Slate is the neutral look; the names are
/// `emblem_domain::spaces::SPACE_ACCENT_NAMES`.
const SWATCHES: [(f32, f32, f32); 8] = [
    (215., 0.14, 0.50), // Slate
    (350., 0.60, 0.54), // Maroon
    (26., 0.92, 0.48),  // Orange
    (66., 0.60, 0.34),  // Olive
    (140., 0.55, 0.38), // Green
    (186., 0.62, 0.36), // Teal
    (214., 0.82, 0.52), // Blue
    (268., 0.62, 0.64), // Violet
];

/// The hue (degrees), saturation and lightness of `accent`'s swatch.
fn swatch_hsl(accent: u8) -> (f32, f32, f32) {
    SWATCHES[usize::from(accent).min(SWATCHES.len() - 1)]
}

/// The knob of a switch: white, on or off, in both appearances.
pub fn switch_knob() -> Hsla {
    hsla(0., 0., 1., 1.)
}

/// The colour a space's swatch is drawn in, for `accent` 0 to 7 (one above 7 is 7's). Opaque, and
/// the same in a light and a dark appearance.
pub fn accent_swatch(accent: u8) -> Hsla {
    let (hue, saturation, lightness) = swatch_hsl(accent);
    hsla(hue / 360., saturation, lightness, 1.)
}

/// The colours for one appearance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub dark: bool,
    /// How the chrome is drawn. `Classic` but in `chrome_theme` and `card_theme`: a card, a menu or
    /// a prompt over the window is not restyled.
    pub finish: Finish,
    pub chrome: Rgba,
    /// The ground of a bar inside the page's card: the bookmarks bar, the notice and the pop-up
    /// bar. The neutral chrome here; `card_theme` makes it the space's card in the Left window.
    pub bar: Rgba,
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
    pub attention: Rgba,
    pub accent_fill: Rgba,
    pub on_accent_fill: Rgba,
    pub panel: Rgba,
    pub panel_chosen: Rgba,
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
            finish: Finish::CLASSIC,
            chrome: CHROME.pick(dark),
            bar: CHROME.pick(dark),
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
            attention: ATTENTION.pick(dark),
            accent_fill: ACCENT_FILL.pick(dark),
            on_accent_fill: ON_ACCENT_FILL.pick(dark),
            panel: PANEL.pick(dark),
            panel_chosen: PANEL_CHOSEN.pick(dark),
        }
    }
}

/// The contrast maths the tests of the views share (WCAG 2.x): the relative luminance of an
/// opaque colour, the ratio of two, and one translucent colour laid over another (as GPUI blends
/// it, channel by channel in sRGB).
#[cfg(test)]
pub(super) mod measure {
    use gpui::{Hsla, Rgba};

    /// WCAG relative luminance of an opaque colour.
    pub fn luminance(colour: Hsla) -> f32 {
        super::luminance_of(colour)
    }

    /// The contrast ratio of two opaque colours, 1 to 21.
    pub fn contrast(a: Hsla, b: Hsla) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Every way to draw the window: each style at each strength.
    pub fn finishes() -> Vec<super::Finish> {
        let mut all = Vec::new();
        for style in super::WindowStyle::ALL {
            for strength in super::TintStrength::ALL {
                all.push(super::Finish { style, strength });
            }
        }
        all
    }

    /// The chrome's theme of a Space with `accent` in `finish`.
    pub fn chrome(dark: bool, finish: super::Finish, accent: u8) -> super::Theme {
        super::finished_theme(dark, finish, accent)
    }

    /// `veil` (its own alpha) laid over the opaque `base`: opaque.
    pub fn over(veil: Hsla, base: Hsla) -> Hsla {
        let (v, b) = (Rgba::from(veil), Rgba::from(base));
        let mix = |top: f32, under: f32| top * v.a + under * (1. - v.a);
        Rgba {
            r: mix(v.r, b.r),
            g: mix(v.g, b.g),
            b: mix(v.b, b.b),
            a: 1.,
        }
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The asking pill's words are readable on the panel, and its filled button's on the fill.
    #[test]
    fn the_asking_pill_is_aa_in_both_appearances() {
        for dark in [false, true] {
            let t = Theme::new(dark);
            for (ink, ground) in [
                (t.on_accent_fill, t.accent_fill),
                (t.attention, t.panel),
                (t.warn, t.panel),
                (t.ink_dim, t.panel),
            ] {
                let ratio = measure::contrast(ink.into(), ground.into());
                assert!(ratio >= 4.2, "dark {dark}: {ratio}");
            }
        }
    }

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
            CARD_EDGE,
        ] {
            assert_ne!(pair.light, pair.dark, "{pair:?}");
        }
    }

    /// Between two Spaces the frame is a straight mix of their colours: the ends are the Spaces' own
    /// colours exactly (so the animation lands where the plain window is), the middle is between.
    #[test]
    fn the_blend_of_two_spaces_colours_starts_and_ends_on_their_own() {
        for dark in [false, true] {
            for (from, to) in [(0u8, 6u8), (3, 5), (7, 0)] {
                assert_eq!(
                    blend_frame_colours(from, to, 0., dark, Finish::CLASSIC),
                    frame_colours(from, dark, Finish::CLASSIC)
                );
                assert_eq!(
                    blend_frame_colours(from, to, 1., dark, Finish::CLASSIC),
                    frame_colours(to, dark, Finish::CLASSIC)
                );
                // Out of range is held at the ends.
                assert_eq!(
                    blend_frame_colours(from, to, -4., dark, Finish::CLASSIC),
                    frame_colours(from, dark, Finish::CLASSIC)
                );
                assert_eq!(
                    blend_frame_colours(from, to, 9., dark, Finish::CLASSIC),
                    frame_colours(to, dark, Finish::CLASSIC)
                );
                let (a, b) = (
                    frame_colours(from, dark, Finish::CLASSIC),
                    frame_colours(to, dark, Finish::CLASSIC),
                );
                let mid = blend_frame_colours(from, to, 0.5, dark, Finish::CLASSIC);
                let (ra, rb, rm) = (
                    Rgba::from(a.sidebar_top),
                    Rgba::from(b.sidebar_top),
                    Rgba::from(mid.sidebar_top),
                );
                for (x, y, m) in [(ra.r, rb.r, rm.r), (ra.g, rb.g, rm.g), (ra.b, rb.b, rm.b)] {
                    assert!((m - (x + y) / 2.).abs() < 1e-3, "{from} to {to}");
                }
            }
        }
    }

    /// The card must read as a card: the frame around it is not the page's own colour, in either
    /// appearance, and its edge is a veil over the frame, not a solid line.
    #[test]
    fn the_frame_is_not_the_page() {
        assert_ne!(FRAME.light, PAGE.light);
        assert_ne!(FRAME.dark, PAGE.dark);
        for dark in [false, true] {
            // The edge is a veil over the frame, not a solid line.
            let edge = CARD_EDGE.pick(dark);
            assert!(edge.a > 0. && edge.a < 0.2);
        }
    }

    fn neutral(dark: bool) -> FrameColours {
        FrameColours {
            sidebar_top: FRAME.pick(dark).into(),
            sidebar_bottom: FRAME.pick(dark).into(),
            fade: 1.,
            card: PAGE.pick(dark).into(),
            card_edge: CARD_EDGE.pick(dark).into(),
            hairline: RULE.pick(dark).into(),
        }
    }

    /// Accent 0 (Slate, the home space's) is today's neutral frame in either appearance, to the last
    /// bit: a profile that never tints a space looks as it did before P6.
    #[test]
    fn accent_zero_is_exactly_the_neutral_frame_of_today() {
        for dark in [false, true] {
            assert_eq!(
                frame_colours(0, dark, Finish::CLASSIC),
                neutral(dark),
                "dark {dark}"
            );
        }
        // The two appearances differ (the colours are picked, not fixed).
        assert_ne!(
            frame_colours(0, false, Finish::CLASSIC),
            frame_colours(0, true, Finish::CLASSIC)
        );
    }

    /// An accent past the last is the last's, as for the swatches and as a stored space is clamped.
    #[test]
    fn an_accent_past_the_last_is_the_last() {
        for dark in [false, true] {
            assert_eq!(
                frame_colours(8, dark, Finish::CLASSIC),
                frame_colours(7, dark, Finish::CLASSIC)
            );
            assert_eq!(
                frame_colours(u8::MAX, dark, Finish::CLASSIC),
                frame_colours(7, dark, Finish::CLASSIC)
            );
        }
    }

    /// The channels of an opaque colour on the 0 to 255 scale, rounded to a whole step.
    fn rgb8(colour: Hsla) -> [f32; 3] {
        let rgb = Rgba::from(colour);
        [rgb.r, rgb.g, rgb.b].map(|c| (c * 255.0).round())
    }

    /// The hue (degrees), HSL saturation and HSL lightness of an opaque colour.
    fn hsl_of(colour: Hsla) -> (f32, f32, f32) {
        let c = rgb8(colour).map(|v| v / 255.0);
        let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        let (l, d) = ((max + min) / 2.0, max - min);
        if d < 1e-6 {
            return (0.0, 0.0, l);
        }
        let s = d / (1.0 - (2.0 * l - 1.0).abs());
        let h = if max == c[0] {
            ((c[1] - c[2]) / d).rem_euclid(6.0)
        } else if max == c[1] {
            (c[2] - c[0]) / d + 2.0
        } else {
            (c[0] - c[1]) / d + 4.0
        };
        (h * 60.0, s, l)
    }

    /// How far apart two hues are on the colour wheel, in degrees (0 to 180).
    fn hue_gap(a: f32, b: f32) -> f32 {
        let d = (a - b).abs() % 360.0;
        d.min(360.0 - d)
    }

    fn stops(colours: FrameColours) -> [Hsla; 3] {
        [colours.sidebar_top, colours.sidebar_bottom, colours.card]
    }

    /// Accents 1 to 7 have a frame of their own in each appearance: none of the three tones is the
    /// neutral's, no two accents share one, and the sidebar gets lighter downwards (the references'
    /// gradient, a quad with two stops) while accent 0's stays flat.
    #[test]
    fn each_tinted_accent_has_its_own_frame_and_a_gradient_that_lightens_downwards() {
        for dark in [false, true] {
            let flat = frame_colours(0, dark, Finish::CLASSIC);
            assert_eq!(flat.sidebar_top, flat.sidebar_bottom, "Slate is flat");
            for accent in 1..=7 {
                let colours = frame_colours(accent, dark, Finish::CLASSIC);
                for (tone, neutral) in stops(colours).into_iter().zip(stops(flat)) {
                    assert_ne!(tone, neutral, "accent {accent}, dark {dark}");
                }
                assert!(
                    luminance(colours.sidebar_bottom) > luminance(colours.sidebar_top),
                    "accent {accent}, dark {dark}: the bottom is lighter than the top"
                );
                for other in accent + 1..=7 {
                    let theirs = frame_colours(other, dark, Finish::CLASSIC);
                    for (mine, their) in stops(colours).into_iter().zip(stops(theirs)) {
                        assert_ne!(mine, their, "accents {accent} and {other}, dark {dark}");
                    }
                }
                // The tones are opaque; the edge is the neutral veil, the hairline a line.
                for tone in stops(colours) {
                    assert!((tone.a - 1.).abs() < f32::EPSILON);
                }
                assert_eq!(
                    colours.card_edge, flat.card_edge,
                    "the veil lies on any tint"
                );
                assert_ne!(colours.hairline, colours.card);
            }
        }
    }

    /// The hairline is a step off the card away from the page's own tone: lighter on a dark card,
    /// darker on a light one, as the neutral rule is.
    #[test]
    fn the_hairline_is_a_step_off_the_card_in_the_direction_the_neutral_one_is() {
        for dark in [false, true] {
            for accent in 0..=7 {
                let colours = frame_colours(accent, dark, Finish::CLASSIC);
                let lighter = luminance(colours.hairline) > luminance(colours.card);
                assert_eq!(lighter, dark, "accent {accent}, dark {dark}");
            }
        }
    }

    /// Within `by` steps of `want` (red, green, blue) on every channel.
    fn near(colour: Hsla, want: [u8; 3], by: f32) -> bool {
        rgb8(colour)
            .into_iter()
            .zip(want)
            .all(|(got, want)| (got - f32::from(want)).abs() <= by)
    }

    /// The two references of the owner (2026-11-20), dark: "AI" is a deep maroon, sidebar about
    /// #2b1d1d at the top to #3b2d2d at the bottom and the card about #232020; "KJSC" a near-black
    /// teal-grey, sidebar #151818 to #1b1f1f, card #161919. The pixels of the first screenshot read
    /// #332121 to #393232 for the sidebar and #221919 to #252121 for the card, so these are a little
    /// either side of both.
    #[test]
    fn maroon_and_teal_read_as_the_two_references_in_dark_mode() {
        let maroon = frame_colours(1, true, Finish::CLASSIC);
        assert!(
            near(maroon.sidebar_top, [0x2b, 0x1d, 0x1d], 8.0),
            "{:?}",
            rgb8(maroon.sidebar_top)
        );
        assert!(
            near(maroon.sidebar_bottom, [0x3b, 0x2d, 0x2d], 8.0),
            "{:?}",
            rgb8(maroon.sidebar_bottom)
        );
        assert!(
            near(maroon.card, [0x23, 0x20, 0x20], 8.0),
            "{:?}",
            rgb8(maroon.card)
        );
        let teal = frame_colours(5, true, Finish::CLASSIC);
        assert!(
            near(teal.sidebar_top, [0x15, 0x18, 0x18], 3.0),
            "{:?}",
            rgb8(teal.sidebar_top)
        );
        assert!(
            near(teal.sidebar_bottom, [0x1b, 0x1f, 0x1f], 3.0),
            "{:?}",
            rgb8(teal.sidebar_bottom)
        );
        assert!(
            near(teal.card, [0x16, 0x19, 0x19], 3.0),
            "{:?}",
            rgb8(teal.card)
        );
        // And the names say what they are: 1 is Maroon and 5 is Teal.
        assert_eq!(emblem_domain::spaces::SPACE_ACCENT_NAMES[1], "Maroon");
        assert_eq!(emblem_domain::spaces::SPACE_ACCENT_NAMES[5], "Teal");
    }

    /// The hue each tint belongs to, by accent (degrees; Slate has none). A tint is restrained: a few
    /// steps off grey in dark mode (HSL saturation at most 0.3, lightness at most 0.25 for the
    /// sidebar and card) and a whisper in light mode (saturation at most 0.6, lightness at least
    /// 0.94), and still a colour: at least three steps of 255 between its channels in dark mode and
    /// five in light (two on the light card, which is the white of a page before it draws).
    #[test]
    fn every_tint_keeps_to_the_hue_of_its_name_and_stays_restrained() {
        const HUES: [(u8, f32); 7] = [
            (1, 0.0),
            (2, 26.0),
            (3, 66.0),
            (4, 140.0),
            (5, 180.0),
            (6, 214.0),
            (7, 268.0),
        ];
        for dark in [false, true] {
            for (accent, hue) in HUES {
                for (at, tone) in stops(frame_colours(accent, dark, Finish::CLASSIC))
                    .into_iter()
                    .enumerate()
                {
                    let is_card = at == 2;
                    let (h, s, l) = hsl_of(tone);
                    let rgb = rgb8(tone);
                    let spread = rgb[0].max(rgb[1]).max(rgb[2]) - rgb[0].min(rgb[1]).min(rgb[2]);
                    let what = format!("accent {accent}, dark {dark}: {rgb:?}");
                    assert!(hue_gap(h, hue) <= 25.0, "{what}: hue {h}");
                    if dark {
                        assert!(s <= 0.3 && l <= 0.25, "{what}: s {s} l {l}");
                        assert!(spread >= 3.0, "{what}: a tint you can see");
                    } else {
                        assert!(s <= 0.6 && l >= 0.94, "{what}: s {s} l {l}");
                        // The light card is the page before it draws: white with a breath of the hue.
                        let least = if is_card { 2.0 } else { 5.0 };
                        assert!(spread >= least, "{what}: a tint you can see");
                    }
                }
            }
        }
    }

    /// The text of the window stays readable on every tint of the frame (Review Focus 4): the
    /// primary ink is at least 4.5:1 and the muted ink at least 3:1 on both stops of the sidebar and
    /// on the card, for all eight accents in both appearances. (Adjust the tint, not this test: a
    /// light tint can only be a whisper because the muted grey is 3.1:1 on the neutral frame.)
    #[test]
    fn text_stays_readable_on_every_accent_in_both_appearances() {
        for dark in [false, true] {
            for (finish, accent) in every_look() {
                let theme = finished_theme(dark, finish, accent);
                let colours = frame_colours(accent, dark, finish);
                for (name, tone) in [
                    ("sidebar top", colours.sidebar_top),
                    ("sidebar bottom", colours.sidebar_bottom),
                    ("card", colours.card),
                ] {
                    let ctx = format!("{finish:?}, accent {accent}, dark {dark}, {name}");
                    let primary = contrast(theme.ink.into(), tone);
                    let muted = contrast(theme.ink_dim.into(), tone);
                    let least = if dark { 3.0 } else { 4.5 };
                    assert!(primary >= 4.5, "{ctx}: primary {primary:.2}");
                    assert!(muted >= least, "{ctx}: muted {muted:.2}");
                }
            }
        }
    }

    use super::measure::{contrast, finishes, luminance};

    /// Each finish with each accent.
    fn every_look() -> Vec<(Finish, u8)> {
        finishes()
            .into_iter()
            .flat_map(|finish| (0..=MAX_ACCENT).map(move |accent| (finish, accent)))
            .collect()
    }

    fn finish(style: WindowStyle, strength: TintStrength) -> Finish {
        Finish { style, strength }
    }

    /// Classic is the window as it was, whatever the strength is set to: the flat frame's own
    /// colours to the foot, no shadow, the corner in the foot's colour, the plain theme.
    #[test]
    fn classic_is_flat_at_every_strength() {
        for dark in [false, true] {
            for strength in TintStrength::ALL {
                let classic = finish(WindowStyle::Classic, strength);
                assert!(card_shadows(classic, dark).is_empty());
                assert!(pill_shadows(classic, dark).is_empty());
                for accent in 0..=MAX_ACCENT {
                    let colours = frame_colours(accent, dark, classic);
                    assert_eq!(colours, classic_frame(accent, dark));
                    assert_eq!(colours.fade, 1.);
                    assert_eq!(
                        corner_colour(&colours, classic, dark),
                        colours.sidebar_bottom
                    );
                    let theme = finished_theme(dark, classic, accent);
                    assert_eq!(
                        Theme {
                            finish: Finish::CLASSIC,
                            ..theme
                        },
                        Theme::new(dark)
                    );
                }
            }
        }
    }

    /// Soft keeps Classic's tints and only softens the line and adds the shadows; a Space with no
    /// colour is drawn as in Soft under Space Light too.
    #[test]
    fn soft_keeps_the_tints_and_slate_stays_neutral_under_space_light() {
        for dark in [false, true] {
            for strength in TintStrength::ALL {
                let soft = finish(WindowStyle::Soft, strength);
                let space = finish(WindowStyle::Space, strength);
                for accent in 0..=MAX_ACCENT {
                    let (plain, raised) = (
                        classic_frame(accent, dark),
                        frame_colours(accent, dark, soft),
                    );
                    assert_ne!(raised.hairline, plain.hairline);
                    assert_eq!(
                        FrameColours {
                            hairline: plain.hairline,
                            ..raised
                        },
                        plain
                    );
                    let line = |c: &FrameColours| contrast(c.hairline, c.card);
                    assert!(
                        line(&raised) < line(&plain),
                        "accent {accent}, dark {dark}: softer"
                    );
                }
                assert_eq!(frame_colours(0, dark, space), frame_colours(0, dark, soft));
                assert_eq!(
                    finished_theme(dark, space, 0).ink_dim,
                    Theme::new(dark).ink_dim
                );
                assert_eq!(card_shadows(soft, dark).len(), 2);
                assert_eq!(pill_shadows(space, dark).len(), 1);
            }
        }
    }

    /// Space Light is lit from the top: the top has more of the colour than the foot (and than the
    /// Classic tint), a stronger strength more than a weaker one; the foot and the card do not
    /// depend on the strength, and every accent has a frame of its own.
    #[test]
    fn space_light_fades_down_and_each_strength_is_a_step_stronger() {
        for dark in [false, true] {
            // How far the top is from the foot, in luminance.
            let depth = |accent: u8, strength: TintStrength| {
                let c = frame_colours(accent, dark, finish(WindowStyle::Space, strength));
                contrast(c.sidebar_top, c.sidebar_bottom)
            };
            for accent in 1..=MAX_ACCENT {
                let [subtle, medium, strong] = TintStrength::ALL.map(|s| depth(accent, s));
                let ctx =
                    format!("accent {accent}, dark {dark}: {subtle:.2} {medium:.2} {strong:.2}");
                assert!(medium > subtle + 0.05 && strong > medium + 0.05, "{ctx}");
                let of = |s| frame_colours(accent, dark, finish(WindowStyle::Space, s));
                let (weak, full) = (of(TintStrength::Subtle), of(TintStrength::Strong));
                assert_eq!(
                    FrameColours {
                        sidebar_top: full.sidebar_top,
                        ..weak
                    },
                    full,
                    "accent {accent}, dark {dark}: only the top differs"
                );
                assert!(full.fade < 1.);
                for other in accent + 1..=MAX_ACCENT {
                    let theirs = frame_colours(
                        other,
                        dark,
                        finish(WindowStyle::Space, TintStrength::Medium),
                    );
                    assert_ne!(of(TintStrength::Medium).sidebar_top, theirs.sidebar_top);
                }
            }
        }
    }

    /// The change of Space blends a lit frame as it does a flat one: from the one's own colours
    /// exactly to the other's, also to and from a Space with no colour, whose light ends elsewhere.
    #[test]
    fn the_blend_of_a_lit_frame_starts_and_ends_on_the_spaces_own() {
        for dark in [false, true] {
            for finish in finishes() {
                for (from, to) in [(0u8, 6u8), (3, 5), (7, 0)] {
                    let (a, b) = (
                        frame_colours(from, dark, finish),
                        frame_colours(to, dark, finish),
                    );
                    assert_eq!(blend_frame_colours(from, to, 0., dark, finish), a);
                    assert_eq!(blend_frame_colours(from, to, 1., dark, finish), b);
                    let mid = blend_frame_colours(from, to, 0.5, dark, finish);
                    assert!((mid.fade - (a.fade + b.fade) * 0.5).abs() < 1e-6);
                }
            }
        }
    }

    /// The accent (a switch that is on, a focus ring, the loading line) is at least 3:1 on the card.
    #[test]
    fn the_accent_shows_on_the_card_in_every_look() {
        for dark in [false, true] {
            for (finish, accent) in every_look() {
                let theme = finished_theme(dark, finish, accent);
                let card = frame_colours(accent, dark, finish).card;
                let ratio = contrast(theme.accent.into(), card);
                assert!(
                    ratio >= 3.,
                    "{finish:?}, accent {accent}, dark {dark}: {ratio:.2}"
                );
            }
        }
    }

    /// The finish is the person's with the tabs on the left, and Classic with them on top (that
    /// window has no card and no pills). With Spaces off nothing is lit.
    #[test]
    fn the_finish_is_the_persons_with_the_tabs_on_the_left_only() {
        let mut state = state_with(true, [6, 0, 0], 1);
        state.settings.window_style = WindowStyle::Space;
        state.settings.tint_strength = TintStrength::Strong;
        state.settings.tabs_position = TabsPosition::Left;
        assert_eq!(
            finish_of(&state),
            finish(WindowStyle::Space, TintStrength::Strong)
        );
        assert!(finish_of(&state).lit(current_accent(&state)));
        state.settings.flags.spaces = false;
        assert!(!finish_of(&state).lit(current_accent(&state)));
        state.settings.flags.spaces = true;
        state.settings.tabs_position = TabsPosition::Top;
        assert_eq!(finish_of(&state), Finish::CLASSIC);
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            assert_eq!(
                chrome_theme(appearance, &state),
                Theme::for_appearance(appearance)
            );
        }
    }

    /// P6 review L1: the muted ink is small text (11 to 13 pt: tile labels, hints, the subdomain, the
    /// "…" of the bar, a menu's status lines), so in the light appearance it is held to the 4.5:1 of
    /// WCAG AA on every ground it is drawn on: the frame (both stops of all eight accents), the card,
    /// the page, the fields, the panel, the strip's greys and the new-tab page's card. (Its darker
    /// value was 3.0:1 on the frame, and under 3:1 on a hovered row.) The dark appearance was
    /// already over 3:1 on the grounds it sits on, which `text_stays_readable_on_every_accent...` holds.
    /// P6 review L8: the neutral sidebar greys (`side_selected`, `side_hover`) were half removed: the
    /// rows and the bar took veils of the ink, but the cards still read the greys, which do not follow
    /// a space's tint. They are gone, and nothing names them: a hover or a chosen cell in a card is a
    /// veil too (`tab_row::tints`).
    #[test]
    fn the_neutral_side_greys_are_gone() {
        for (name, source) in [
            ("theme.rs", include_str!("theme.rs")),
            ("space_forms.rs", include_str!("space_forms.rs")),
            ("foot.rs", include_str!("foot.rs")),
            ("tab_row.rs", include_str!("tab_row.rs")),
            ("sidebar.rs", include_str!("sidebar.rs")),
            ("popover.rs", include_str!("popover.rs")),
            ("space_menu.rs", include_str!("space_menu.rs")),
        ] {
            let production = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
            for token in ["side_selected", "side_hover", "SIDE_SELECTED", "SIDE_HOVER"] {
                assert!(
                    !production.contains(token),
                    "{name} still names `{token}`: use a veil of the ink (`tab_row::tints`)"
                );
            }
        }
    }

    #[test]
    fn the_light_muted_ink_is_aa_on_every_light_ground() {
        let dim: Hsla = INK_DIM.pick(false).into();
        let mut grounds: Vec<(String, Hsla)> = Vec::new();
        for accent in 0..=7 {
            let colours = frame_colours(accent, false, Finish::CLASSIC);
            grounds.push((format!("accent {accent} sidebar top"), colours.sidebar_top));
            grounds.push((
                format!("accent {accent} sidebar bottom"),
                colours.sidebar_bottom,
            ));
            grounds.push((format!("accent {accent} card"), colours.card));
        }
        for (name, pair) in [
            ("CHROME", CHROME),
            ("PAGE", PAGE),
            ("FIELD", FIELD),
            ("PANEL", PANEL),
            ("PANEL_CHOSEN", PANEL_CHOSEN),
            ("TAB_HOVER", TAB_HOVER),
            ("TAB_SELECTED", TAB_SELECTED),
            ("FRAME", FRAME),
            ("NEUTRAL_CARD", NEUTRAL_CARD),
        ] {
            grounds.push((name.to_owned(), pair.pick(false).into()));
        }
        for (name, ground) in grounds {
            let ratio = contrast(dim, ground);
            assert!(ratio >= 4.5, "{name}: the muted ink is {ratio:.2}:1");
        }
        // It is still a muted grey, clearly lighter than the strong ink.
        assert!(luminance(dim) > 4. * luminance(INK.pick(false).into()));
    }

    #[test]
    fn the_eight_swatches_are_distinct_opaque_and_stand_out_from_a_card() {
        let swatches: Vec<Hsla> = (0..8).map(accent_swatch).collect();
        for (i, a) in swatches.iter().enumerate() {
            assert!((a.a - 1.).abs() < f32::EPSILON, "swatch {i} is opaque");
            for (j, b) in swatches.iter().enumerate().skip(i + 1) {
                // Distinct to the eye: a good way apart in RGB, not only unequal.
                let (a_rgb, b_rgb) = (Rgba::from(*a), Rgba::from(*b));
                let apart = ((a_rgb.r - b_rgb.r).powi(2)
                    + (a_rgb.g - b_rgb.g).powi(2)
                    + (a_rgb.b - b_rgb.b).powi(2))
                .sqrt();
                assert!(apart > 0.25, "swatches {i} and {j} look alike: {apart:.2}");
                assert_ne!(a, b, "swatches {i} and {j}");
            }
            // The row sits on the space card (`PANEL`): 3:1 for a control, in both appearances.
            for dark in [false, true] {
                let card: Hsla = PANEL.pick(dark).into();
                let ratio = contrast(*a, card);
                assert!(ratio >= 3., "swatch {i} on a {dark} card: {ratio:.2}");
            }
        }
        // An accent past the last is the last's.
        assert_eq!(accent_swatch(8), accent_swatch(7));
        assert_eq!(accent_swatch(u8::MAX), accent_swatch(7));
    }

    /// The new-tab page's search card is a neutral grey (no tint in it), the dark one the brief's
    /// #2f2f2f, and what is written on it is readable on every space's tint in both appearances: the
    /// ink 4.5:1, the placeholder and the hint (the muted ink) 3:1; and the card stands off the page's
    /// own card (a step of at least 1.05:1) on all eight accents, so it reads as a card.
    #[test]
    fn the_neutral_card_is_readable_and_stands_off_every_accents_page() {
        assert_eq!(NEUTRAL_CARD.dark, 0x2f2f_2fff);
        for dark in [false, true] {
            let card = neutral_card(dark);
            let rgb = Rgba::from(card);
            assert!(
                (rgb.r - rgb.g).abs() < 1e-6 && (rgb.g - rgb.b).abs() < 1e-6,
                "dark {dark}: a neutral grey"
            );
            assert!((card.a - 1.).abs() < f32::EPSILON, "opaque");
            let theme = Theme::new(dark);
            let (ink, dim) = (
                contrast(theme.ink.into(), card),
                contrast(theme.ink_dim.into(), card),
            );
            assert!(ink >= 4.5, "dark {dark}: ink {ink:.2}");
            assert!(dim >= 3.0, "dark {dark}: muted {dim:.2}");
            for accent in 0..8 {
                let page = frame_colours(accent, dark, Finish::CLASSIC).card;
                let step = contrast(card, page);
                assert!(step >= 1.05, "accent {accent}, dark {dark}: {step:.3}");
            }
        }
        // The two appearances differ, the dark one is the darker.
        assert_ne!(NEUTRAL_CARD.light, NEUTRAL_CARD.dark);
        assert!(luminance(neutral_card(false)) > luminance(neutral_card(true)));
    }

    fn state_with(spaces_on: bool, accents: [u8; 3], current: u64) -> BrowserState {
        let space = |id: u64, accent: u8| emblem_domain::Space {
            id: emblem_primitives::SpaceId::from_raw(id),
            name: format!("S{id}"),
            icon: "💼".to_owned(),
            shares_sign_ins: true,
            agent: false,
            accent,
            new_tab: None,
        };
        BrowserState {
            settings: emblem_blueprint::Settings {
                flags: emblem_blueprint::Flags {
                    spaces: spaces_on,
                    ..emblem_blueprint::Flags::default()
                },
                ..emblem_blueprint::Settings::default()
            },
            spaces: emblem_domain::Spaces::from_parts(
                vec![
                    space(1, accents[0]),
                    space(2, accents[1]),
                    space(3, accents[2]),
                ],
                emblem_primitives::SpaceId::from_raw(current),
            ),
            ..BrowserState::default()
        }
    }

    /// P6 integration seam 5 (review theme L2): what is drawn on the card in the Left window takes the
    /// space's card as its ground and the space's hairline as its line, for every accent in both
    /// appearances; the Top window has no card and keeps the neutral greys; with the flag off a
    /// stored accent does not show (R6). The rest of the theme is untouched.
    #[test]
    fn what_is_drawn_on_the_card_takes_the_spaces_card_and_hairline() {
        for dark in [false, true] {
            let appearance = if dark {
                WindowAppearance::Dark
            } else {
                WindowAppearance::Light
            };
            let neutral = Theme::new(dark);
            for accent in 0..=7u8 {
                let mut state = state_with(true, [accent, 0, 0], 1);
                state.settings.tabs_position = emblem_blueprint::TabsPosition::Left;
                let frame = frame_colours(accent, dark, Finish::CLASSIC);
                let theme = card_theme(appearance, &state);
                let ctx = format!("accent {accent}, dark {dark}");
                assert_eq!(theme.bar, Rgba::from(frame.card), "{ctx}");
                assert_eq!(theme.rule, Rgba::from(frame.hairline), "{ctx}");
                assert_eq!((theme.ink, theme.dark), (neutral.ink, dark), "{ctx}");
                assert_eq!(theme.chrome, neutral.chrome, "{ctx}: the Top strip's grey");
                // The Top window: no card, the neutral bar and line.
                state.settings.tabs_position = emblem_blueprint::TabsPosition::Top;
                assert_eq!(card_theme(appearance, &state), neutral, "top, {ctx}");
                // The flag off: one implicit space, the neutral card.
                let mut off = state_with(false, [accent, accent, accent], 1);
                off.settings.tabs_position = emblem_blueprint::TabsPosition::Left;
                let theme = card_theme(appearance, &off);
                let plain = frame_colours(0, dark, Finish::CLASSIC);
                assert_eq!(theme.bar, Rgba::from(plain.card), "flag off, {ctx}");
                assert_eq!(theme.rule, Rgba::from(plain.hairline), "flag off, {ctx}");
            }
        }
    }

    /// The chrome is tinted by the space the person is in, and only while spaces are on: with the flag
    /// off there is one implicit space and a colour left in the registry must not show (R6).
    #[test]
    fn the_current_accent_is_the_current_spaces_and_zero_with_the_flag_off() {
        for (current, want) in [(1, 4), (2, 0), (3, 6)] {
            assert_eq!(
                current_accent(&state_with(true, [4, 0, 6], current)),
                want,
                "space {current}"
            );
        }
        for current in [1, 2, 3] {
            assert_eq!(
                current_accent(&state_with(false, [4, 5, 6], current)),
                0,
                "flag off, space {current}"
            );
        }
        // A fresh profile: one space, neutral.
        assert_eq!(current_accent(&BrowserState::default()), 0);
    }
}
