//! The Welcome page (`emblem://welcome`, issue #4): three short screens shown once to a new
//! profile, and again from Emblem > Welcome….
//!
//! **The model.** Every rule the page follows is `WelcomeModel`'s or `first_run_decision`'s, plain
//! data with no GPUI in it, so each is a unit test (the `PageModel` pattern of `newtab.rs`).
//!
//! - **Screens.** Hello, Make it yours, Light on your Mac. Next and Back move between them; Back
//!   keeps every choice.
//! - **Choices.** Tabs down the side or along the top (`settings.set tabs_position`); a Spaces
//!   switch, off, which shows the eight accents when on and pre-selects Blue (6) and, under them,
//!   how the sidebar moves between Spaces (`SpaceMotion`: none, slide, fade, or following two
//!   fingers; `settings.set space_motion`, sent only with Spaces on). The choices are
//!   applied when the person presses Next on screen 2 or Start browsing (`commands_on_finish`):
//!   `settings.set tabs_position`, `settings.set flags.spaces` only when Spaces are on (or were
//!   turned on by an earlier Next and are now off again), then `space.setAccent` when on. Skip and
//!   Esc apply nothing (`commands_on_skip`). Spaces are never turned on silently (R6).
//! - **Bookmarks.** One optional step, offered only where the OS's file picker is in
//!   (`platform::CAN_PICK_FILE`: not on Windows until W4): pick a file (the bookmarks page's
//!   panel), then Import (`bookmark.import {html}`): `BookmarkStep` moves Idle, Picked, Importing,
//!   then Done with the count of bookmarks or Failed (a file that is no bookmarks export, or one
//!   that could not be read: nothing is imported either way).
//!
//! **When it opens on its own** (`first_run_decision`): only for a new profile, one with no
//! `welcome_shown` marker and no stored session, history or bookmarks, and never with a private tab
//! as the host. A profile that already has data is treated as having seen it, so a person who
//! upgrades is never shown it. The marker is set by `page.open` when the page opens (not when it
//! ends), so a crash cannot show it twice. A test world (`--world`) follows the same rule: its own
//! profile, its own marker (R9).

use crate::platform::sys::panels::PickedText;
use crate::platform::sys::trampoline;
use emblem_blueprint::{Settings, SpaceMotion, TabsPosition};
use emblem_domain::spaces::SPACE_ACCENT_NAMES;
use emblem_domain::{BrowserState, InternalPage, SessionDoc};
use emblem_primitives::TabId;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, AsyncApp, Bounds, BoxShadow, ClickEvent, Context,
    Div, Entity, FocusHandle, FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent,
    PathBuilder, Pixels, Render, Rgba, SharedString, Stateful, Subscription, Window, canvas, div,
    hsla, linear_color_stop, linear_gradient, point, prelude::*, px, relative, rgba,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::guarded;
use crate::ui::icons::{Icon, icon};
use crate::ui::mark::{self, MarkColours, Stops};
use crate::ui::page_slot::SharedHost;
use crate::ui::theme::{
    CARD_EDGE, CHROME, FRAME, Finish, NEUTRAL_CARD, PAGE, Pair, Theme, accent_swatch, frame_colours,
};

/// One command the page runs: its id and its params.
pub type Cmd = (String, Value);

/// The accent Spaces start with when the switch is turned on here: Blue.
pub const FIRST_ACCENT: u8 = 6;

/// The highest accent (`emblem_domain::spaces::SPACE_ACCENT_NAMES` has eight).
const LAST_ACCENT: u8 = 7;

// ---- when it opens on its own -----------------------------------------------------------------

/// What the launch knows about the profile it opened, for `first_run_decision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProfileFacts {
    /// `Settings::welcome_shown`: the page has opened in this world before.
    pub welcome_shown: bool,
    /// The stored session had a tab (in any space).
    pub has_session: bool,
    /// The profile has history.
    pub has_history: bool,
    /// The profile has a bookmark or a folder of its own.
    pub has_bookmarks: bool,
    /// The tab the page would open beside is private.
    pub private: bool,
}

impl ProfileFacts {
    /// The facts of the launch: the state after `session.restore` and the session it was given.
    pub fn of(state: &BrowserState, session: Option<&SessionDoc>) -> ProfileFacts {
        ProfileFacts {
            welcome_shown: state.settings.welcome_shown,
            has_session: session.is_some_and(|s| !s.tabs.is_empty() || !s.spaces.is_empty()),
            has_history: !state.history.is_empty(),
            has_bookmarks: !state.bookmarks.is_empty(),
            private: state.strip.selected_tab().is_some_and(|t| t.private),
        }
    }
}

/// Does the launch open the Welcome page?
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstRun {
    Show,
    Skip,
}

/// The first-run rule (see the module docs).
pub fn first_run_decision(profile: &ProfileFacts) -> FirstRun {
    let has_data = profile.has_session || profile.has_history || profile.has_bookmarks;
    if profile.welcome_shown || has_data || profile.private {
        FirstRun::Skip
    } else {
        FirstRun::Show
    }
}

/// The command the launch runs for `facts`: `page.open {page: "welcome"}` for a new profile (a
/// window command: it opens a normal tab, selected, and sets the marker), else none.
pub fn first_run_command(facts: &ProfileFacts) -> Option<(&'static str, Value)> {
    (first_run_decision(facts) == FirstRun::Show)
        .then(|| ("page.open", json!({ "page": "welcome" })))
}

// ---- the page's own state ---------------------------------------------------------------------

/// The three screens, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Hello,
    MakeItYours,
    Light,
}

impl Screen {
    /// 0, 1 or 2: which of the three dots is the long one.
    pub fn index(self) -> usize {
        match self {
            Screen::Hello => 0,
            Screen::MakeItYours => 1,
            Screen::Light => 2,
        }
    }
}

/// Where the bookmark import is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BookmarkStep {
    /// Nothing picked: "Choose file…".
    Idle,
    /// A file was read and waits for Import.
    Picked { name: String },
    /// `bookmark.import` runs.
    Importing { name: String },
    /// Imported: the bookmarks (links) it made.
    Done { count: usize },
    /// The file is no bookmarks export, or could not be read: nothing was imported. `name` is the
    /// file's when it is known.
    Failed { name: String },
}

/// What a press of Next did: the commands to run now, and whether the page closes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Next {
    pub run: Vec<Cmd>,
    pub leave: bool,
}

/// The page's state: the screen, the choices so far, the bookmark step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomeModel {
    pub screen: Screen,
    pub tabs: TabsPosition,
    pub spaces: bool,
    /// 0 to 7; what Spaces take when on.
    pub accent: u8,
    /// How the sidebar moves between Spaces; starts as the settings have it.
    pub motion: SpaceMotion,
    pub bookmarks: BookmarkStep,
    /// `flags.spaces` as last applied (at first, as the settings had it): turning Spaces off after an
    /// earlier Next turned them on must turn them off again.
    spaces_applied: bool,
    /// Screen 3 offers "Bring your bookmarks": only where the OS's file picker is in
    /// (`platform::CAN_PICK_FILE`; `offering_bookmarks`).
    pub offer_bookmarks: bool,
}

impl WelcomeModel {
    /// The page as it opens over `settings`, with `accent` the current space's: the choices start
    /// as they are, so pressing Start browsing changes nothing that was not touched.
    pub fn new(settings: &Settings, accent: u8) -> WelcomeModel {
        let spaces = settings.flags.spaces;
        WelcomeModel {
            screen: Screen::Hello,
            tabs: settings.tabs_position,
            spaces,
            // With Spaces off the stored colour does not show (R6): the switch offers Blue.
            accent: if spaces {
                accent.min(LAST_ACCENT)
            } else {
                FIRST_ACCENT
            },
            motion: settings.space_motion,
            bookmarks: BookmarkStep::Idle,
            spaces_applied: spaces,
            offer_bookmarks: true,
        }
    }

    /// The same page, with the bookmark step offered or not (`platform::CAN_PICK_FILE`).
    pub fn offering_bookmarks(mut self, offer: bool) -> WelcomeModel {
        self.offer_bookmarks = offer;
        self
    }

    /// Next (or Right, or Enter): the next screen; from screen 2 the choices are applied, and from
    /// screen 3 they are applied again and the page closes.
    pub fn next(&mut self) -> Next {
        match self.screen {
            Screen::Hello => {
                self.screen = Screen::MakeItYours;
                Next::default()
            }
            Screen::MakeItYours => {
                self.screen = Screen::Light;
                Next {
                    run: self.apply(),
                    leave: false,
                }
            }
            Screen::Light => Next {
                run: self.apply(),
                leave: true,
            },
        }
    }

    /// Back (or Left): the screen before, every choice kept.
    pub fn back(&mut self) {
        self.screen = match self.screen {
            Screen::Hello | Screen::MakeItYours => Screen::Hello,
            Screen::Light => Screen::MakeItYours,
        };
    }

    /// The Spaces switch. A colour picked before stays; the first one offered is Blue
    /// (`WelcomeModel::new`).
    pub fn set_spaces(&mut self, on: bool) {
        self.spaces = on;
    }

    /// A swatch. Above 7 is 7.
    pub fn set_accent(&mut self, a: u8) {
        self.accent = a.min(LAST_ACCENT);
    }

    pub fn set_tabs(&mut self, tabs: TabsPosition) {
        self.tabs = tabs;
    }

    /// How the sidebar moves between Spaces.
    pub fn set_motion(&mut self, motion: SpaceMotion) {
        self.motion = motion;
    }

    /// The commands that apply the choices, in order (see the module docs).
    pub fn commands_on_finish(&self) -> Vec<Cmd> {
        let position = match self.tabs {
            TabsPosition::Left => "left",
            TabsPosition::Top => "top",
        };
        let mut run = vec![set_command("tabs_position", json!(position))];
        if self.spaces || self.spaces_applied {
            run.push(set_command("flags.spaces", json!(self.spaces)));
        }
        if self.spaces {
            run.push((
                "space.setAccent".to_owned(),
                json!({ "accent": self.accent }),
            ));
            // Only with Spaces on: the motion is how they change, and with Spaces off the setting
            // is left as it was. A choice that was not touched is the stored value again.
            run.push(set_command("space_motion", json!(self.motion.value())));
        }
        run
    }

    /// `commands_on_finish`, remembered as applied.
    fn apply(&mut self) -> Vec<Cmd> {
        let run = self.commands_on_finish();
        self.spaces_applied = self.spaces;
        run
    }

    /// Skip and Esc: nothing.
    pub fn commands_on_skip(&self) -> Vec<Cmd> {
        Vec::new()
    }

    // ---- the bookmark step ----

    /// A file was read: it waits for Import.
    pub fn picked(&mut self, name: String) {
        self.bookmarks = BookmarkStep::Picked { name };
    }

    /// The picked file could not be read.
    pub fn unreadable(&mut self, name: String) {
        self.bookmarks = BookmarkStep::Failed { name };
    }

    /// Import was pressed: `true` when there is a picked file to import.
    pub fn import_started(&mut self) -> bool {
        let BookmarkStep::Picked { name } = &self.bookmarks else {
            return false;
        };
        self.bookmarks = BookmarkStep::Importing { name: name.clone() };
        true
    }

    /// `bookmark.import` answered: the number it added, or `None` when it refused the file.
    pub fn import_finished(&mut self, added: Option<usize>) {
        let BookmarkStep::Importing { name } = &self.bookmarks else {
            return;
        };
        self.bookmarks = match added {
            Some(count) => BookmarkStep::Done { count },
            None => BookmarkStep::Failed { name: name.clone() },
        };
    }
}

// ---- the keyboard ----------------------------------------------------------------------------

/// What can hold the keyboard on the page, in the order Tab visits it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Skip,
    /// Tabs: Down the side.
    Side,
    /// Tabs: Along the top.
    Top,
    /// The Spaces switch.
    Spaces,
    /// The chosen swatch (the row is one stop; Left and Right move the choice).
    Swatch,
    /// The chosen way the sidebar moves between Spaces (one stop, like the swatches).
    Motion,
    /// Choose file… (Choose another file… after an error).
    Choose,
    Import,
    /// Choose another, beside Import.
    ChooseAnother,
    Back,
    Next,
}

/// A key the page answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Enter,
    Space,
    Escape,
    Tab,
    BackTab,
}

/// What a key asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Nothing,
    Next,
    Back,
    Skip,
    /// A click on this control.
    Press(Control),
    Focus(Control),
    Accent(u8),
    Motion(SpaceMotion),
}

/// The controls of the screen shown, in Tab order: Skip, the screen's own, then Back (not on the
/// first screen, where it is hidden) and Next.
pub fn focus_order(m: &WelcomeModel) -> Vec<Control> {
    let mut order = vec![Control::Skip];
    match m.screen {
        Screen::Hello => {}
        Screen::MakeItYours => {
            order.extend([Control::Side, Control::Top, Control::Spaces]);
            if m.spaces {
                order.extend([Control::Swatch, Control::Motion]);
            }
        }
        Screen::Light if !m.offer_bookmarks => {}
        Screen::Light => match m.bookmarks {
            BookmarkStep::Idle | BookmarkStep::Failed { .. } => order.push(Control::Choose),
            BookmarkStep::Picked { .. } => {
                order.extend([Control::Import, Control::ChooseAnother]);
            }
            BookmarkStep::Importing { .. } | BookmarkStep::Done { .. } => {}
        },
    }
    if m.screen != Screen::Hello {
        order.push(Control::Back);
    }
    order.push(Control::Next);
    order
}

