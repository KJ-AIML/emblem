//! `window.*`: the window. `window.toggleTabsPosition`, `window.toggleSidebar` and
//! `window.setSidebarWidth` (the window only), `window.probe` (what a script sees of the tabs) and
//! `window.resizeForTest` (test worlds: `cargo xtask bench`).
//!
//! The sidebar's fold (`BrowserState::sidebar_folded`) is the window's own and lasts one run: it is
//! never written (`Event::SidebarFolded` is `Persistence::Never`). The address pill is in the
//! toolbar, which a fold does not hide, so whatever gives the field the keyboard
//! (`give_field_the_keyboard`) leaves the fold as it is. The sidebar's width is a setting (`Settings::sidebar_width`, saved
//! through `SettingsChanged`): dragging its edge ends in one `window.setSidebarWidth`.

use emblem_blueprint::{
    NewTabCanvas, NewTabSettings, TabsPosition, TileSource, clamp_sidebar_width,
};
use emblem_domain::vault::PageRect;
use emblem_domain::{BrowserState, Event, IconKey, Life};
use emblem_primitives::{DisabledReason, DownloadId, ErrorCode, SpaceId, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{NoParams, test_world_only};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surface, Surfaces,
    spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<WindowToggleTabsPosition>(),
        spec::<WindowToggleSidebar>(),
        spec::<WindowSetSidebarWidth>(),
        spec::<WindowSetNewTab>(),
        spec::<WindowProbe>(),
        spec::<WindowResizeForTest>(),
    ]
}

/// `window.toggleTabsPosition {}`, UI only: the tab strip moves between the top and the left
/// (`SettingsChanged`, so it is saved). Answers the new position.
pub(crate) struct WindowToggleTabsPosition;

impl Command for WindowToggleTabsPosition {
    const ID: &'static str = "window.toggleTabsPosition";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = TabsPosition;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "tabs on top, or on the left")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<TabsPosition>, CmdError> {
        let mut settings = ctx.state().settings.clone();
        settings.tabs_position = match settings.tabs_position {
            TabsPosition::Top => TabsPosition::Left,
            TabsPosition::Left => TabsPosition::Top,
        };
        let now = settings.tabs_position;
        ctx.emit(Event::SettingsChanged(settings));
        Ok(Outcome::Ready(now))
    }
}

/// `window.toggleSidebar {}`, UI only (⌘S): the sidebar folds away, or comes back. The fold is
/// this run's only, so nothing is saved (`Event::SidebarFolded`). Answers the new `folded`.
pub(crate) struct WindowToggleSidebar;

