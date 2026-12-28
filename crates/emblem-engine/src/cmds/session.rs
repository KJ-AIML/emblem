//! `session.restore`: the strip at start, from the session document the store kept.

use emblem_domain::browser_windows::MAX_WINDOWS;
use emblem_domain::tabs::PAIR_EVEN;
use emblem_domain::{BrowserState, Event, RestoredSpaces, SessionDoc, Strip, Tab};
use emblem_primitives::{DisabledReason, ErrorCode, SpaceId, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::windows::open_saved;
use super::{select_and_wake_in, wake_partner};
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<SessionRestore>()]
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RestoreParams {
    /// The session document as the store read it; `SessionDoc::from_json` checks it. With no
    /// session, send one with no tabs (`{"version": 1, "tabs": []}`).
    pub doc: Value,
}

/// What came back.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
pub(crate) struct Restored {
    /// How many tabs the strip has now.
    pub tabs: usize,
    pub selected: TabId,
}

/// `session.restore {doc}`, INTERNAL, once at start (`Unavailable` when the strip already has
/// tabs).
///
/// - A document `SessionDoc::from_json` does not read (not a session, a newer version) is
///   `BadParams`; the store has already set a corrupt file aside.
/// - Every tab comes back as a `Record` with a fresh id, `last_used` now, pins first.
/// - The selected tab is the document's; with none, the first unpinned tab, or the first tab
///   when all are pinned. With no tab at all, one blank tab is opened.
/// - R1: only the selected tab gets a web view (`CreateView`); 50 restored tabs make one view. In
///   split view (#28) a selected page of a pair brings its partner on screen, and both get one.
/// - **Spaces (P5).** The document keeps the tabs of every space (`SessionDoc::capture_all`); an
///   old one is the first space's. Each space the state has (`BrowserState::spaces`, which the app
///   loads from the profile) gets its strip, made by entering it and opening its tabs, so every
///   one of them is parked but the space the document says is current (the first space when that
///   one is gone, or when the `spaces` flag is off: the other spaces stay parked, are written back
///   on the next save, and come back when the flag is turned on). Only the selected tab of that
///   space gets a view, wherever the others are, and on the data store of its space.
/// - **Several windows (#29).** The document's own tabs fill the window there is; each of its other
///   windows opens (`Effect::OpenWindow`) and is filled the same way, one page awake in each, and the
///   one that was in front is in front. With the `several_windows` flag off they are kept as saved
///   (`Event::WindowsKept`) and come back at the first launch with it on.
pub(crate) struct SessionRestore;