/// What `key` does with `focus` on the keyboard (`None`: the page itself): Esc skips; Enter presses
/// the focused control, or Next; Right and Left move between screens unless a control other than
/// Next has the keyboard (on the swatch they move the colour, on the motion row the motion, both
/// wrapping); Tab and Shift-Tab walk
/// `focus_order`.
pub fn on_key(m: &WelcomeModel, focus: Option<Control>, key: Key) -> Act {
    let on_control = focus.is_some_and(|c| c != Control::Next);
    match key {
        Key::Escape => Act::Skip,
        Key::Enter => match focus {
            Some(c) if c != Control::Next => Act::Press(c),
            _ => Act::Next,
        },
        Key::Space => focus.map_or(Act::Nothing, Act::Press),
        Key::Right if focus == Some(Control::Swatch) => Act::Accent((m.accent + 1) % 8),
        Key::Left if focus == Some(Control::Swatch) => Act::Accent((m.accent + 7) % 8),
        Key::Right if focus == Some(Control::Motion) => Act::Motion(step_motion(m.motion, 1)),
        Key::Left if focus == Some(Control::Motion) => Act::Motion(step_motion(m.motion, 3)),
        Key::Right if on_control || m.screen == Screen::Light => Act::Nothing,
        Key::Right => Act::Next,
        Key::Left if on_control || m.screen == Screen::Hello => Act::Nothing,
        Key::Left => Act::Back,
        Key::Tab | Key::BackTab => {
            let order = focus_order(m);
            let at = focus.and_then(|c| order.iter().position(|o| *o == c));
            let len = order.len();
            let to = match (key, at) {
                (Key::Tab, Some(i)) => (i + 1) % len,
                (Key::Tab, None) => 0,
                (_, Some(i)) => (i + len - 1) % len,
                (_, None) => len - 1,
            };
            order.get(to).copied().map_or(Act::Nothing, Act::Focus)
        }
    }
}

/// The motion `by` places after `from` in `SpaceMotion::ALL`, wrapping (3 is one back of four).
fn step_motion(from: SpaceMotion, by: usize) -> SpaceMotion {
    let all = SpaceMotion::ALL;
    let at = all.iter().position(|m| *m == from).unwrap_or(0);
    all[(at + by) % all.len()]
}

/// The key GPUI names `name` (no modifier but Shift on Tab), if the page answers it.
pub fn key_of(name: &str, shift: bool) -> Option<Key> {
    Some(match (name, shift) {
        ("left", false) => Key::Left,
        ("right", false) => Key::Right,
        ("enter", false) => Key::Enter,
        ("space", false) => Key::Space,
        ("escape", false) => Key::Escape,
        ("tab", false) => Key::Tab,
        ("tab", true) => Key::BackTab,
        _ => return None,
    })
}

/// How the page closes (Skip, Esc, Start browsing): its tab goes. When what is then selected is
/// not a blank tab (the page was opened beside web pages), a new blank tab opens, so the person
/// lands on the new-tab page either way.
pub fn leave_commands(welcome: TabId) -> Vec<Cmd> {
    vec![("tab.close".to_owned(), json!({ "id": welcome.0 }))]
}

/// How many bookmarks `bookmark.import` made, for "Imported N bookmarks": the links (not the
/// folders, which its `added` also counts) under the folder its answer names, in `tree`, the
/// bookmarks after the import. `None` when the answer names no folder `tree` has.
pub fn imported_links(answer: &Value, tree: &emblem_domain::BookmarkTree) -> Option<usize> {
    use emblem_domain::bookmarks::{BookmarkId, Kind};
    let folder: BookmarkId = serde_json::from_value(answer.get("folder")?.clone()).ok()?;
    tree.get(folder)?;
    let mut todo = vec![folder];
    let mut links = 0;
    while let Some(id) = todo.pop() {
        for child in tree.children(id) {
            match tree.get(*child).map(|item| &item.kind) {
                Some(Kind::Folder(_)) => todo.push(*child),
                Some(Kind::Link(_)) => links += 1,
                None => {}
            }
        }
    }
    Some(links)
}

/// What Skip and Esc run for the page in tab `welcome`: none of the choices
/// (`WelcomeModel::commands_on_skip`), then `leave_commands`. `WelcomePage::skip` runs exactly
/// this, then opens a blank tab if `needs_new_tab` says so.
pub fn skip_commands(m: &WelcomeModel, welcome: TabId) -> Vec<Cmd> {
    let mut run = m.commands_on_skip();
    run.extend(leave_commands(welcome));
    run
}

/// After `leave_commands`: does a blank tab still have to open?
pub fn needs_new_tab(strip: &emblem_domain::Strip) -> bool {
    !strip
        .selected_tab()
        .is_some_and(crate::ui::pages::newtab::shows)
}

/// `settings.set {key, value}`.
fn set_command(key: &str, value: Value) -> Cmd {
    (
        "settings.set".to_owned(),
        json!({ "key": key, "value": value }),
    )
}

// ---- the view ---------------------------------------------------------------------------------
//
// The page is a 960 x 640 point frame (`onboarding.html`) centred in the slot, on a ground that fills
// the slot: the cobalt field on screen 1, `PAGE` on screens 2 and 3. Colours and sizes are
// `docs/emblem/design/peel/STYLE.md`'s; neutral surfaces come from `theme.rs`. A slot smaller than
// the frame (the window goes down to 520 x 360) keeps Skip and the bottom row on its edges and
// scrolls the screen between them (`page_layout`).

/// The frame the design is drawn in.
const FRAME_W: f32 = 960.;
const FRAME_H: f32 = 640.;
/// The left and right margin of the screens and the nav.
const MARGIN: f32 = 56.;
/// The bottom row's margin in the narrowest slot.
const MIN_MARGIN: f32 = 12.;
/// Skip: its row's distance from the frame's top and right, and the room its button takes.
const SKIP_TOP: f32 = 18.;
const SKIP_RIGHT: f32 = 22.;
const SKIP_W: f32 = 64.;
const SKIP_H: f32 = 30.;
/// The bottom row: the design's height, and the height when the slot is shorter than the frame.
const NAV_H: f32 = 88.;
const NAV_H_SHORT: f32 = 64.;
/// The room Back (30 high) and Next / Start browsing (34 high) take in the bottom row, and the
/// dots with room on each side.
const BACK_W: f32 = 56.;
const BACK_H: f32 = 30.;
const NEXT_W: f32 = 150.;
const NEXT_H: f32 = 34.;
const DOTS_W: f32 = 42.;
const DOTS_ROOM: f32 = 16.;

/// A box in the slot, in points from its top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

#[cfg(test)]
impl Rect {
    /// `inner` lies wholly in this box.
    pub fn holds(&self, inner: &Rect) -> bool {
        inner.x >= self.x
            && inner.y >= self.y
            && inner.right() <= self.right()
            && inner.bottom() <= self.bottom()
    }

    /// The two boxes share some area.
    pub fn meets(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// Where the page's parts go in a slot of a given size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageLayout {
    /// What shows of the 960 x 640 frame: all of it, centred, when the slot is as big; else as
    /// much as the slot has in each axis, and the screen scrolls inside it.
    pub frame: Rect,
    pub scrolls: bool,
    /// Skip's row at the frame's top (a band of the page's ground when the screen scrolls).
    pub header: Rect,
    /// The room of Skip, at the frame's top right.
    pub skip: Rect,
    /// The bottom row, at the frame's bottom.
    pub nav: Rect,
    /// The bottom row's side margin.
    pub margin: f32,
    /// The room of Back (left) and of Next / Start browsing (right) in the bottom row.
    pub back: Rect,
    pub next: Rect,
    /// The three dots fit between them.
    pub dots: bool,
}

/// The page in a slot `slot_w` by `slot_h` points: see `PageLayout`. At 960 x 640 and above it is
/// the design's frame exactly; below it Skip, Back and Next stay on the slot's edges.
pub fn page_layout(slot_w: f32, slot_h: f32) -> PageLayout {
    let (slot_w, slot_h) = (slot_w.max(0.), slot_h.max(0.));
    let (w, h) = (slot_w.min(FRAME_W), slot_h.min(FRAME_H));
    let frame = Rect {
        x: (slot_w - w) / 2.,
        y: (slot_h - h) / 2.,
        w,
        h,
    };
    let scrolls = w < FRAME_W || h < FRAME_H;
    let header = Rect {
        x: frame.x,
        y: frame.y,
        w,
        h: SKIP_TOP * 2. + SKIP_H,
    };
    let skip = Rect {
        x: frame.right() - SKIP_RIGHT - SKIP_W,
        y: frame.y + SKIP_TOP,
        w: SKIP_W,
        h: SKIP_H,
    };
    let nav_h = if h < FRAME_H { NAV_H_SHORT } else { NAV_H };
    let nav = Rect {
        x: frame.x,
        y: frame.bottom() - nav_h,
        w,
        h: nav_h,
    };
    // The design's margin at full width, narrowing with the frame.
    let margin = (MARGIN * w / FRAME_W).clamp(MIN_MARGIN, MARGIN);
    let back = Rect {
        x: nav.x + margin,
        y: nav.y + (nav_h - BACK_H) / 2.,
        w: BACK_W,
        h: BACK_H,
    };
    let next = Rect {
        x: nav.right() - margin - NEXT_W,
        y: nav.y + (nav_h - NEXT_H) / 2.,
        w: NEXT_W,
        h: NEXT_H,
    };
    PageLayout {
        frame,
        scrolls,
        header,
        skip,
        nav,
        margin,
        back,
        next,
        dots: next.x - back.right() >= DOTS_W + 2. * DOTS_ROOM,
    }
}

/// A `div` placed on `r` in the slot.
fn at(r: Rect) -> Div {
    div()
        .absolute()
        .left(px(r.x))
        .top(px(r.y))
        .w(px(r.w))
        .h(px(r.h))
}

/// An opaque colour from `0xRRGGBB`.
fn hex(rgb: u32) -> Hsla {
    rgba((rgb << 8) | 0xff).into()
}

/// `0xRRGGBB` at `alpha`.
fn hex_a(rgb: u32, alpha: f32) -> Hsla {
    hex(rgb).opacity(alpha)
}

/// One `theme::Pair` in the appearance.
fn pick(pair: Pair, dark: bool) -> Hsla {
    rgba(if dark { pair.dark } else { pair.light }).into()
}

/// The page's colours in one appearance (STYLE.md's token table).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub dark: bool,
    pub page: Hsla,
    pub ink: Hsla,
    pub dim: Hsla,
    pub rule: Hsla,
    pub edge: Hsla,
    /// Fact cards, the segmented track, the file row: `NEUTRAL_CARD` light, `CHROME` dark (the
    /// dark neutral card leaves the dim ink at 4.1:1; `CHROME` gives 4.8:1).
    pub track: Hsla,
    pub field: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub pressed: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_press: Hsla,
    pub on_accent: Hsla,
    pub warn: Hsla,
    /// The fact card's peel corner and the file glyph's flap.
    pub corner: Hsla,
    /// The shade under the peel corner.
    pub shade: Hsla,
    /// The cobalt field of screen 1: its top-left, middle and bottom-right.
    pub field_hi: Hsla,
    pub field_mid: Hsla,
    pub field_lo: Hsla,
}

impl Look {
    pub fn new(dark: bool) -> Look {
        let t = Theme::new(dark);
        Look {
            dark,
            page: t.page.into(),
            ink: t.ink.into(),
            dim: t.ink_dim.into(),
            rule: t.rule.into(),
            edge: pick(CARD_EDGE, dark),
            track: if dark {
                pick(CHROME, dark)
            } else {
                pick(NEUTRAL_CARD, dark)
            },
            field: t.field.into(),
            hover: t.tab_hover.into(),
            selected: t.tab_selected.into(),
            pressed: t.tile.into(),
            accent: t.accent.into(),
            accent_hover: hex(if dark { 0x62a7ff } else { 0x095ac2 }),
            accent_press: hex(if dark { 0x4388e0 } else { 0x0850ad }),
            on_accent: hex(if dark { 0x0b1630 } else { 0xffffff }),
            warn: t.warn.into(),
            corner: hex(if dark { 0x4070ac } else { 0x91b9ed }),
            shade: if dark {
                hex_a(0x000000, 0.35)
            } else {
                hex_a(0x000000, 0.10)
            },
            field_hi: hex(if dark { 0x2c4fe0 } else { 0x3d64f5 }),
            field_mid: hex(if dark { 0x1e36b4 } else { 0x2647d8 }),
            field_lo: hex(if dark { 0x12207a } else { 0x1a2e9e }),
        }
    }
}

/// The brand colours of screen 1, the same in both appearances.
const PAPER: u32 = 0xf6eedd;
const PAPER_HI: u32 = 0xfff8ea;
const PAPER_LO: u32 = 0xebddc2;
const COBALT_LO: u32 = 0x1a2e9e;

/// The keyboard ring of a control: its corner radius, the ring's colour and the gap's (the
/// ground under it).
#[derive(Debug, Clone, Copy)]
struct Ring {
    radius: f32,
    ring: Hsla,
    gap: Hsla,
}

impl Ring {
    fn new(radius: f32, ring: Hsla, gap: Hsla) -> Ring {
        Ring { radius, ring, gap }
    }
}

/// A filled button's words and state.
#[derive(Debug, Clone, Copy)]
struct Button {
    control: Control,
    id: &'static str,
    label: &'static str,
    small: bool,
    enabled: bool,
    /// Paper on the cobalt field (screen 1).
    brand: bool,
}

/// The Welcome page's view over `WelcomeModel`. It lives as long as the window (like the settings
/// page's) and starts the model again each time a Welcome tab is shown anew.
pub struct WelcomePage {
    browser: Entity<Browser>,
    host: SharedHost,
    /// The page slot's focus: GPUI focus on it means "the page has the keyboard".
    slot: FocusHandle,
    focus: FocusHandle,
    model: WelcomeModel,
    /// The Welcome tab the model is for.
    tab: Option<TabId>,
    /// The tab the keyboard was last handed to the page for.
    handed: Option<TabId>,
    /// The control with the keyboard ring (Tab put it there); `None` after a click.
    focused: Option<Control>,
    /// The picked file's text, waiting for Import.
    pending: Option<String>,
    /// How many times screen 1 was shown: its animation's id, so it plays each time it appears.
    hello_shown: usize,
    /// How many times the choices on screen 2 changed: the preview cross-fades on each.
    changes: usize,
    /// How many times screen 3 was shown: its cards rise each time it appears.
    light_shown: usize,
    /// The slot's size (width, height) as the last frame measured it: the page's layout
    /// (`page_layout`) is made for it.
    slot_size: Rc<Cell<Option<(f32, f32)>>>,
    /// The person's "reduce motion", read when the page is made and each time a Welcome tab is
    /// shown anew (never per frame): on, the page starts none of its animations and draws each
    /// screen settled (`hero_shown`). Only this page: GPUI's app-wide setting is left alone.
    still: bool,
    _subscriptions: Vec<Subscription>,
}

