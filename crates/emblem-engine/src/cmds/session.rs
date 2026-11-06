//! `session.restore`: the strip at start, from the session document the store kept.

use emblem_domain::{BrowserState, Event, SessionDoc, Tab};
use emblem_primitives::{DisabledReason, ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::select_and_wake;
use crate::{Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surfaces, spec};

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
/// - R1: only the selected tab gets a web view (`CreateView`); 50 restored tabs make one view.
pub(crate) struct SessionRestore;

impl Command for SessionRestore {
    const ID: &'static str = "session.restore";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = RestoreParams;
    type Output = Restored;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        if s.strip.tabs.is_empty() {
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
        let now = ctx.now();
        let mut strip = doc.restore(ctx.ids_mut(), now);
        if strip.tabs.is_empty() {
            strip.tabs.push(Tab::new(ctx.next_tab_id(), now));
        }
        // The strip is empty and nothing is selected, so each tab is put at the end: the
        // document's order, pins first.
        for tab in &strip.tabs {
            ctx.emit(Event::TabOpened(tab.clone()));
        }
        let chosen = strip
            .selected_tab()
            .or_else(|| strip.tabs.iter().find(|t| !t.pinned))
            .or_else(|| strip.tabs.first())
            .ok_or_else(|| CmdError::new(ErrorCode::Internal, "a restored strip with no tab"))?;
        select_and_wake(ctx, chosen);
        Ok(Outcome::Ready(Restored {
            tabs: strip.tabs.len(),
            selected: chosen.id,
        }))
    }
}