impl Command for SessionRestore {
    const ID: &'static str = "session.restore";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = RestoreParams;
    type Output = Restored;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        if s.strip.tabs.is_empty() && s.parked.values().all(|strip| strip.tabs.is_empty()) {
            Ok(())
        } else {
            Err(DisabledReason {
                code: ErrorCode::Unavailable,
                message: "the session is restored once, into an empty strip",
            })
        }
    }

    fn examples() -> Vec<Example<RestoreParams>> {
        vec![
            Example::ok(
                RestoreParams {
                    doc: json!({
                        "version": 1,
                        "tabs": [
                            { "url": "https://example.com/", "title": "Example", "pinned": true },
                            { "url": "https://example.org/", "title": "Org", "pinned": false }
                        ],
                        "selected": 1
                    }),
                },
                "two tabs, the second selected",
            ),
            Example::ok(
                RestoreParams {
                    doc: json!({ "version": 1, "tabs": [] }),
                },
                "no session: one blank tab",
            ),
            Example::err(
                RestoreParams {
                    doc: json!({ "version": 99, "tabs": [] }),
                },
                ErrorCode::BadParams,
                "a session from a newer Emblem",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: RestoreParams) -> Result<Outcome<Restored>, CmdError> {
        let bytes =
            serde_json::to_vec(&p.doc).map_err(|e| CmdError::bad_params(format!("doc: {e}")))?;
        let doc =
            SessionDoc::from_json(&bytes).map_err(|e| CmdError::bad_params(format!("doc: {e}")))?;
        let st = ctx.state();
        let now = ctx.now();
        let first = st.windows.current();
        let mut doc = doc;
        let mut others = std::mem::take(&mut doc.windows);
        let front = doc.front;
        // The other windows (#29), in the order they opened. The ones that cannot be shown stay in
        // the session as they are, and are said first: every event after this writes the session.
        let room = if st.settings.flags.several_windows && st.windows.host {
            MAX_WINDOWS - 1
        } else {
            0
        };
        let kept = others.split_off(room.min(others.len()));
        if !kept.is_empty() {
            ctx.emit(Event::WindowsKept { dormant: kept });
        }
        if let Some(frame) = doc.frame {
            ctx.emit(Event::WindowFramed { id: first, frame });
        }
        let restored = doc.restore_spaces(ctx.ids_mut(), now, &st.spaces);
        let (tabs, selected) = fill_window(ctx, restored, st.spaces.current())?;
        let several = !others.is_empty();
        let mut in_front = first;
        for (index, window) in others.into_iter().enumerate() {
            let (id, _) = open_saved(ctx, window)?;
            if front == Some(index) {
                in_front = id;
            }
        }
        if several {
            ctx.emit(Event::WindowFocused { id: in_front });
            ctx.effect(Effect::FocusWindow { id: in_front });
        }
        Ok(Outcome::Ready(Restored { tabs, selected }))
    }
}

/// Puts `restored` in the window that is in front and has no tab yet, which shows the space `here`:
/// its spaces' strips, then the one it shows, whose selected tab is woken. How many tabs it shows,
/// and which.
pub(super) fn fill_window(
    ctx: &mut Ctx<'_>,
    mut restored: RestoredSpaces,
    mut here: SpaceId,
) -> Result<(usize, TabId), CmdError> {
    let st = ctx.state();
    let now = ctx.now();
    // The space to show: the one the document says, but with the flag off the first one (the
    // others stay parked, and are written back whole).
    let show = if st.settings.flags.spaces {
        restored.current
    } else {
        SpaceId::FIRST
    };
    // The spaces that are not shown are filled first: each is entered, its tabs opened and its
    // remembered tab selected (no view: a `Record` is selected without being woken), and the
    // space left. The events apply in order, so the strips trade places as they do for a person.
    let others: Vec<SpaceId> = restored
        .strips
        .keys()
        .copied()
        .filter(|space| *space != show)
        .collect();
    for space in others {
        let Some(strip) = restored.strips.remove(&space) else {
            continue;
        };
        if here != space {
            ctx.emit(Event::SpaceEntered { space });
            here = space;
        }
        open_strip(ctx, &strip);
        if let Some(selected) = strip.selected {
            ctx.emit(Event::TabSelected {
                id: selected,
                at: now,
            });
        }
    }
    if here != show {
        ctx.emit(Event::SpaceEntered { space: show });
    }
    let mut strip = restored.strips.remove(&show).unwrap_or_default();
    if strip.tabs.is_empty() {
        strip.tabs.push(Tab::new(ctx.next_tab_id(), now));
    }
    // The strip is empty and nothing is selected, so each tab is put at the end: the
    // document's order, pins first.
    open_strip(ctx, &strip);
    let chosen = strip
        .selected_tab()
        .or_else(|| strip.tabs.iter().find(|t| !t.pinned))
        .or_else(|| strip.tabs.first())
        .ok_or_else(|| CmdError::new(ErrorCode::Internal, "a restored strip with no tab"))?;
    let space = st
        .spaces
        .get(show)
        .unwrap_or_else(|| st.spaces.current_space());
    select_and_wake_in(ctx, chosen, space);
    // Split view (#28): a restored selection in a pair shows both pages, so both wake (two
    // views: one per page on screen).
    wake_partner(ctx, &strip, chosen.id, Some(space));
    Ok((strip.tabs.len(), chosen.id))
}

/// Opens each tab of `strip`, in order, in the current space, and makes its pairs again (split
/// view, #28: `SplitMade` is an even split, so a share of its own follows as `SplitResized`).
fn open_strip(ctx: &mut Ctx<'_>, strip: &Strip) {
    for tab in &strip.tabs {
        ctx.emit(Event::TabOpened(tab.clone()));
    }
    for pair in &strip.splits {
        ctx.emit(Event::SplitMade {
            left: pair.left,
            right: pair.right,
        });
        if pair.permille != PAIR_EVEN {
            ctx.emit(Event::SplitResized {
                tab: pair.left,
                permille: pair.permille,
            });
        }
    }
}