impl WelcomePage {
    pub fn new(
        browser: Entity<Browser>,
        host: SharedHost,
        slot: FocusHandle,
        cx: &mut Context<WelcomePage>,
    ) -> WelcomePage {
        let subscriptions = vec![crate::ui::windows::follow(&browser, cx, |this, cx| {
            if this.shown_tab(cx).is_some() {
                cx.notify();
            }
        })];
        let model = WelcomeModel::new(&browser.read(cx).state().settings, 0)
            .offering_bookmarks(crate::platform::CAN_PICK_FILE);
        WelcomePage {
            browser,
            host,
            slot,
            focus: cx.focus_handle(),
            model,
            tab: None,
            handed: None,
            focused: None,
            pending: None,
            hello_shown: 0,
            changes: 0,
            light_shown: 0,
            slot_size: Rc::new(Cell::new(None)),
            still: crate::platform::sys::os::reduce_motion(),
            _subscriptions: subscriptions,
        }
    }

    /// The selected tab when it shows the Welcome page.
    fn shown_tab(&self, cx: &App) -> Option<TabId> {
        let tab = self.browser.read(cx).state().strip.selected_tab()?;
        (tab.url.as_ref().and_then(InternalPage::from_url) == Some(InternalPage::Welcome))
            .then_some(tab.id)
    }

    /// A Welcome tab shown anew starts from the first screen, with the settings as they are now.
    fn sync(&mut self, cx: &mut Context<WelcomePage>) {
        let now = self.shown_tab(cx);
        if now.is_none() || now == self.tab {
            return;
        }
        let state = self.browser.read(cx).state();
        self.model = WelcomeModel::new(&state.settings, state.spaces.current_space().accent)
            .offering_bookmarks(crate::platform::CAN_PICK_FILE);
        self.tab = now;
        self.focused = None;
        self.pending = None;
        self.hello_shown += 1;
        // The person's "reduce motion", read again each time a Welcome tab is shown anew.
        self.still = crate::platform::sys::os::reduce_motion();
    }

    fn run(&mut self, id: &str, params: Value, cx: &mut Context<WelcomePage>) -> Option<Value> {
        with_browser(&self.browser, cx, |b, cx| b.ui(id, params, cx))
    }

    fn run_all(&mut self, commands: Vec<Cmd>, cx: &mut Context<WelcomePage>) {
        for (id, params) in commands {
            self.run(&id, params, cx);
        }
    }

    /// Next, Right, Enter.
    fn next(&mut self, cx: &mut Context<WelcomePage>) {
        let step = self.model.next();
        self.run_all(step.run, cx);
        if step.leave {
            self.leave(cx);
        } else {
            if self.model.screen == Screen::Light {
                self.light_shown += 1;
            }
            self.focused = None;
            cx.notify();
        }
    }

    fn back(&mut self, cx: &mut Context<WelcomePage>) {
        if self.model.screen == Screen::MakeItYours {
            self.hello_shown += 1;
        }
        self.model.back();
        self.focused = None;
        cx.notify();
    }

    /// Skip and Esc: nothing applied, the page closes (`skip_commands`).
    fn skip(&mut self, cx: &mut Context<WelcomePage>) {
        let Some(tab) = self.tab.take() else {
            return;
        };
        let run = skip_commands(&self.model, tab);
        self.run_all(run, cx);
        self.land(cx);
    }

    /// The page's tab closes; a blank tab is shown (`leave_commands`, `needs_new_tab`).
    fn leave(&mut self, cx: &mut Context<WelcomePage>) {
        let Some(tab) = self.tab.take() else {
            return;
        };
        self.run_all(leave_commands(tab), cx);
        self.land(cx);
    }

    /// After the page's tab closed: a blank tab is shown (`needs_new_tab`).
    fn land(&mut self, cx: &mut Context<WelcomePage>) {
        if needs_new_tab(&self.browser.read(cx).state().strip) {
            self.run("tab.new", json!({}), cx);
        }
        self.pending = None;
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<WelcomePage>) {
        self.changes += 1;
        cx.notify();
    }

    /// A click on `control`, or Enter or Space on it.
    fn press(&mut self, control: Control, cx: &mut Context<WelcomePage>) {
        match control {
            Control::Skip => self.skip(cx),
            Control::Back => self.back(cx),
            Control::Next => self.next(cx),
            Control::Side => {
                self.model.set_tabs(TabsPosition::Left);
                self.changed(cx);
            }
            Control::Top => {
                self.model.set_tabs(TabsPosition::Top);
                self.changed(cx);
            }
            Control::Spaces => {
                self.model.set_spaces(!self.model.spaces);
                self.changed(cx);
            }
            Control::Swatch | Control::Motion => {}
            Control::Choose | Control::ChooseAnother => self.choose(cx),
            Control::Import => self.import(cx),
        }
    }

    fn set_accent(&mut self, accent: u8, cx: &mut Context<WelcomePage>) {
        self.model.set_accent(accent);
        self.changed(cx);
    }

    fn set_motion(&mut self, motion: SpaceMotion, cx: &mut Context<WelcomePage>) {
        self.model.set_motion(motion);
        self.changed(cx);
    }

    /// Choose file…: the bookmarks page's open panel (`panels::open_named_text_file`); its answer
    /// comes back to `picked`.
    fn choose(&mut self, cx: &mut Context<WelcomePage>) {
        let weak = cx.entity().downgrade();
        let async_cx = cx.to_async();
        crate::platform::sys::panels::open_named_text_file(
            "Choose a bookmarks file (HTML) to import",
            emblem_domain::bookmarks::MAX_DOC_BYTES,
            move |result| {
                async_cx
                    .spawn(async move |cx: &mut AsyncApp| {
                        trampoline::guard(|| {
                            let _gone = weak.update(cx, |page, cx| page.picked(result, cx));
                        });
                    })
                    .detach();
            },
        );
    }

    fn picked(
        &mut self,
        result: Result<Option<PickedText>, crate::platform::sys::panels::PanelError>,
        cx: &mut Context<WelcomePage>,
    ) {
        match result {
            Ok(Some(PickedText {
                name,
                text: Ok(html),
            })) => {
                self.pending = Some(html);
                self.model.picked(name);
                self.focused = self.focused.map(|_| Control::Import);
            }
            Ok(Some(PickedText { name, text: Err(_) })) => {
                self.pending = None;
                self.model.unreadable(name);
            }
            // Cancelled; off the main thread (never: the click handler is on it).
            Ok(None) | Err(_) => {}
        }
        cx.notify();
    }

    /// Import: `bookmark.import {html}`; the answer moves the step to Done or Failed (Review Focus
    /// 6: a file that is no bookmarks export imports nothing).
    fn import(&mut self, cx: &mut Context<WelcomePage>) {
        let Some(html) = self.pending.take() else {
            return;
        };
        if !self.model.import_started() {
            return;
        }
        cx.notify();
        let answer = self.run(
            "bookmark.import",
            crate::ui::pages::bookmarks::import_params(&html),
            cx,
        );
        // The bookmarks it made, not the folders (`imported_links`).
        let added = answer
            .as_ref()
            .and_then(|v| imported_links(v, &self.browser.read(cx).state().bookmarks));
        self.model.import_finished(added);
        if self.focused.is_some() {
            self.focused = Some(Control::Next);
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<WelcomePage>) {
        let stroke = &event.keystroke;
        let m = stroke.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return;
        }
        let Some(key) = key_of(stroke.key.as_str(), m.shift) else {
            return;
        };
        match on_key(&self.model, self.focused, key) {
            Act::Nothing => return,
            Act::Next => self.next(cx),
            Act::Back => self.back(cx),
            Act::Skip => self.skip(cx),
            Act::Press(control) => self.press(control, cx),
            Act::Focus(control) => {
                self.focused = Some(control);
                cx.notify();
            }
            Act::Accent(a) => self.set_accent(a, cx),
            Act::Motion(motion) => self.set_motion(motion, cx),
        }
        cx.stop_propagation();
    }

    /// Gives the page the keyboard: GPUI focus, and AppKit's first responder to the GPUI view.
    fn take_keyboard(&mut self, window: &mut Window, cx: &mut Context<WelcomePage>) {
        window.focus(&self.focus, cx);
        if let Ok(mut host) = self.host.try_borrow_mut()
            && let Some(host) = host.as_mut()
        {
            let _moved = host.focus_gpui();
        }
    }

    /// A control: an element with an id, a click that presses it, and the keyboard ring (2 points
    /// of `ring` 2 points outside, the ground between) when Tab put the keyboard on it.
    fn control(
        &self,
        control: Control,
        id: &'static str,
        ring: Ring,
        body: Stateful<Div>,
        cx: &mut Context<WelcomePage>,
    ) -> AnyElement {
        let Ring { radius, ring, gap } = ring;
        let focused = self.focused == Some(control);
        let body = body.on_click(cx.listener(guarded(
            move |this: &mut WelcomePage, _: &ClickEvent, _, cx| {
                this.focused = None;
                this.press(control, cx);
            },
        )));
        div()
            .id(SharedString::from(format!("{id}-ring")))
            .flex_none()
            .m(px(-4.))
            .p(px(2.))
            .rounded(px(radius + 4.))
            .border_2()
            .border_color(if focused { ring } else { ring.opacity(0.) })
            .child(
                div()
                    .rounded(px(radius + 2.))
                    .border_2()
                    .border_color(if focused { gap } else { gap.opacity(0.) })
                    .m(px(-2.))
                    .child(body),
            )
            .into_any_element()
    }

    /// A text button (Skip, Back, Choose another): no fill until hovered.
    fn text_button(
        &self,
        control: Control,
        id: &'static str,
        label: &'static str,
        brand: bool,
        look: &Look,
        cx: &mut Context<WelcomePage>,
    ) -> AnyElement {
        let (ink, hover_ink, hover, press) = if brand {
            (
                hex_a(PAPER, 0.82),
                hex(PAPER),
                hex_a(PAPER, 0.14),
                hex_a(PAPER, 0.22),
            )
        } else {
            (look.dim, look.ink, look.hover, look.pressed)
        };
        let ring = self.ring(6., brand, look);
        let body = div()
            .id(id)
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .cursor_pointer()
            .hover(move |s| s.bg(hover).text_color(hover_ink))
            .active(move |s| s.bg(press).text_color(hover_ink))
            .child(label);
        self.control(control, id, ring, body, cx)
    }

    /// The ring and its gap: the accent on the page, paper on the cobalt field.
    fn ring(&self, radius: f32, brand: bool, look: &Look) -> Ring {
        if brand {
            Ring::new(radius, hex(PAPER), look.field_mid)
        } else {
            Ring::new(radius, look.accent, look.page)
        }
    }

    /// A filled button: Next and Start browsing (paper on screen 1), Import.
    fn primary(&self, button: Button, look: &Look, cx: &mut Context<WelcomePage>) -> AnyElement {
        let Button {
            control,
            id,
            label,
            small,
            enabled,
            brand,
        } = button;
        let (bg, hover, press, ink) = if brand {
            (hex(PAPER), hex(PAPER_HI), hex(PAPER_LO), hex(COBALT_LO))
        } else {
            (
                look.accent,
                look.accent_hover,
                look.accent_press,
                look.on_accent,
            )
        };
        let (h, pad, radius, size) = if small {
            (28., 12., 6., 12.)
        } else {
            (34., 18., 8., 13.)
        };
        let body = div()
            .id(id)
            .h(px(h))
            .px(px(pad))
            .flex()
            .items_center()
            .rounded(px(radius))
            .bg(bg)
            .text_size(px(size))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(ink)
            .child(label);
        if !enabled {
            return div().child(body.opacity(0.4)).into_any_element();
        }
        let body = body
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(press));
        let ring = self.ring(radius, brand, look);
        self.control(control, id, ring, body, cx)
    }

    /// A bordered button: Choose file….
    fn secondary(
        &self,
        control: Control,
        id: &'static str,
        label: &'static str,
        look: &Look,
        cx: &mut Context<WelcomePage>,
    ) -> AnyElement {
        let (hover, press) = (look.hover, look.pressed);
        let body = div()
            .id(id)
            .h(px(28.))
            .px(px(12.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(look.rule)
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(look.ink)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(press))
            .child(label);
        self.control(control, id, Ring::new(6., look.accent, look.page), body, cx)
    }

    /// Skip, at the top right of every screen (`PageLayout::skip`, in the slot).
    fn skip_button(
        &self,
        l: &PageLayout,
        brand: bool,
        look: &Look,
        cx: &mut Context<WelcomePage>,
    ) -> AnyElement {
        at(l.skip)
            .flex()
            .justify_end()
            .child(self.text_button(Control::Skip, "welcome-skip", copy::SKIP, brand, look, cx))
            .into_any_element()
    }

    /// The bottom row: Back, the three dots, Next (Start browsing on the last screen), at the
    /// frame's bottom (`PageLayout::nav`, in the slot). The dots go when the row is too narrow.
    fn nav(&self, l: &PageLayout, look: &Look, cx: &mut Context<WelcomePage>) -> AnyElement {
        let brand = self.model.screen == Screen::Hello;
        let back = if brand {
            // Hidden, but its room kept so the dots stay centred.
            div().w(px(BACK_W)).into_any_element()
        } else {
            self.text_button(Control::Back, "welcome-back", copy::BACK, false, look, cx)
        };
        let (dot, dot_on) = if brand {
            (hex_a(PAPER, 0.32), hex(PAPER))
        } else {
            (look.rule, look.ink)
        };
        let current = self.model.screen.index();
        let dots = div()
            .flex()
            .gap(px(6.))
            .items_center()
            .children((0..3).map(|i| {
                div()
                    .h(px(6.))
                    .w(px(if i == current { 18. } else { 6. }))
                    .rounded(px(3.))
                    .bg(if i == current { dot_on } else { dot })
            }));
        let label = if self.model.screen == Screen::Light {
            copy::START
        } else {
            copy::NEXT
        };
        let next = self.primary(
            Button {
                control: Control::Next,
                id: "welcome-next",
                label,
                small: false,
                enabled: true,
                brand,
            },
            look,
            cx,
        );
        let row = at(l.nav)
            .px(px(l.margin))
            .flex()
            .items_center()
            .justify_between()
            .child(back);
        // With the screen scrolling under it, the row has the page's ground (the field of screen
        // 1 shows through: its sticker is drawn under the row either way).
        let row = if l.scrolls && !brand {
            row.bg(look.page)
        } else {
            row
        };
        row.when(l.dots, |row| row.child(dots))
            .child(next)
            .into_any_element()
    }
}