impl Command for WindowToggleSidebar {
    const ID: &'static str = "window.toggleSidebar";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NoParams;
    type Output = bool;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "⌘S: fold the sidebar away, or bring it back",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<bool>, CmdError> {
        let folded = !ctx.state().sidebar_folded;
        ctx.emit(Event::SidebarFolded(folded));
        Ok(Outcome::Ready(folded))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SidebarWidthParams {
    /// The sidebar's width in points, a whole number. Below 180 it is kept at 180, and above 420 at
    /// 420.
    pub width: u32,
}

/// `window.setSidebarWidth {width}`, UI only: the sidebar is `width` points wide from now on,
/// kept within 180 to 420 (`clamp_sidebar_width`: a width outside is pulled to the nearest end, not
/// refused), and saved (`SettingsChanged`). The window calls it once, when a drag of the sidebar's
/// edge ends (or on a double-click, with the default, 200): the width while dragging is the
/// window's own. A width that is already there writes nothing. Answers the width kept.
pub(crate) struct WindowSetSidebarWidth;

impl Command for WindowSetSidebarWidth {
    const ID: &'static str = "window.setSidebarWidth";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = SidebarWidthParams;
    type Output = u32;

    fn examples() -> Vec<Example<SidebarWidthParams>> {
        vec![
            Example::ok(SidebarWidthParams { width: 300 }, "a wider sidebar"),
            Example::ok(
                SidebarWidthParams { width: 50 },
                "narrower than the least: kept at 180",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: SidebarWidthParams) -> Result<Outcome<u32>, CmdError> {
        let width = clamp_sidebar_width(u64::from(p.width));
        let mut settings = ctx.state().settings.clone();
        if settings.sidebar_width != width {
            settings.sidebar_width = width;
            ctx.emit(Event::SettingsChanged(settings));
        }
        Ok(Outcome::Ready(width))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewTabParams {
    /// The new-tab appearance and shortcut preferences to keep (clamped and sanitised).
    pub settings: NewTabSettings,
}

/// `window.setNewTab {settings}`, UI only: saves the new-tab page's Atelier Drawer preferences
/// (`Settings::new_tab`) via `SettingsChanged`, after clamping and sanitising (`NewTabSettings::sanitized`).
/// With Spaces on, the sites in them (pinned and dismissed) are the current space's: when they are
/// not the ones it shows (`BrowserState::new_tab`), they become its own (`SpaceNewTabSet`) and the
/// shared ones are left as they are. The caller sends the settings as shown with its change made, so
/// the first change in a space starts from the shared sites. A no-op writes nothing. Answers the
/// sanitised `NewTabSettings` kept.
pub(crate) struct WindowSetNewTab;

impl Command for WindowSetNewTab {
    const ID: &'static str = "window.setNewTab";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = NewTabParams;
    type Output = NewTabSettings;

    fn examples() -> Vec<Example<NewTabParams>> {
        vec![
            Example::ok(
                NewTabParams {
                    settings: NewTabSettings {
                        canvas: NewTabCanvas::Bloom,
                        tile_source: TileSource::Pinned,
                        compact_tiles: true,
                        ..NewTabSettings::default()
                    },
                },
                "switch the new-tab canvas to Soft Bloom and pinned-only compact tiles",
            ),
            Example::ok(
                NewTabParams {
                    settings: NewTabSettings::default(),
                },
                "reset the new-tab page to its defaults",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: NewTabParams) -> Result<Outcome<NewTabSettings>, CmdError> {
        let clean = p.settings.sanitized();
        let st = ctx.state();
        let mut settings = st.settings.clone();
        let mut shared = clean.clone();
        if settings.flags.spaces {
            let sites = clean.sites();
            if st.new_tab().sites() != sites {
                ctx.emit(Event::SpaceNewTabSet {
                    space: st.spaces.current(),
                    sites,
                });
            }
            shared = shared.with_sites(settings.new_tab.sites());
        }
        if settings.new_tab != shared {
            settings.new_tab = shared;
            ctx.emit(Event::SettingsChanged(settings));
        }
        Ok(Outcome::Ready(clean))
    }
}

/// The address field is about to take the keyboard (⌘L, or a blank tab the person opened): the
/// window is asked to put it there (`Effect::FocusField`; a blank tab's new-tab page takes it for
/// its own search box). The pill is in the toolbar, which stays when the sidebar is folded, so the
/// fold is left as it is (P6: it used to come out first, when the field lived in the sidebar). Only
/// for the window (`Surface::Ui`): the keyboard is the person's, so a call from a script or the
/// engine's own does nothing, whoever calls this (a bench tab takes no selection and no keyboard).
pub(super) fn give_field_the_keyboard(ctx: &mut Ctx<'_>) {
    if ctx.surface() != Surface::Ui {
        return;
    }
    ctx.effect(Effect::FocusField);
}

/// A tab's life on the wire: the same form as `Life`'s own (`"active"`,
/// `{"crashed":{"auto_reloaded":true}}`).
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ProbeLife {
    Record,
    Active,
    Background,
    Sleeping,
    Crashed {
        auto_reloaded: bool,
    },
    /// An internal page (`emblem://…`): the window draws it; a script sees the tab, not its
    /// content.
    Internal,
}

impl From<Life> for ProbeLife {
    fn from(l: Life) -> ProbeLife {
        match l {
            Life::Record => ProbeLife::Record,
            Life::Active => ProbeLife::Active,
            Life::Background => ProbeLife::Background,
            Life::Sleeping => ProbeLife::Sleeping,
            Life::Crashed { auto_reloaded } => ProbeLife::Crashed { auto_reloaded },
            Life::Internal => ProbeLife::Internal,
        }
    }
}

/// One tab as a script sees it.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct ProbeTab {
    pub id: TabId,
    pub title: String,
    /// Without credentials.
    pub url: Option<String>,
    pub life: ProbeLife,
    pub pinned: bool,
    pub private: bool,
    /// The state has an icon for the tab's site (`BrowserState::icons`), so the tab row draws
    /// it instead of the letter tile.
    pub icon: bool,
    /// The tab's page floats a video (picture in picture, `Tab::pip`).
    pub pip: bool,
    /// The tab's page plays sound now, muted or not (`Tab::plays_sound`).
    pub sound: bool,
    /// The person muted the tab (`Tab::muted`).
    pub muted: bool,
    /// How many pop-ups the tab's page tried to open without a gesture and were blocked
    /// (`Tab::blocked`; the URLs are not shown).
    pub blocked: usize,
    /// The kinds of the dialogs waiting on the tab, oldest first (`"alert"`, `"confirm"`,
    /// `"prompt"`, `"basicAuth"`, `"certError"`, `"external"`): not their text. Only the selected
    /// tab's first one is on screen.
    pub dialogs: Vec<&'static str>,
    /// The space the tab is in: told to an approved agent session only (MCP 3d-ii), which may see
    /// the tabs of spaces that are not on screen. Absent for every other caller.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<SpaceId>,
}

/// One download as a script sees it: not where it came from, nor where it is.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct ProbeDownload {
    pub id: DownloadId,
    /// The file's name.
    pub name: String,
    /// `running`, `paused`, `finished`, `failed`, `cancelled`.
    pub state: &'static str,
}

/// What `window.probe` answers.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub(crate) struct Probe {
    /// In strip order.
    pub tabs: Vec<ProbeTab>,
    /// `null` when nothing is selected, or the selected tab is not shown.
    pub selected: Option<TabId>,
    /// The downloads list, newest first. A private tab's download is left out unless the world
    /// is a test world (R4).
    pub downloads: Vec<ProbeDownload>,
    /// Passwords (P4), in a test world only (absent in a real one): whether an offer list or a
    /// save prompt is up, where the list is and how many rows it has. Never a site or a username.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vault: Option<ProbeVault>,
    /// Split view (#28): the pair on screen (`{left, right, permille, focused}`), absent when there
    /// is none (the flag off, or the selected tab alone). Absent too for a private pair outside a
    /// test world (R4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split: Option<super::SplitShown>,
}

/// The vault's facts in `window.probe` (test worlds).
#[derive(Debug, Clone, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProbeVault {
    pub offer_open: bool,
    /// The field's box in the page, in points.
    pub offer_rect: Option<PageRect>,
    /// Both groups' rows.
    pub offer_rows: usize,
    pub prompt_open: bool,
}

/// `window.probe {}`, SCRIPT, a query: the tabs, in order, which one is selected, the
/// downloads (`{id, name, state}`), and the split-view pair on screen (`split`, when there is one). R4: a private tab is left out (and is not named as the
/// selection), and so is its download, unless the world is a test world.
///
/// An approved agent session (MCP 3d-ii) sees the tabs of the spaces of its scope only, wherever
/// they are (each with its `space`), the selection and the pair only when the space on screen is
/// one of them, and no download (a download belongs to no space).
pub(crate) struct WindowProbe;

impl Command for WindowProbe {
    const ID: &'static str = "window.probe";
    const KIND: Kind = Kind::Query;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = NoParams;
    type Output = Probe;

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(NoParams {}, "list the tabs")]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<Probe>, CmdError> {
        let st = ctx.state();
        // R4: a script on a real world, or an approved agent session anywhere, sees no private tab.
        let hide_private = super::script_on_real_world(ctx);
        let shown = |private: bool| !private || !hide_private;
        // MCP 3d-ii: an agent session sees the tabs of the spaces of its scope, wherever they are:
        // the space on screen first (if it may use it), then the others in the profile's order.
        let agent = ctx.agent().is_some();
        let current = st.spaces.current();
        let on_screen = ctx.may_use_space(current);
        let strips: Vec<(SpaceId, &emblem_domain::Strip)> = if agent {
            on_screen
                .then_some((current, &st.strip))
                .into_iter()
                .chain(st.spaces.list().iter().flat_map(|space| {
                    let mine = ctx.may_use_space(space.id);
                    let parked = (mine && space.id != current)
                        .then(|| st.parked.get(&space.id))
                        .flatten();
                    // And in the other windows (#29).
                    let elsewhere = st.windows.back().values().filter_map(move |window| {
                        if !mine {
                            None
                        } else if window.space == Some(space.id) {
                            Some(&window.strip)
                        } else {
                            window.parked.get(&space.id)
                        }
                    });
                    parked
                        .into_iter()
                        .chain(elsewhere)
                        .map(|strip| (space.id, strip))
                }))
                .collect()
        } else {
            vec![(current, &st.strip)]
        };
        let tabs = strips
            .into_iter()
            .flat_map(|(space, strip)| strip.tabs.iter().map(move |t| (space, t)))
            .filter(|(_, t)| shown(t.private))
            .map(|(space, t)| ProbeTab {
                id: t.id,
                title: t.title.clone(),
                url: t.url.as_ref().map(|u| u.display_without_credentials()),
                life: t.life.into(),
                pinned: t.pinned,
                private: t.private,
                icon: t
                    .url
                    .as_ref()
                    .and_then(IconKey::of)
                    .is_some_and(|k| st.icons.contains_key(&k)),
                pip: t.pip,
                sound: t.plays_sound(),
                muted: t.muted,
                blocked: t.blocked.len(),
                dialogs: t.dialogs.iter().map(|d| d.kind.name()).collect(),
                space: agent.then_some(space),
            })
            .collect();
        let selected = st
            .strip
            .selected_tab()
            .filter(|t| on_screen && shown(t.private))
            .map(|t| t.id);
        let downloads = st
            .downloads
            .newest_first()
            .into_iter()
            // MCP 3d-ii: a download belongs to no space, so an agent session, which sees only the
            // spaces of its scope, sees none.
            .filter(|(_, d)| !agent && shown(d.private))
            .map(|(id, d)| ProbeDownload {
                id,
                name: d.name.clone(),
                state: d.state.name(),
            })
            .collect();
        let vault = (st.world_is_test && ctx.agent().is_none()).then(|| {
            let offer = st.vault.offer.as_ref();
            ProbeVault {
                offer_open: offer.is_some(),
                offer_rect: offer.map(|o| o.rect),
                offer_rows: offer.map_or(0, |o| o.offers.exact.len() + o.offers.siblings.len()),
                prompt_open: st.vault.prompt.is_some(),
            }
        });
        let split = st
            .shown_pair()
            .zip(st.strip.selected_tab())
            .filter(|(_, focused)| on_screen && shown(focused.private))
            .map(|(pair, focused)| super::SplitShown::of(pair, focused.id));
        Ok(Outcome::Ready(Probe {
            tabs,
            selected,
            downloads,
            vault,
            split,
        }))
    }
}

// ---- window.resizeForTest (test worlds) ----------------------------------------------------------

/// The smallest and largest size `window.resizeForTest` takes, in points.
const RESIZE_MIN: u32 = 400;
const RESIZE_MAX: u32 = 4000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResizeParams {
    /// The window content's width in points, 400 to 4000.
    pub width: u32,
    /// The window content's height in points, 400 to 4000.
    pub height: u32,
}

/// `window.resizeForTest {width, height}`, SCRIPT, test worlds only: the app resizes the window
/// (`Effect::ResizeWindowForTest`), so the bench can check that the window and its page still
/// draw after a resize. `BadParams` outside 400 to 4000 points. It changes no state.
pub(crate) struct WindowResizeForTest;

impl Command for WindowResizeForTest {
    const ID: &'static str = "window.resizeForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = ResizeParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<ResizeParams>> {
        vec![
            Example::ok(
                ResizeParams {
                    width: 900,
                    height: 600,
                },
                "a smaller window (test worlds)",
            ),
            Example::err(
                ResizeParams {
                    width: 10,
                    height: 600,
                },
                ErrorCode::BadParams,
                "too small",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: ResizeParams) -> Result<Outcome<()>, CmdError> {
        let ok = |n: u32| (RESIZE_MIN..=RESIZE_MAX).contains(&n);
        if !(ok(p.width) && ok(p.height)) {
            return Err(CmdError::bad_params(format!(
                "{}x{} is outside {RESIZE_MIN} to {RESIZE_MAX} points",
                p.width, p.height
            )));
        }
        ctx.effect(Effect::ResizeWindowForTest {
            width: p.width,
            height: p.height,
        });
        Ok(Outcome::Ready(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::{IdGen, Millis};

    /// What `give_field_the_keyboard` collected for a call from `surface` on a window whose sidebar
    /// is folded (or not).
    fn collected(surface: Surface, folded: bool) -> (Vec<Event>, Vec<Effect>) {
        let state = BrowserState {
            sidebar_folded: folded,
            ..BrowserState::default()
        };
        let mut ctx = Ctx::new(&state, Millis(0), surface, IdGen::new());
        give_field_the_keyboard(&mut ctx);
        let out = ctx.finish();
        (out.events, out.effects)
    }

    #[test]
    fn the_field_takes_the_keyboard_for_the_person_only() {
        // The helper decides by itself who may use it: a call that does not come from the window
        // (a script, the engine's own) neither folds nor unfolds the person's sidebar nor asks for
        // the field, so a caller that forgets to check cannot hand a script the window.
        for folded in [true, false] {
            for surface in [Surface::Script, Surface::Internal] {
                assert_eq!(
                    collected(surface, folded),
                    (Vec::new(), Vec::new()),
                    "{surface:?} folded={folded}"
                );
            }
        }
        // From the window: the field is asked for, and a folded sidebar stays folded (the pill is
        // in the toolbar, which a fold does not hide); with the sidebar showing, the same.
        for folded in [true, false] {
            assert_eq!(
                collected(Surface::Ui, folded),
                (Vec::new(), vec![Effect::FocusField]),
                "folded={folded}"
            );
        }
    }
}