// ---- the first screen's sticker --------------------------------------------------------------

/// How long the sticker takes to drop and peel: once, then nothing asks for another frame.
pub const HERO: Duration = Duration::from_millis(1500);
/// `HERO` in milliseconds, for the tween.
pub const HERO_MS: f32 = 1500.;

/// One frame of screen 1 (`onboarding.html`'s `frame(t)`): the drop, the shadow landing, the peel,
/// and the copy rising in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeroFrame {
    /// The drop, in box units (negative is above where it lands).
    pub drop: f32,
    pub scale: f32,
    pub opacity: f32,
    /// The shadow's offset in box units, and its strength.
    pub shadow: (f32, f32),
    pub shadow_alpha: f32,
    /// The chord (`mark::EDGE` uncut to `mark::CHORD`) and the flap's lift.
    pub chord: f32,
    pub lift: f32,
    pub shade_alpha: f32,
    /// Each line of copy: 0 (not yet) to 1 (in place).
    pub copy: [f32; 3],
}

fn clamp01(x: f32) -> f32 {
    x.clamp(0., 1.)
}

fn out_back(x: f32) -> f32 {
    let s = 1.4;
    let x = x - 1.;
    x * x * ((s + 1.) * x + s) + 1.
}

fn in_out_cubic(x: f32) -> f32 {
    if x < 0.5 {
        4. * x * x * x
    } else {
        1. - (-2. * x + 2.).powi(3) / 2.
    }
}

fn out_cubic(x: f32) -> f32 {
    1. - (1. - x).powi(3)
}

/// The frame at `t` milliseconds; past `HERO_MS` it is the settled frame.
pub fn hero_frame(t: f32) -> HeroFrame {
    let t = t.clamp(0., HERO_MS);
    let d = clamp01(t / 560.);
    let land = clamp01((t - 200.) / 400.);
    let p = in_out_cubic(clamp01((t - 640.) / 820.));
    let line = |start: f32| out_cubic(clamp01((t - start) / 420.));
    HeroFrame {
        drop: -70. * (1. - out_back(d)),
        scale: 1.07 - 0.07 * out_cubic(d),
        opacity: clamp01(t / 240.),
        shadow: (4. + 10. * land, 6. + 16. * land),
        shadow_alpha: 0.30 * land,
        chord: mark::EDGE - (mark::EDGE - mark::CHORD) * p,
        lift: 0.7 + 0.3 * p,
        shade_alpha: 0.20 * p,
        copy: [line(260.), line(380.), line(1060.)],
    }
}

/// The frame GPUI's animation value (`with_animation`, 0 to 1, linear) stands for.
pub fn hero_at(delta: f32) -> HeroFrame {
    hero_frame(delta * HERO_MS)
}

/// Where the drop and the peel end: the frame screen 1 rests on.
pub fn settled_hero() -> HeroFrame {
    hero_frame(HERO_MS)
}

/// The frame screen 1 draws at the animation value `delta`. With "reduce motion" on (`still`) it is
/// the settled frame whatever the value, and the page starts no animation for it at all.
pub fn hero_shown(still: bool, delta: f32) -> HeroFrame {
    if still {
        settled_hero()
    } else {
        hero_at(delta)
    }
}

/// The paper of the sticker and its back, on screen 1 (STYLE.md: Paper, Flap).
fn hero_colours() -> (Stops, Stops) {
    (
        Stops::new(hex(mark::PAPER_HI), hex(mark::PAPER_LO)),
        Stops::new(hex(0x5b82ff), hex(0xb4c8ff)),
    )
}

/// Paints the sticker of `f` in `bounds` (the 440-point stage).
fn paint_hero(window: &mut Window, bounds: Bounds<Pixels>, f: &HeroFrame) {
    let place = mark::Place::of(bounds);
    let p = mark::peel(f.chord, f.lift);
    let (paper, back) = hero_colours();
    let (body_angle, flap_angle) = mark::angles();
    let at = mark::Lift {
        dx: 0.,
        dy: f.drop,
        scale: f.scale,
    };
    let shadow = mark::Lift {
        dx: f.shadow.0 * f.scale,
        dy: f.drop + f.shadow.1 * f.scale,
        scale: f.scale,
    };
    let fade = |s: Stops| Stops::new(s.from.opacity(f.opacity), s.to.opacity(f.opacity));
    // A flat, offset copy of the body (no blur), then the body, the shade under the flap, the flap.
    mark::paint_body(
        window,
        &place,
        &p,
        &shadow,
        hex(0x0b1660).opacity(f.shadow_alpha * f.opacity),
    );
    mark::paint_body(
        window,
        &place,
        &p,
        &at,
        mark::gradient(body_angle, fade(paper)),
    );
    mark::paint_fold(
        window,
        &place,
        &p,
        p.shade,
        &at,
        hex(0x5a4a2e).opacity(f.shade_alpha * f.opacity),
    );
    mark::paint_fold(
        window,
        &place,
        &p,
        p.control,
        &at,
        mark::gradient(flap_angle, fade(back)),
    );
}

/// The preview's mark (`onboarding.html`'s `drawMock`): the appearance's mark with Spaces off; with
/// them on, the flap takes the chosen colour (lighter on a light surface).
pub fn preview_mark(accent: u8, dark: bool) -> MarkColours {
    let base = mark::colours(dark);
    if accent == 0 {
        return base;
    }
    let c = accent_swatch(accent);
    MarkColours {
        body: base.body,
        flap: if dark {
            Stops::new(c, toward_white(c, 0.3))
        } else {
            Stops::new(toward_white(c, 0.25), toward_white(c, 0.7))
        },
    }
}

/// `c` moved `by` (0 to 1) of the way to white.
fn toward_white(c: Hsla, by: f32) -> Hsla {
    let r = Rgba::from(c);
    Rgba {
        r: r.r + (1. - r.r) * by,
        g: r.g + (1. - r.g) * by,
        b: r.b + (1. - r.b) * by,
        a: 1.,
    }
    .into()
}

/// The fact card's peel corner (30 points, bottom right): the ground over the card's corner, the
/// shade, then the flap, each a chord closed by a quadratic curve.
fn peel_corner(look: &Look) -> AnyElement {
    let (ground, shade, flap) = (look.page, look.shade, look.corner);
    canvas(
        |_, _: &mut Window, _: &mut App| {},
        move |bounds, (), window, _| {
            let o = bounds.origin;
            let at = |x: f32, y: f32| point(o.x + px(x), o.y + px(y));
            let mut under = PathBuilder::fill();
            under.move_to(at(0., 30.));
            under.line_to(at(30., 0.));
            under.line_to(at(30., 30.));
            under.close();
            if let Ok(path) = under.build() {
                window.paint_path(path, ground);
            }
            for (control, fill) in [(2., shade), (6., flap)] {
                let mut fold = PathBuilder::fill();
                fold.move_to(at(0., 30.));
                fold.line_to(at(30., 0.));
                fold.curve_to(at(0., 30.), at(control, control));
                fold.close();
                if let Ok(path) = fold.build() {
                    window.paint_path(path, fill);
                }
            }
        },
    )
    .absolute()
    .right_0()
    .bottom_0()
    .size(px(30.))
    .into_any_element()
}

// ---- the screens ------------------------------------------------------------------------------

/// How screen 3 is laid out: the width of a fact card, and whether the bookmark panel is beside
/// the 2 by 2 cards. Without the panel the cards take its room.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightLayout {
    pub card_w: f32,
    pub panel: bool,
}

/// The width the cards (and the panel) fill: the frame between its margins.
const LIGHT_W: f32 = FRAME_W - 2. * MARGIN;
const CARD_GAP: f32 = 16.;
const PANEL_W: f32 = 256.;
const PANEL_GAP: f32 = 24.;

/// Screen 3 with the bookmark step offered (`WelcomeModel::offer_bookmarks`) or not.
pub fn light_layout(offer_bookmarks: bool) -> LightLayout {
    let beside = if offer_bookmarks {
        PANEL_W + PANEL_GAP
    } else {
        0.
    };
    LightLayout {
        card_w: (LIGHT_W - beside - CARD_GAP) / 2.,
        panel: offer_bookmarks,
    }
}

/// The copy, exactly as `onboarding.html` has it.
pub mod copy {
    pub const HELLO: &str = "Hello. This is Emblem.";
    pub const HELLO_LEAD: &str = "A small browser that sits lightly on your Mac.";
    pub const HELLO_SUB: &str = "It\u{2019}s open source, so you can always lift the corner.";
    pub const YOURS: &str = "Make it yours";
    pub const YOURS_LEAD: &str = "You can change both later in Settings.";
    pub const TABS: &str = "Tabs";
    pub const SIDE: &str = "Down the side";
    pub const TOP: &str = "Along the top";
    pub const SPACES: &str = "Spaces";
    pub const SPACES_HINT: &str =
        "Spaces keep groups of tabs apart, each with its own colour. This also turns on profiles.";
    pub const COLOUR: &str = "Colour of your first Space";
    pub const COLOUR_AFTER: &str = ". Your first Space takes this colour.";
    pub const MOTION: &str = "Moving between Spaces";

    /// The short name on a motion's chip (the Settings page has the long ones).
    pub fn motion_name(motion: emblem_blueprint::SpaceMotion) -> &'static str {
        use emblem_blueprint::SpaceMotion;
        match motion {
            SpaceMotion::None => "None",
            SpaceMotion::Slide => "Slide",
            SpaceMotion::Fade => "Fade",
            SpaceMotion::Follow => "Follow",
        }
    }
    pub const PREVIEW: &str = "Preview";
    pub const LIGHT: &str = "Light on your Mac, quiet about you";
    pub const LIGHT_LEAD: &str = "Emblem does this from the first tab. Nothing to set up.";
    pub const FACTS: [(&str, &str); 4] = [
        (
            "About 18 MB",
            "That\u{2019}s the whole app. Its own memory stays around 75 to 90 MB.",
        ),
        (
            "Tabs that sleep",
            "Only the front tab and a few recent ones stay live. Restore 50 tabs and one loads.",
        ),
        (
            "Ads stopped early",
            "Ads and trackers are blocked before they load.",
        ),
        (
            "Private stays private",
            "Private tabs write nothing to disk.",
        ),
    ];
    pub const BRING: &str = "Bring your bookmarks";
    pub const OPTIONAL: &str = "Optional";
    pub const EXPORT_THEM: &str =
        "Export them from your old browser as an HTML file, then pick it here.";
    pub const CHOOSE: &str = "Choose file\u{2026}";
    pub const READY: &str = "Ready to bring these in.";
    pub const IMPORT: &str = "Import";
    pub const IMPORTING: &str = "Importing\u{2026}";
    pub const CHOOSE_ANOTHER: &str = "Choose another";
    pub const FIND_THEM: &str = "Find them in the address field and on the Bookmarks page.";
    pub const NOT_AN_EXPORT: &str =
        "This file isn\u{2019}t a bookmarks export. Pick the HTML file your old browser saved.";
    pub const CHOOSE_ANOTHER_FILE: &str = "Choose another file\u{2026}";
    pub const NEXT: &str = "Next";
    pub const START: &str = "Start browsing";
    pub const BACK: &str = "Back";
    pub const SKIP: &str = "Skip";

    /// "Imported 214 bookmarks" (one bookmark: "Imported 1 bookmark").
    pub fn imported(count: usize) -> String {
        if count == 1 {
            "Imported 1 bookmark".to_owned()
        } else {
            format!("Imported {count} bookmarks")
        }
    }

    /// Screen 1 lead worded for macOS (`pc == false`) or Windows (`pc == true`, parity `D-20`).
    pub const fn hello_lead(pc: bool) -> &'static str {
        crate::ui::os_copy::for_pc(pc).welcome_hello_lead
    }

    /// Screen 3 title worded for macOS (`pc == false`) or Windows (`pc == true`, parity `D-20`).
    pub const fn light_title(pc: bool) -> &'static str {
        crate::ui::os_copy::for_pc(pc).welcome_light_title
    }
}

/// Does the page take the keyboard now? When a Welcome tab appears (or another one is shown), and
/// when the window sent the keyboard "to the page" (GPUI focus on the slot) while the page does not
/// have it (`newtab::wants_keyboard`'s rule).
pub fn wants_keyboard(
    before: Option<TabId>,
    now: Option<TabId>,
    slot_focused: bool,
    page_focused: bool,
) -> bool {
    now.is_some() && (before != now || (slot_focused && !page_focused))
}

/// A heading, a lead or a line of body text.
fn text(
    size: f32,
    line: f32,
    weight: FontWeight,
    colour: Hsla,
    words: impl Into<SharedString>,
) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(line))
        .font_weight(weight)
        .text_color(colour)
        .child(words.into())
}

impl WelcomePage {
    /// Screen 1: the sticker drops onto the field and its edge peels up once (`HERO`, then no more
    /// frames), and the copy rises in. With "reduce motion" on it is drawn settled, with no
    /// animation.
    fn hello(&self) -> AnyElement {
        let screen = div().absolute().size_full();
        if self.still {
            return hello_screen(screen, hero_shown(true, 1.)).into_any_element();
        }
        screen
            .with_animation(
                ("welcome-hero", self.hello_shown),
                Animation::new(HERO),
                |screen, delta| hello_screen(screen, hero_shown(false, delta)),
            )
            .into_any_element()
    }
    /// One segment of the Tabs control, with its little window glyph.
    fn segment(
        &self,
        control: Control,
        id: &'static str,
        label: &'static str,
        chosen: bool,
        look: &Look,
        cx: &mut Context<WelcomePage>,
    ) -> AnyElement {
        let ink = if chosen { look.ink } else { look.dim };
        let bar = if control == Control::Side {
            div()
                .absolute()
                .left(px(2.))
                .top(px(2.))
                .bottom(px(2.))
                .w(px(3.))
        } else {
            div()
                .absolute()
                .left(px(2.))
                .right(px(2.))
                .top(px(2.))
                .h(px(2.5))
        };
        let glyph = div()
            .relative()
            .flex_none()
            .w(px(16.))
            .h(px(12.))
            .rounded(px(3.))
            .border(px(1.5))
            .border_color(ink)
            .child(bar.rounded(px(1.)).bg(ink));
        let (hover, press, ink_hover) = (look.hover, look.pressed, look.ink);
        let mut body = div()
            .id(id)
            .w_full()
            .h(px(34.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .rounded(px(7.))
            .text_size(px(13.))
            .text_color(ink)
            .cursor_pointer()
            .child(glyph)
            .child(label);
        body = if chosen {
            body.bg(look.selected)
                .font_weight(FontWeight::SEMIBOLD)
                .border_1()
                .border_color(look.edge)
        } else {
            body.font_weight(FontWeight::MEDIUM)
                .hover(move |s| s.bg(hover).text_color(ink_hover))
                .active(move |s| s.bg(press))
        };
        div()
            .flex_1()
            .child(self.control(control, id, Ring::new(7., look.accent, look.page), body, cx))
            .into_any_element()
    }

    /// The Spaces switch: Settings' own (36 x 20, the knob at 2 or 18).
    fn switch(&self, look: &Look, cx: &mut Context<WelcomePage>) -> AnyElement {
        let on = self.model.spaces;
        let off_hover = hex(if look.dark { 0x525258 } else { 0xcdcdd4 });
        let on_hover = look.accent_hover;
        let body = div()
            .id("welcome-switch")
            .relative()
            .w(px(36.))
            .h(px(20.))
            .rounded(px(10.))
            .bg(if on { look.accent } else { look.pressed })
            .cursor_pointer()
            .hover(move |s| s.bg(if on { on_hover } else { off_hover }))
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(if on { 18. } else { 2. }))
                    .size(px(16.))
                    .rounded(px(8.))
                    .bg(look.page),
            );
        self.control(
            Control::Spaces,
            "welcome-switch",
            Ring::new(10., look.accent, look.page),
            body,
            cx,
        )
    }

    /// The eight swatches, the chosen one ringed in its own colour (and the accent ring outside
    /// that when Tab put the keyboard on it).
    fn swatches(&self, look: &Look, cx: &mut Context<WelcomePage>) -> AnyElement {
        let chosen = self.model.accent;
        let keyboard = self.focused == Some(Control::Swatch);
        let mut row = div().flex().gap(px(10.)).pt(px(4.)).pl(px(4.));
        for a in 0..8_u8 {
            let colour = accent_swatch(a);
            let on = a == chosen;
            let ring = if on { colour } else { colour.opacity(0.) };
            let rule = look.rule;
            let outer = if on && keyboard {
                look.accent
            } else {
                look.accent.opacity(0.)
            };
            let dot = div()
                .id(("welcome-swatch", usize::from(a)))
                .size(px(38.))
                .m(px(-6.))
                .rounded_full()
                .border_2()
                .border_color(outer)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(
                    div()
                        .size(px(34.))
                        .rounded_full()
                        .border_2()
                        .border_color(ring)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(26.)).rounded_full().bg(colour)),
                )
                .when(!on, move |d| d.hover(move |s| s.border_color(rule)))
                .on_click(cx.listener(guarded(
                    move |this: &mut WelcomePage, _: &ClickEvent, _, cx| {
                        this.focused = None;
                        this.set_accent(a, cx);
                    },
                )));
            row = row.child(dot);
        }
        let name = SPACE_ACCENT_NAMES
            .get(usize::from(chosen))
            .copied()
            .unwrap_or_default();
        div()
            .mt(px(18.))
            .child(text(12., 16., FontWeight::SEMIBOLD, look.dim, copy::COLOUR).mb(px(8.)))
            .child(row)
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .text_size(px(12.))
                    .text_color(look.dim)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(look.ink)
                            .child(name),
                    )
                    .child(copy::COLOUR_AFTER),
            )
            .into_any_element()
    }

    /// How the sidebar moves between Spaces: four short choices in one track, the chosen one
    /// lit (and ringed when Tab put the keyboard on the row), and a line under it that says
    /// what the chosen one looks like (`SpaceMotion::blurb`).
    fn motions(&self, look: &Look, cx: &mut Context<WelcomePage>) -> AnyElement {
        let chosen = self.model.motion;
        let keyboard = self.focused == Some(Control::Motion);
        let (hover, press, ink_hover) = (look.hover, look.pressed, look.ink);
        let mut track = div()
            .flex()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(10.))
            .bg(look.track)
            .border_1()
            .border_color(if keyboard { look.accent } else { look.edge });
        for (at, motion) in SpaceMotion::ALL.into_iter().enumerate() {
            let on = motion == chosen;
            let mut chip = div()
                .id(("welcome-motion", at))
                .flex_1()
                .h(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .text_size(px(13.))
                .text_color(if on { look.ink } else { look.dim })
                .cursor_pointer()
                .child(copy::motion_name(motion));
            chip = if on {
                chip.bg(look.selected)
                    .font_weight(FontWeight::SEMIBOLD)
                    .border_1()
                    .border_color(look.edge)
            } else {
                chip.font_weight(FontWeight::MEDIUM)
                    .hover(move |s| s.bg(hover).text_color(ink_hover))
                    .active(move |s| s.bg(press))
            };
            track = track.child(chip.on_click(cx.listener(guarded(
                move |this: &mut WelcomePage, _: &ClickEvent, _, cx| {
                    this.focused = None;
                    this.set_motion(motion, cx);
                },
            ))));
        }
        div()
            .mt(px(18.))
            .child(text(12., 16., FontWeight::SEMIBOLD, look.dim, copy::MOTION).mb(px(8.)))
            .child(track)
            .child(text(12., 16., FontWeight::NORMAL, look.dim, chosen.blurb()).mt(px(8.)))
            .into_any_element()
    }

    /// Screen 2: the choices on the left, the live preview on the right.
    fn make_it_yours(&self, look: &Look, cx: &mut Context<WelcomePage>) -> AnyElement {
        let side = self.model.tabs == TabsPosition::Left;
        let tabs = div()
            .mt(px(28.))
            .child(text(12., 16., FontWeight::SEMIBOLD, look.dim, copy::TABS).mb(px(8.)))
            .child(
                div()
                    .flex()
                    .gap(px(2.))
                    .p(px(3.))
                    .rounded(px(10.))
                    .bg(look.track)
                    .border_1()
                    .border_color(look.edge)
                    .child(self.segment(Control::Side, "welcome-side", copy::SIDE, side, look, cx))
                    .child(self.segment(Control::Top, "welcome-top", copy::TOP, !side, look, cx)),
            );
        let mut spaces = div()
            .mt(px(28.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(text(13., 18., FontWeight::SEMIBOLD, look.ink, copy::SPACES))
                    .child(self.switch(look, cx)),
            )
            .child(text(13., 18., FontWeight::NORMAL, look.dim, copy::SPACES_HINT).mt(px(6.)));
        if self.model.spaces {
            spaces = spaces
                .child(self.swatches(look, cx))
                .child(self.motions(look, cx));
        }
        div()
            .absolute()
            .size_full()
            .bg(look.page)
            .child(
                div()
                    .absolute()
                    .left(px(MARGIN))
                    .top(px(88.))
                    .w(px(328.))
                    .child(text(28., 34., FontWeight::BOLD, look.ink, copy::YOURS))
                    .child(
                        text(15., 22., FontWeight::NORMAL, look.dim, copy::YOURS_LEAD).mt(px(8.)),
                    )
                    .child(tabs)
                    .child(spaces),
            )
            .child(
                text(12., 16., FontWeight::SEMIBOLD, look.dim, copy::PREVIEW)
                    .absolute()
                    .left(px(432.))
                    .top(px(88.)),
            )
            .child(self.preview(look))
            .into_any_element()
    }

    /// The live preview: a small window with the chosen tab position and colour.
    fn preview(&self, look: &Look) -> AnyElement {
        let accent = if self.model.spaces {
            self.model.accent
        } else {
            0
        };
        let window = mock_window(
            self.model.tabs == TabsPosition::Left,
            self.model.spaces,
            accent,
            look,
        );
        // It cross-fades (200 ms, once) when a choice changed it; not with "reduce motion" on.
        if self.changes == 0 || self.still {
            return window.into_any_element();
        }
        window
            .with_animation(
                ("welcome-preview", self.changes),
                Animation::new(Duration::from_millis(200)),
                |w, delta| w.opacity(0.25 + 0.75 * delta),
            )
            .into_any_element()
    }

    /// Screen 3: four facts and, where a file can be picked, the bookmark step.
    fn light(&self, look: &Look, cx: &mut Context<WelcomePage>) -> AnyElement {
        let layout = light_layout(self.model.offer_bookmarks);
        let facts = div()
            .absolute()
            .left(px(MARGIN))
            .top(px(188.))
            .w(px(2. * layout.card_w + CARD_GAP))
            .flex()
            .flex_wrap()
            .gap(px(CARD_GAP))
            .children(copy::FACTS.iter().zip([0_u16, 60, 120, 180]).map(
                |((title, body), delay)| {
                    let card = fact_card(title, body, layout.card_w, look);
                    if self.still {
                        return card.into_any_element();
                    }
                    // Each card rises once (360 ms) when the screen appears, 60 ms after the one
                    // before it.
                    let span = 360. + f32::from(delay);
                    card.with_animation(
                        (
                            SharedString::from(format!("welcome-fact-{delay}")),
                            self.light_shown,
                        ),
                        Animation::new(Duration::from_millis(360 + u64::from(delay))),
                        move |card, delta| {
                            let x = out_cubic(clamp01((delta * span - (span - 360.)) / 360.));
                            card.opacity(x).top(px(8. * (1. - x)))
                        },
                    )
                    .into_any_element()
                },
            ));
        div()
            .absolute()
            .size_full()
            .bg(look.page)
            .child(
                div()
                    .absolute()
                    .left(px(MARGIN))
                    .top(px(84.))
                    .w(px(560.))
                    .child(text(
                        28.,
                        34.,
                        FontWeight::BOLD,
                        look.ink,
                        copy::light_title(crate::ui::os_copy::IS_WINDOWS),
                    ))
                    .child(
                        text(15., 22., FontWeight::NORMAL, look.dim, copy::LIGHT_LEAD).mt(px(8.)),
                    ),
            )
            .child(facts)
            .when(layout.panel, |screen| {
                screen.child(self.import_panel(look, cx))
            })
            .into_any_element()
    }

    /// Bring your bookmarks: one of the five steps of `BookmarkStep`.
    fn import_panel(&self, look: &Look, cx: &mut Context<WelcomePage>) -> AnyElement {
        let top = div()
            .flex()
            .items_end()
            .justify_between()
            .child(text(15., 20., FontWeight::SEMIBOLD, look.ink, copy::BRING))
            .child(text(11., 15., FontWeight::NORMAL, look.dim, copy::OPTIONAL));
        let say = |words: &'static str| {
            text(13., 18., FontWeight::NORMAL, look.dim, words)
                .mt(px(6.))
                .mb(px(16.))
        };
        let actions = || div().flex().gap(px(8.)).items_center();
        let mut panel = div()
            .absolute()
            .left(px(FRAME_W - MARGIN - PANEL_W))
            .top(px(188.))
            .w(px(PANEL_W))
            .h(px(264.))
            .pt(px(18.))
            .px(px(20.))
            .pb(px(20.))
            .rounded(px(10.))
            .border_1()
            .border_color(look.rule)
            .child(top);
        panel = match &self.model.bookmarks {
            BookmarkStep::Idle => {
                panel
                    .child(say(copy::EXPORT_THEM))
                    .child(actions().child(self.secondary(
                        Control::Choose,
                        "welcome-choose",
                        copy::CHOOSE,
                        look,
                        cx,
                    )))
            }
            BookmarkStep::Picked { name } | BookmarkStep::Importing { name } => {
                let busy = matches!(self.model.bookmarks, BookmarkStep::Importing { .. });
                let import = self.primary(
                    Button {
                        control: Control::Import,
                        id: "welcome-import",
                        label: if busy { copy::IMPORTING } else { copy::IMPORT },
                        small: true,
                        enabled: !busy,
                        brand: false,
                    },
                    look,
                    cx,
                );
                let another = if busy {
                    text(12., 16., FontWeight::MEDIUM, look.dim, copy::CHOOSE_ANOTHER)
                        .px(px(10.))
                        .opacity(0.4)
                        .into_any_element()
                } else {
                    self.text_button(
                        Control::ChooseAnother,
                        "welcome-another",
                        copy::CHOOSE_ANOTHER,
                        false,
                        look,
                        cx,
                    )
                };
                panel
                    .child(say(copy::READY))
                    .child(file_row(name, look))
                    .child(actions().child(import).child(another))
            }
            BookmarkStep::Done { count } => panel.child(
                div()
                    .mt(px(14.))
                    .flex()
                    .gap(px(10.))
                    .items_start()
                    .child(tick(look))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(text(
                                15.,
                                20.,
                                FontWeight::SEMIBOLD,
                                look.ink,
                                copy::imported(*count),
                            ))
                            .child(
                                text(13., 18., FontWeight::NORMAL, look.dim, copy::FIND_THEM)
                                    .mt(px(4.)),
                            ),
                    ),
            ),
            BookmarkStep::Failed { name } => panel
                .child(say(copy::EXPORT_THEM))
                .child(file_row(name, look))
                .child(
                    text(12., 17., FontWeight::NORMAL, look.warn, copy::NOT_AN_EXPORT)
                        .mt(px(-2.))
                        .mb(px(14.)),
                )
                .child(actions().child(self.secondary(
                    Control::Choose,
                    "welcome-choose",
                    copy::CHOOSE_ANOTHER_FILE,
                    look,
                    cx,
                ))),
        };
        panel.into_any_element()
    }
}

/// Screen 1 drawn at frame `f`: the sticker on its stage and the three lines of copy.
fn hello_screen(screen: Div, f: HeroFrame) -> Div {
    let line = |at: usize| f.copy.get(at).copied().unwrap_or(1.);
    let rise = |d: Div, x: f32| d.opacity(x).relative().top(px(10. * (1. - x)));
    let lead = text(
        17.,
        24.,
        FontWeight::NORMAL,
        hex_a(PAPER, 0.92),
        copy::hello_lead(crate::ui::os_copy::IS_WINDOWS),
    );
    let sub = text(
        17.,
        24.,
        FontWeight::NORMAL,
        hex_a(PAPER, 0.70),
        copy::HELLO_SUB,
    );
    screen
        .child(
            canvas(
                |_, _: &mut Window, _: &mut App| {},
                move |bounds, (), window, _| paint_hero(window, bounds, &f),
            )
            .absolute()
            .left(px(36.))
            .top(px(76.))
            .size(px(440.)),
        )
        .child(
            div()
                .absolute()
                .left(px(504.))
                .top(px(226.))
                .w(px(400.))
                .child(rise(
                    text(40., 44., FontWeight::BOLD, hex(PAPER), copy::HELLO),
                    line(0),
                ))
                .child(rise(lead.mt(px(16.)), line(1)))
                .child(rise(sub.mt(px(6.)), line(2))),
        )
}

/// One fact card (2 by 2, `w` wide, 124 points tall).
fn fact_card(title: &'static str, body: &'static str, w: f32, look: &Look) -> Div {
    div()
        .relative()
        .w(px(w))
        .h(px(124.))
        .pt(px(18.))
        .px(px(20.))
        .rounded(px(10.))
        .bg(look.track)
        .border_1()
        .border_color(look.edge)
        .child(text(17., 22., FontWeight::SEMIBOLD, look.ink, title))
        .child(
            text(13., 18., FontWeight::NORMAL, look.dim, body)
                .mt(px(6.))
                .pr(px(18.)),
        )
        .child(peel_corner(look))
}

/// The picked file: a page glyph and the name, cut with an ellipsis.
fn file_row(name: &str, look: &Look) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(40.))
        .px(px(10.))
        .mb(px(12.))
        .rounded(px(8.))
        .bg(look.track)
        .border_1()
        .border_color(look.edge)
        .child(file_glyph(look))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(look.ink)
                .child(name.to_owned()),
        )
        .into_any_element()
}

/// A page with three lines on it.
fn file_glyph(look: &Look) -> AnyElement {
    let line = |w: f32| div().h(px(1.5)).w(px(w)).rounded(px(1.)).bg(look.rule);
    div()
        .flex_none()
        .w(px(16.))
        .h(px(20.))
        .rounded(px(2.5))
        .border(px(1.5))
        .border_color(look.dim)
        .bg(look.page)
        .pt(px(4.))
        .px(px(2.5))
        .flex()
        .flex_col()
        .gap(px(1.5))
        .child(line(8.))
        .child(line(8.))
        .child(line(5.))
        .into_any_element()
}

/// The import's tick: an accent disc with a check.
fn tick(look: &Look) -> AnyElement {
    div()
        .flex_none()
        .size(px(20.))
        .rounded_full()
        .bg(look.accent)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .font_weight(FontWeight::BOLD)
        .text_color(look.on_accent)
        .child("\u{2713}")
        .into_any_element()
}

/// Window chrome drawn by the Screen 2 live preview (parity `D-20`, closes `B-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewChrome {
    /// macOS: three traffic-light circles at top-left; top-tab strip starts at `left = 78`. With the
    /// sidebar layout the Peel mark, the name and a chevron follow the lights (the header button of
    /// `sidebar::header_button`).
    Mac,
    /// Windows: compact Peel button at top-left and three caption glyphs (`—`, `□`, `×`) at
    /// top-right; top-tab strip sits between them.
    Windows,
}

impl PreviewChrome {
    pub const fn for_pc(pc: bool) -> PreviewChrome {
        if pc {
            PreviewChrome::Windows
        } else {
            PreviewChrome::Mac
        }
    }

    /// Top-tab strip `(left, right)` insets inside the 472-pt preview window.
    pub const fn top_strip_insets(self) -> (f32, f32) {
        match self {
            PreviewChrome::Mac => (78., 10.),
            PreviewChrome::Windows => (38., 68.),
        }
    }

    /// Does the sidebar layout's preview draw the header button (the Peel mark, the name and a
    /// chevron) at the top-left? Both OSes have it in the sidebar layout, as the real window does
    /// (it opens the App Menu); with the tabs on top the Mac has none, and Windows only its mark.
    pub const fn has_header_button(self, side: bool) -> bool {
        side
    }

    /// Widths of the three preview tabs in the top-tab strip (Mac keeps the design's 120/104/104;
    /// Windows uses 112/96/96 to clear the right-hand caption glyphs).
    pub const fn top_tab_widths(self) -> [f32; 3] {
        match self {
            PreviewChrome::Mac => [120., 104., 104.],
            PreviewChrome::Windows => [112., 96., 96.],
        }
    }
}

/// The preview window of screen 2 (`onboarding.html`'s `drawMock`): the tints of
/// `theme::frame_colours`, the neutral frame with Spaces off, and OS-native window chrome.
fn mock_window(side: bool, spaces: bool, accent: u8, look: &Look) -> Div {
    mock_window_with(
        side,
        spaces,
        accent,
        PreviewChrome::for_pc(crate::ui::os_copy::IS_WINDOWS),
        look,
    )
}

fn mock_window_with(
    side: bool,
    spaces: bool,
    accent: u8,
    chrome: PreviewChrome,
    look: &Look,
) -> Div {
    let dark = look.dark;
    // The preview is of a new window: the style it opens in.
    let tint = frame_colours(accent, dark, Finish::CLASSIC);
    let tile = look.pressed;
    let tile_on = if accent == 0 {
        tile
    } else {
        accent_swatch(accent)
    };
    let sel = if dark {
        hsla(0., 0., 1., 0.08)
    } else {
        hsla(0., 0., 1., 0.95)
    };
    let card_fill = pick(NEUTRAL_CARD, dark);
    let bar = |w: f32, alpha: f32| {
        div()
            .h(px(5.))
            .w(px(w))
            .rounded(px(3.))
            .bg(look.ink.opacity(alpha))
    };
    let tab = move |selected: bool, w: f32, width: Option<f32>| {
        let mut row = div()
            .h(px(24.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(7.))
            .child(
                div()
                    .flex_none()
                    .size(px(12.))
                    .rounded(px(3.))
                    .bg(if selected { tile_on } else { tile }),
            )
            .child(bar(w, if selected { 0.34 } else { 0.18 }));
        if selected {
            row = row.bg(sel);
        }
        if let Some(width) = width {
            row = row.w(px(width)).flex_none();
        }
        row
    };
    let address = |fill: f32| {
        div()
            .h(px(24.))
            .rounded(px(7.))
            .bg(look.field)
            .border_1()
            .border_color(look.edge)
            .flex()
            .items_center()
            .px(px(8.))
            .child(
                div()
                    .h(px(5.))
                    .w(relative(fill))
                    .rounded(px(3.))
                    .bg(look.rule),
            )
    };
    let new_tab =
        |top: f32| {
            div()
                .absolute()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(top))
                .child(mark::mark_with(px(84.), preview_mark(accent, dark)))
                .child(
                    div()
                        .mt(px(18.))
                        .w(px(210.))
                        .h(px(30.))
                        .rounded(px(9.))
                        .bg(card_fill)
                        .flex()
                        .items_center()
                        .px(px(10.))
                        .child(
                            div()
                                .h(px(5.))
                                .w(relative(0.38))
                                .rounded(px(3.))
                                .bg(look.ink.opacity(0.2)),
                        ),
                )
                .child(
                    div().mt(px(18.)).flex().gap(px(12.)).children(
                        (0..4).map(|_| div().size(px(38.)).rounded(px(9.)).bg(card_fill)),
                    ),
                )
        };
    // The header button (`sidebar::header_button`, which opens the App Menu): the Peel mark, the name
    // (a bar here) and a chevron; the Mac's follows its lights, Windows' stands in their place.
    let chevron = || icon(Icon::ChevronDown, px(9.), look.dim);
    let top_left_chrome = match chrome {
        PreviewChrome::Mac => div()
            .absolute()
            .left(px(14.))
            .top(px(13.))
            .flex()
            .gap(px(6.))
            .children((0..3).map(|_| div().size(px(10.)).rounded(px(5.)).bg(tile))),
        PreviewChrome::Windows => div()
            .absolute()
            .left(px(12.))
            .top(px(11.))
            .flex()
            .items_center()
            .gap(px(5.))
            .child(mark::mark_with(px(14.), preview_mark(accent, dark)))
            .when(side, |d| d.child(bar(34., 0.28)).child(chevron())),
    };
    let mac_header = (chrome == PreviewChrome::Mac && chrome.has_header_button(side)).then(|| {
        div()
            .absolute()
            .left(px(62.))
            .top(px(11.))
            .flex()
            .items_center()
            .gap(px(5.))
            .child(mark::mark_with(px(14.), preview_mark(accent, dark)))
            .child(bar(34., 0.28))
            .child(chevron())
    });
    let win_captions = (chrome == PreviewChrome::Windows).then(|| {
        div()
            .absolute()
            .right(px(12.))
            .top(px(9.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(10.))
            .text_color(look.dim)
            .child("\u{2014}")
            .child("\u{25a1}")
            .child("\u{00d7}")
    });
    let mut window = div()
        .absolute()
        .left(px(432.))
        .top(px(112.))
        .w(px(472.))
        .h(px(384.))
        .rounded(px(12.))
        .overflow_hidden()
        .border_1()
        .border_color(look.edge)
        .shadow(vec![BoxShadow {
            color: hsla(0., 0., 0., if dark { 0.40 } else { 0.10 }),
            offset: point(px(0.), px(10.)),
            blur_radius: px(28.),
            spread_radius: px(0.),
            inset: false,
        }])
        .child(top_left_chrome)
        .children(mac_header);
    if side {
        let mut column = div()
            .absolute()
            .left(px(10.))
            .top(px(36.))
            .bottom(px(10.))
            .w(px(126.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(address(0.46).mb(px(8.)))
            .child(tab(true, 64., None))
            .child(tab(false, 52., None))
            .child(tab(false, 70., None))
            .child(tab(false, 44., None))
            .child(tab(false, 58., None));
        // The foot, as the real one: Downloads and Settings, then the Spaces' dots when Spaces is on.
        let mut foot = div()
            .mt_auto()
            .flex()
            .gap(px(7.))
            .items_center()
            .px(px(7.))
            .pb(px(4.))
            .child(icon(Icon::Download, px(11.), look.dim))
            .child(icon(Icon::Settings, px(11.), look.dim));
        if spaces {
            let current = accent_swatch(accent);
            foot = foot
                .child(div().w(px(3.)))
                .child(
                    div()
                        .size(px(15.))
                        .m(px(-3.5))
                        .rounded_full()
                        .border(px(1.5))
                        .border_color(current)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(8.)).rounded(px(4.)).bg(current)),
                )
                .children((0..2).map(|_| div().size(px(8.)).rounded(px(4.)).bg(tile)));
        }
        column = column.child(foot);
        window = window
            .bg(linear_gradient(
                180.,
                linear_color_stop(tint.sidebar_top, 0.),
                linear_color_stop(tint.sidebar_bottom, 1.),
            ))
            .child(column)
            .child(
                div()
                    .absolute()
                    .left(px(144.))
                    .right(px(10.))
                    .top(px(10.))
                    .bottom(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(look.edge)
                    .bg(tint.card)
                    .child(new_tab(64.)),
            )
            .children(win_captions);
    } else {
        let (strip_left, strip_right) = chrome.top_strip_insets();
        let [w1, w2, w3] = chrome.top_tab_widths();
        window = window
            .bg(pick(FRAME, dark))
            .child(
                div()
                    .absolute()
                    .left(px(strip_left))
                    .right(px(strip_right))
                    .top(px(7.))
                    .h(px(24.))
                    .flex()
                    .gap(px(4.))
                    .child(tab(true, 52., Some(w1)))
                    .child(tab(false, 44., Some(w2)))
                    .child(tab(false, 60., Some(w3))),
            )
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .right(px(10.))
                    .top(px(38.))
                    .child(address(0.22)),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(70.))
                    .bottom_0()
                    .border_t_1()
                    .border_color(look.rule)
                    .bg(pick(PAGE, dark))
                    .child(new_tab(52.)),
            )
            .children(win_captions);
    }
    window
}

impl Render for WelcomePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<WelcomePage>) -> impl IntoElement {
        self.sync(cx);
        if wants_keyboard(
            self.handed,
            self.tab,
            self.slot.is_focused(window),
            self.focus.is_focused(window),
        ) {
            self.handed = self.tab;
            cx.defer_in(window, |this, window, cx| {
                trampoline::guard(|| this.take_keyboard(window, cx));
            });
        }
        let look = Look::new(Theme::for_appearance(window.appearance()).dark);
        let brand = self.model.screen == Screen::Hello;
        let screen = match self.model.screen {
            Screen::Hello => self.hello(),
            Screen::MakeItYours => self.make_it_yours(&look, cx),
            Screen::Light => self.light(&look, cx),
        };
        // The slot's size as the last frame measured it (the design's before the first): a change
        // draws again once, with the new layout.
        let (slot_w, slot_h) = self.slot_size.get().unwrap_or((FRAME_W, FRAME_H));
        let l = page_layout(slot_w, slot_h);
        let measured = self.slot_size.clone();
        let me = cx.entity_id();
        let measure = canvas(
            move |bounds, window, _| {
                let now = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                if measured.get() != Some(now) {
                    measured.set(Some(now));
                    window.on_next_frame(move |_, cx| cx.notify(me));
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        // The design's 960 x 640 frame, in a box that scrolls when the slot is smaller.
        let frame = at(l.frame).id("welcome-frame").overflow_scroll().child(
            div()
                .relative()
                .flex_none()
                .w(px(FRAME_W))
                .h(px(FRAME_H))
                .child(screen),
        );
        let header = (l.scrolls && !brand).then(|| at(l.header).bg(look.page));
        let mut page = div()
            .id("welcome-page")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(guarded(
                |this: &mut WelcomePage, e: &KeyDownEvent, _, cx| this.key_down(e, cx),
            )))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(guarded(
                    |this: &mut WelcomePage, _: &MouseDownEvent, window, cx| {
                        this.take_keyboard(window, cx);
                    },
                )),
            )
            .relative()
            .size_full()
            .overflow_hidden()
            .child(measure);
        page = if brand {
            page.bg(linear_gradient(
                135.,
                linear_color_stop(look.field_hi, 0.),
                linear_color_stop(look.field_lo, 1.),
            ))
            .child(
                // The 160-degree veil that lights the field's top left (no radial gradient).
                div().absolute().size_full().bg(linear_gradient(
                    160.,
                    linear_color_stop(hsla(223. / 360., 1., 0.794, 0.26), 0.),
                    linear_color_stop(hsla(223. / 360., 1., 0.794, 0.), 0.46),
                )),
            )
        } else {
            page.bg(look.page)
        };
        page.child(frame)
            .children(header)
            .child(self.skip_button(&l, brand, &look, cx))
            .child(self.nav(&l, &look, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{BookmarkTree, Tab};
    use emblem_primitives::{Millis, SiteUrl, TabId};

    fn fresh() -> WelcomeModel {
        WelcomeModel::new(&Settings::default(), 0)
    }

    fn set(key: &str, value: Value) -> Cmd {
        (
            "settings.set".to_owned(),
            json!({ "key": key, "value": value }),
        )
    }

    fn accent(a: u8) -> Cmd {
        ("space.setAccent".to_owned(), json!({ "accent": a }))
    }

    // ---- the first-run rule ----

    #[test]
    fn a_new_profile_is_shown_welcome() {
        assert_eq!(first_run_decision(&ProfileFacts::default()), FirstRun::Show);
        assert_eq!(
            first_run_command(&ProfileFacts::default()),
            Some(("page.open", json!({ "page": "welcome" })))
        );
    }

    #[test]
    fn a_profile_with_data_and_no_marker_is_not() {
        // Review Focus 1: an upgrade never shows it.
        for facts in [
            ProfileFacts {
                has_session: true,
                ..ProfileFacts::default()
            },
            ProfileFacts {
                has_history: true,
                ..ProfileFacts::default()
            },
            ProfileFacts {
                has_bookmarks: true,
                ..ProfileFacts::default()
            },
        ] {
            assert_eq!(first_run_decision(&facts), FirstRun::Skip, "{facts:?}");
            assert_eq!(first_run_command(&facts), None, "{facts:?}");
        }
    }

    #[test]
    fn a_private_tab_is_never_the_first_run_host() {
        let facts = ProfileFacts {
            private: true,
            ..ProfileFacts::default()
        };
        assert_eq!(first_run_decision(&facts), FirstRun::Skip);
    }

    #[test]
    fn the_marker_stops_it_even_for_a_new_profile() {
        // Review Focus 3: the marker is set on open, so a crash right after does not loop it.
        let facts = ProfileFacts {
            welcome_shown: true,
            ..ProfileFacts::default()
        };
        assert_eq!(first_run_decision(&facts), FirstRun::Skip);
    }

    #[test]
    fn the_facts_are_read_from_the_state_and_the_session() {
        let mut state = BrowserState::default();
        assert_eq!(ProfileFacts::of(&state, None), ProfileFacts::default());
        // A session with no tab is no data (what a first launch is given).
        let empty = SessionDoc::from_json(br#"{"version":1,"tabs":[]}"#).unwrap();
        assert!(!ProfileFacts::of(&state, Some(&empty)).has_session);
        let one = SessionDoc::from_json(br#"{"version":1,"tabs":[{"url":"https://a.example/"}]}"#)
            .unwrap();
        assert!(ProfileFacts::of(&state, Some(&one)).has_session);

        state.settings.welcome_shown = true;
        assert!(ProfileFacts::of(&state, None).welcome_shown);

        let page = SiteUrl::parse("https://a.example/").unwrap();
        state.history.record(&page, "A", Millis(1));
        assert!(ProfileFacts::of(&state, None).has_history);

        let mut tree = BookmarkTree::new();
        assert!(
            !ProfileFacts {
                has_bookmarks: !tree.is_empty(),
                ..ProfileFacts::default()
            }
            .has_bookmarks
        );
        tree.new_folder(BookmarkTree::ROOT, "Mine").unwrap();
        state.bookmarks = tree;
        assert!(ProfileFacts::of(&state, None).has_bookmarks);

        let mut private = Tab::new(TabId(9), Millis(0));
        private.private = true;
        state.strip.tabs.push(private);
        state.strip.selected = Some(TabId(9));
        assert!(ProfileFacts::of(&state, None).private);
    }

    // ---- screens and choices ----

    #[test]
    fn the_page_starts_on_hello_with_the_settings_as_they_are() {
        let m = fresh();
        assert_eq!(m.screen, Screen::Hello);
        assert_eq!(m.tabs, TabsPosition::Left);
        assert!(!m.spaces);
        assert_eq!(m.bookmarks, BookmarkStep::Idle);
        // A person with tabs on top and Spaces on in Teal sees that.
        let mut s = Settings {
            tabs_position: TabsPosition::Top,
            ..Settings::default()
        };
        s.flags.spaces = true;
        let m = WelcomeModel::new(&s, 5);
        assert_eq!((m.tabs, m.spaces, m.accent), (TabsPosition::Top, true, 5));
        // Spaces on with the neutral colour: it stays as it is (Slate is one of the eight).
        let m = WelcomeModel::new(&s, 0);
        assert_eq!(m.accent, 0);
        // Spaces off: whatever is stored, the switch offers Blue.
        let m = WelcomeModel::new(&Settings::default(), 3);
        assert_eq!(m.accent, FIRST_ACCENT);
    }

    #[test]
    fn spaces_off_runs_no_flag_and_no_accent() {
        // Review Focus 5: Spaces off applies no accent and leaves `flags.spaces` false.
        let mut m = fresh();
        assert_eq!(m.next(), Next::default());
        assert_eq!(m.screen, Screen::MakeItYours);
        let applied = m.next();
        assert_eq!(m.screen, Screen::Light);
        assert_eq!(applied.run, [set("tabs_position", json!("left"))]);
        assert!(!applied.leave);
        let end = m.next();
        assert!(end.leave);
        assert_eq!(end.run, [set("tabs_position", json!("left"))]);
    }

    #[test]
    fn spaces_on_without_a_pick_applies_blue() {
        let mut m = fresh();
        m.next();
        m.set_tabs(TabsPosition::Top);
        m.set_spaces(true);
        assert_eq!(m.accent, FIRST_ACCENT);
        assert_eq!(
            m.next().run,
            [
                set("tabs_position", json!("top")),
                set("flags.spaces", json!(true)),
                accent(6),
                set("space_motion", json!("slide")),
            ]
        );
        // A pick wins, and survives the switch going off and on.
        let mut m = fresh();
        m.set_spaces(true);
        m.set_accent(2);
        m.set_spaces(false);
        m.set_spaces(true);
        assert_eq!(m.accent, 2);
        assert_eq!(m.commands_on_finish()[2], accent(2));
        m.set_accent(200);
        assert_eq!(m.accent, 7);
    }

    #[test]
    fn spaces_turned_off_after_an_earlier_next_are_turned_off_again() {
        let mut m = fresh();
        m.next();
        m.set_spaces(true);
        m.next();
        m.back();
        m.set_spaces(false);
        assert_eq!(
            m.next().run,
            [
                set("tabs_position", json!("left")),
                set("flags.spaces", json!(false))
            ]
        );
        // Applied off now: the end sends no flag.
        assert_eq!(m.next().run, [set("tabs_position", json!("left"))]);
    }

    #[test]
    fn skip_applies_nothing() {
        let mut m = fresh();
        m.next();
        m.set_tabs(TabsPosition::Top);
        m.set_spaces(true);
        // What `WelcomePage::skip` runs: the page's tab closes, nothing else (the engine run of it
        // is `profile_tests::skip_runs_no_choice_and_closes_the_welcome_tab`).
        assert_eq!(skip_commands(&m, TabId(3)), leave_commands(TabId(3)));
    }

    #[test]
    fn back_keeps_the_choices() {
        let mut m = fresh();
        m.back();
        assert_eq!(m.screen, Screen::Hello);
        m.next();
        m.set_tabs(TabsPosition::Top);
        m.set_spaces(true);
        m.set_accent(1);
        m.back();
        assert_eq!(m.screen, Screen::Hello);
        m.next();
        assert_eq!(m.screen, Screen::MakeItYours);
        assert_eq!((m.tabs, m.spaces, m.accent), (TabsPosition::Top, true, 1));
        m.next();
        m.back();
        assert_eq!(m.screen, Screen::MakeItYours);
        assert_eq!(Screen::Light.index(), 2);
    }

    #[test]
    fn the_import_step_moves_idle_picked_done_and_failed() {
        let mut m = fresh();
        // Nothing picked: Import does nothing.
        assert!(!m.import_started());
        assert_eq!(m.bookmarks, BookmarkStep::Idle);
        m.picked("bookmarks.html".to_owned());
        assert_eq!(
            m.bookmarks,
            BookmarkStep::Picked {
                name: "bookmarks.html".to_owned()
            }
        );
        assert!(m.import_started());
        assert_eq!(
            m.bookmarks,
            BookmarkStep::Importing {
                name: "bookmarks.html".to_owned()
            }
        );
        // A second press while it runs starts nothing.
        assert!(!m.import_started());
        m.import_finished(Some(214));
        assert_eq!(m.bookmarks, BookmarkStep::Done { count: 214 });
        // A file that is not a bookmarks export (Review Focus 6).
        m.picked("Reading list.txt".to_owned());
        assert!(m.import_started());
        m.import_finished(None);
        assert_eq!(
            m.bookmarks,
            BookmarkStep::Failed {
                name: "Reading list.txt".to_owned()
            }
        );
        // One that cannot be read says the same, and can be picked again.
        m.unreadable("locked.html".to_owned());
        assert_eq!(
            m.bookmarks,
            BookmarkStep::Failed {
                name: "locked.html".to_owned()
            }
        );
        m.picked("good.html".to_owned());
        assert!(matches!(m.bookmarks, BookmarkStep::Picked { .. }));
        // An answer that comes with nothing running changes nothing.
        m.import_finished(Some(3));
        assert!(matches!(m.bookmarks, BookmarkStep::Picked { .. }));
    }

    #[test]
    fn the_motion_of_the_sidebar_is_chosen_with_spaces_and_only_with_them() {
        // It starts as the settings have it, and an untouched choice is the stored value again.
        let stored = Settings {
            space_motion: SpaceMotion::Fade,
            ..Settings::default()
        };
        let mut m = WelcomeModel::new(&stored, 0);
        assert_eq!(m.motion, SpaceMotion::Fade);
        m.set_spaces(true);
        let run = m.commands_on_finish();
        assert_eq!(run.last(), Some(&set("space_motion", json!("fade"))));
        // A pick is sent after the colour, as the serde name `settings.set` takes.
        for (motion, value) in [
            (SpaceMotion::None, "none"),
            (SpaceMotion::Slide, "slide"),
            (SpaceMotion::Fade, "fade"),
            (SpaceMotion::Follow, "follow"),
        ] {
            m.set_motion(motion);
            let run = m.commands_on_finish();
            assert_eq!(run.last(), Some(&set("space_motion", json!(value))));
            assert_eq!(run[run.len() - 2], accent(FIRST_ACCENT));
        }
        // With Spaces off nothing about the motion is sent, whatever was picked.
        m.set_spaces(false);
        assert!(
            !m.commands_on_finish()
                .iter()
                .any(|(_, p)| p["key"] == "space_motion")
        );
        // Skip applies nothing.
        assert!(m.commands_on_skip().is_empty());
    }

    #[test]
    fn the_motion_row_is_one_stop_and_the_arrows_move_the_choice_round_it() {
        let mut m = fresh();
        m.next();
        assert!(
            !focus_order(&m).contains(&Control::Motion),
            "Spaces are off"
        );
        m.set_spaces(true);
        let order = focus_order(&m);
        let at = |c| order.iter().position(|o| *o == c).unwrap();
        assert_eq!(at(Control::Motion), at(Control::Swatch) + 1);
        assert_eq!(
            on_key(&m, Some(Control::Swatch), Key::Tab),
            Act::Focus(Control::Motion)
        );
        // Slide is the default; Right goes on round the four, Left back.
        assert_eq!(m.motion, SpaceMotion::Slide);
        assert_eq!(
            on_key(&m, Some(Control::Motion), Key::Right),
            Act::Motion(SpaceMotion::Fade)
        );
        assert_eq!(
            on_key(&m, Some(Control::Motion), Key::Left),
            Act::Motion(SpaceMotion::None)
        );
        m.set_motion(SpaceMotion::Follow);
        assert_eq!(
            on_key(&m, Some(Control::Motion), Key::Right),
            Act::Motion(SpaceMotion::None)
        );
        m.set_motion(SpaceMotion::None);
        assert_eq!(
            on_key(&m, Some(Control::Motion), Key::Left),
            Act::Motion(SpaceMotion::Follow)
        );
        // On the row the arrows are the row's: they do not turn the page.
        assert_ne!(on_key(&m, Some(Control::Motion), Key::Right), Act::Next);
        // Enter on it presses it (nothing happens: the chips are the controls).
        assert_eq!(
            on_key(&m, Some(Control::Motion), Key::Enter),
            Act::Press(Control::Motion)
        );
    }

    #[test]
    fn every_motion_has_a_chip_name_and_a_line_and_the_names_are_short() {
        for motion in SpaceMotion::ALL {
            let name = copy::motion_name(motion);
            assert!(!name.is_empty() && name.chars().count() <= 8, "{name}");
            assert!(motion.blurb().ends_with('.'));
            assert!(motion.blurb().chars().count() <= 70, "{}", motion.blurb());
        }
        let names: Vec<_> = SpaceMotion::ALL.map(copy::motion_name).to_vec();
        let unique: std::collections::BTreeSet<_> = names.iter().collect();
        assert_eq!(unique.len(), names.len());
    }

    // ---- the keyboard ----

    #[test]
    fn keyboard_left_right_enter_and_esc() {
        let mut m = fresh();
        // Hello: Right and Enter go on, Left does nothing, Esc skips.
        assert_eq!(on_key(&m, None, Key::Right), Act::Next);
        assert_eq!(on_key(&m, None, Key::Enter), Act::Next);
        assert_eq!(on_key(&m, None, Key::Left), Act::Nothing);
        assert_eq!(on_key(&m, None, Key::Escape), Act::Skip);
        assert_eq!(on_key(&m, Some(Control::Next), Key::Right), Act::Next);
        m.next();
        assert_eq!(on_key(&m, None, Key::Left), Act::Back);
        // A control with the keyboard keeps the arrows; Enter and Space press it.
        assert_eq!(on_key(&m, Some(Control::Top), Key::Right), Act::Nothing);
        assert_eq!(on_key(&m, Some(Control::Top), Key::Left), Act::Nothing);
        assert_eq!(
            on_key(&m, Some(Control::Top), Key::Enter),
            Act::Press(Control::Top)
        );
        assert_eq!(
            on_key(&m, Some(Control::Spaces), Key::Space),
            Act::Press(Control::Spaces)
        );
        assert_eq!(on_key(&m, None, Key::Space), Act::Nothing);
        assert_eq!(on_key(&m, Some(Control::Back), Key::Escape), Act::Skip);
        // On the swatch the arrows move the colour, round the row.
        m.set_spaces(true);
        m.set_accent(7);
        assert_eq!(
            on_key(&m, Some(Control::Swatch), Key::Right),
            Act::Accent(0)
        );
        m.set_accent(0);
        assert_eq!(on_key(&m, Some(Control::Swatch), Key::Left), Act::Accent(7));
        // The last screen: Right stays, Enter is Start browsing.
        m.next();
        assert_eq!(on_key(&m, None, Key::Right), Act::Nothing);
        assert_eq!(on_key(&m, None, Key::Enter), Act::Next);
        assert_eq!(on_key(&m, Some(Control::Next), Key::Enter), Act::Next);
        // GPUI's names.
        assert_eq!(key_of("right", false), Some(Key::Right));
        assert_eq!(key_of("tab", true), Some(Key::BackTab));
        assert_eq!(key_of("escape", false), Some(Key::Escape));
        assert_eq!(key_of("enter", true), None);
        assert_eq!(key_of("a", false), None);
    }

    #[test]
    fn focus_order_follows_the_screen() {
        let mut m = fresh();
        assert_eq!(focus_order(&m), [Control::Skip, Control::Next]);
        m.next();
        assert_eq!(
            focus_order(&m),
            [
                Control::Skip,
                Control::Side,
                Control::Top,
                Control::Spaces,
                Control::Back,
                Control::Next
            ]
        );
        m.set_spaces(true);
        assert!(focus_order(&m).contains(&Control::Swatch));
        // Tab walks it and wraps; Shift-Tab goes back; from nothing, the first or the last.
        assert_eq!(on_key(&m, None, Key::Tab), Act::Focus(Control::Skip));
        assert_eq!(on_key(&m, None, Key::BackTab), Act::Focus(Control::Next));
        assert_eq!(
            on_key(&m, Some(Control::Spaces), Key::Tab),
            Act::Focus(Control::Swatch)
        );
        assert_eq!(
            on_key(&m, Some(Control::Next), Key::Tab),
            Act::Focus(Control::Skip)
        );
        assert_eq!(
            on_key(&m, Some(Control::Skip), Key::BackTab),
            Act::Focus(Control::Next)
        );
        m.next();
        assert_eq!(
            focus_order(&m),
            [Control::Skip, Control::Choose, Control::Back, Control::Next]
        );
        m.picked("b.html".to_owned());
        assert_eq!(
            focus_order(&m),
            [
                Control::Skip,
                Control::Import,
                Control::ChooseAnother,
                Control::Back,
                Control::Next
            ]
        );
        m.import_started();
        assert_eq!(
            focus_order(&m),
            [Control::Skip, Control::Back, Control::Next]
        );
    }

    #[test]
    fn leaving_closes_the_page_and_lands_on_a_new_tab() {
        assert_eq!(
            leave_commands(TabId(4)),
            [("tab.close".to_owned(), json!({ "id": 4 }))]
        );
        // A blank tab is selected after the close: nothing more. A web page: a new tab.
        let blank = Tab::new(TabId(1), Millis(0));
        let mut web = Tab::new(TabId(2), Millis(0));
        web.url = Some(SiteUrl::parse("https://a.example/").unwrap());
        let mut strip = emblem_domain::Strip {
            tabs: vec![blank, web],
            selected: Some(TabId(1)),
            ..emblem_domain::Strip::default()
        };
        assert!(!needs_new_tab(&strip));
        strip.selected = Some(TabId(2));
        assert!(needs_new_tab(&strip));
        strip.selected = None;
        assert!(needs_new_tab(&strip));
    }

    #[test]
    fn the_page_takes_the_keyboard_when_it_appears_and_when_sent_to_the_page() {
        let (a, b) = (Some(TabId(1)), Some(TabId(2)));
        assert!(wants_keyboard(None, a, false, false));
        assert!(wants_keyboard(a, b, false, false));
        // Already handed for this tab: only when the window sent the keyboard to the page.
        assert!(!wants_keyboard(a, a, false, false));
        assert!(wants_keyboard(a, a, true, false));
        assert!(!wants_keyboard(a, a, true, true));
        // No Welcome tab shown: never.
        assert!(!wants_keyboard(a, None, true, false));
    }

    #[test]
    fn the_copy_is_the_designs_and_its_only_numbers_are_the_published_ones() {
        let design = include_str!("../../../../../docs/emblem/design/peel/onboarding.html");
        let mut all = vec![
            copy::HELLO,
            copy::HELLO_LEAD,
            copy::HELLO_SUB,
            copy::YOURS,
            copy::YOURS_LEAD,
            copy::SIDE,
            copy::TOP,
            copy::SPACES_HINT,
            copy::COLOUR,
            copy::COLOUR_AFTER,
            copy::LIGHT,
            copy::LIGHT_LEAD,
            copy::BRING,
            copy::EXPORT_THEM,
            copy::CHOOSE,
            copy::READY,
            copy::IMPORTING,
            copy::CHOOSE_ANOTHER_FILE,
            copy::FIND_THEM,
            copy::NOT_AN_EXPORT,
            copy::START,
        ];
        for (title, body) in copy::FACTS {
            all.extend([title, body]);
        }
        for line in &all {
            assert!(design.contains(line), "not in onboarding.html: {line}");
        }
        // The numbers: about 18 MB, 75 to 90 MB, 50 tabs (README's), and nothing else.
        let digits: Vec<String> = all
            .iter()
            .flat_map(|l| l.split(|c: char| !c.is_ascii_digit()))
            .filter(|d| !d.is_empty())
            .map(str::to_owned)
            .collect();
        assert_eq!(digits, ["18", "75", "90", "50"]);
        assert_eq!(copy::imported(214), "Imported 214 bookmarks");
        assert_eq!(copy::imported(1), "Imported 1 bookmark");
        // No "make default browser" in this release.
        assert!(!all.iter().any(|l| l.to_lowercase().contains("default")));
    }

    // ---- the peel ----

    #[test]
    fn the_peel_animation_has_a_fixed_end() {
        let end = hero_frame(HERO_MS);
        assert_eq!(end, settled_hero());
        assert_eq!(end.chord, mark::CHORD);
        assert_eq!(end.lift, 1.);
        assert_eq!((end.drop, end.scale, end.opacity), (0., 1., 1.));
        assert_eq!(end.copy, [1., 1., 1.]);
        assert!((end.shadow_alpha - 0.30).abs() < 1e-6);
        // Later is the same frame, and GPUI's last value of a one-shot animation (1) is this frame.
        assert_eq!(hero_frame(HERO_MS * 10.), end);
        assert_eq!(hero_at(1.), end);
        assert_ne!(hero_frame(HERO_MS - 100.), end);
        assert_eq!(HERO.as_millis(), 1500);
        // It starts uncut, above where it lands, faded out, the copy not yet in.
        let start = hero_frame(0.);
        assert_eq!(start.chord, mark::EDGE);
        assert!(start.drop < 0. && start.opacity == 0.);
        assert_eq!(start.copy, [0., 0., 0.]);
    }

    #[test]
    fn reduced_motion_shows_the_settled_frame() {
        // "Reduce motion" on: the settled frame at every animation value, the first included.
        for delta in [0., 0.25, 0.5, 1.] {
            assert_eq!(hero_shown(true, delta), settled_hero(), "{delta}");
        }
        // Off: the animation, which starts elsewhere and ends on the same frame.
        assert_ne!(hero_shown(false, 0.), settled_hero());
        assert_ne!(hero_shown(false, 0.5), settled_hero());
        assert_eq!(hero_shown(false, 1.), settled_hero());
    }

    #[test]
    fn the_preview_mark_takes_the_accent_with_spaces_on() {
        // Spaces off (accent 0): the mark of the appearance.
        assert_eq!(preview_mark(0, false), mark::colours(false));
        assert_eq!(preview_mark(0, true), mark::colours(true));
        // On, the flap takes the colour; the sticker stays cobalt (light) or paper (dark).
        let teal = preview_mark(5, true);
        assert_eq!(teal.body, mark::colours(true).body);
        assert_eq!(teal.flap.from, accent_swatch(5));
        let light = preview_mark(5, false);
        assert_eq!(light.body, mark::colours(false).body);
        assert_ne!(light.flap, mark::colours(false).flap);
    }

    #[test]
    fn screen_three_has_the_bookmark_panel_only_where_a_file_can_be_picked() {
        // The design's (macOS): 276-point cards, the 256-point panel 24 to their right.
        assert_eq!(
            light_layout(true),
            LightLayout {
                card_w: 276.,
                panel: true
            }
        );
        // No picker (Windows until W4): the four cards take the row.
        assert_eq!(
            light_layout(false),
            LightLayout {
                card_w: 416.,
                panel: false
            }
        );
        // Either way the row is the frame between its margins.
        for offer in [true, false] {
            let l = light_layout(offer);
            let panel = if l.panel { PANEL_GAP + PANEL_W } else { 0. };
            assert_eq!(2. * l.card_w + CARD_GAP + panel, FRAME_W - 2. * MARGIN);
        }
        // Without the panel, Tab never stops on Choose file….
        let mut m = fresh().offering_bookmarks(false);
        m.next();
        m.next();
        assert_eq!(m.screen, Screen::Light);
        assert_eq!(
            focus_order(&m),
            [Control::Skip, Control::Back, Control::Next]
        );
        assert!(fresh().offer_bookmarks);
        #[cfg(target_os = "macos")]
        const {
            assert!(crate::platform::CAN_PICK_FILE)
        };
    }

    #[test]
    fn skip_back_and_next_stay_in_the_smallest_slot() {
        use crate::ui::layout::{WINDOW_MIN_H, WINDOW_MIN_W};
        // The window's minimum, and the slot inside it at its narrowest (the narrowest card under
        // the toolbar).
        let small = [
            (WINDOW_MIN_W, WINDOW_MIN_H),
            (520., 360.),
            (crate::ui::layout::MIN_CARD_W, WINDOW_MIN_H - 60.),
        ];
        for (w, h) in small.into_iter().chain([(FRAME_W, FRAME_H), (1400., 900.)]) {
            let l = page_layout(w, h);
            let slot = Rect { x: 0., y: 0., w, h };
            for (name, r) in [("skip", l.skip), ("back", l.back), ("next", l.next)] {
                assert!(slot.holds(&r), "{name} {r:?} is outside the {w} x {h} slot");
                assert!(
                    l.frame.holds(&r),
                    "{name} is outside the frame at {w} x {h}"
                );
            }
            assert!(l.nav.holds(&l.back) && l.nav.holds(&l.next), "{w} x {h}");
            assert!(l.header.holds(&l.skip), "{w} x {h}");
            assert!(!l.back.meets(&l.next), "Back and Next overlap at {w} x {h}");
            assert!(
                !l.header.meets(&l.nav),
                "Skip's row meets the bottom row at {w} x {h}"
            );
            assert!(slot.holds(&l.frame), "{w} x {h}");
            assert_eq!(l.scrolls, w < FRAME_W || h < FRAME_H, "{w} x {h}");
        }
        // The window's minimum still has the dots; the narrowest card keeps Back and Next.
        assert!(page_layout(520., 360.).dots);
        // At the design's size it is the design: the frame whole, the margins and the row as
        // `onboarding.html` has them, nothing scrolling.
        let l = page_layout(FRAME_W, FRAME_H);
        assert_eq!(
            l.frame,
            Rect {
                x: 0.,
                y: 0.,
                w: FRAME_W,
                h: FRAME_H
            }
        );
        assert!(!l.scrolls && l.dots);
        assert_eq!(
            (l.margin, l.nav.h, l.nav.y),
            (MARGIN, NAV_H, FRAME_H - NAV_H)
        );
        assert_eq!((l.skip.right(), l.skip.y), (FRAME_W - SKIP_RIGHT, SKIP_TOP));
        // Bigger: the same frame, centred.
        let big = page_layout(1400., 900.);
        assert_eq!(
            big.frame,
            Rect {
                x: 220.,
                y: 130.,
                w: FRAME_W,
                h: FRAME_H
            }
        );
        assert_eq!(big.margin, MARGIN);
        assert_eq!(big.next.right(), 220. + FRAME_W - MARGIN);
    }

    #[test]
    fn the_last_accent_is_seven() {
        assert_eq!(LAST_ACCENT, 7);
        assert_eq!(emblem_domain::spaces::SPACE_ACCENT_NAMES[6], "Blue");
    }

    /// Parity B-01 / D-20: Windows Welcome copy uses "your PC" instead of "your Mac", and the
    /// Screen 2 preview switches from Mac traffic lights to Windows Peel + caption chrome.
    #[test]
    fn welcome_copy_and_preview_chrome_follow_os() {
        assert_eq!(copy::hello_lead(false), copy::HELLO_LEAD);
        assert_eq!(copy::light_title(false), copy::LIGHT);
        assert!(copy::hello_lead(true).contains("your PC"));
        assert!(!copy::hello_lead(true).contains("Mac"));
        assert!(copy::light_title(true).contains("your PC"));
        assert!(!copy::light_title(true).contains("Mac"));
        assert_eq!(PreviewChrome::for_pc(false), PreviewChrome::Mac);
        assert_eq!(PreviewChrome::for_pc(true), PreviewChrome::Windows);
        assert_eq!(PreviewChrome::Mac.top_strip_insets(), (78., 10.));
        assert_eq!(PreviewChrome::Windows.top_strip_insets(), (38., 68.));
        assert_eq!(PreviewChrome::Mac.top_tab_widths(), [120., 104., 104.]);
        assert_eq!(PreviewChrome::Windows.top_tab_widths(), [112., 96., 96.]);
        // The sidebar layout's preview draws the header button on both OSes; the top-tab one does not.
        for chrome in [PreviewChrome::Mac, PreviewChrome::Windows] {
            assert!(chrome.has_header_button(true));
            assert!(!chrome.has_header_button(false));
        }
    }
}
