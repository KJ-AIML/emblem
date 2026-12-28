//! `data.clear {range, cookies, cache}` (#8), UI only: what sites keep in the browser goes, for the
//! profile the person is in. The history is `history.clear`'s; the page's **Clear…** runs the two.
//!
//! - **`cookies`** is cookies and site data: sign-ins, local storage, databases, service workers.
//!   **`cache`** is the files kept to load pages faster. Either leaves the other alone.
//! - **What it covers** is every store of the profile (`store_keys_of_profile`): the one its spaces
//!   share and one for each signed-out space, the Agent Space among them, with or without an open
//!   tab. A private tab's store is never on disk and goes with the tab: it is left alone.
//! - It is `Pending` until the web engine says that it is done (`WebEvent::DataCleared`), with a
//!   `CLEAR_BACKSTOP_MS` timer for one that never does.
//! - Never a script's and never an agent session's: it can't be undone.

use emblem_domain::BrowserState;
use emblem_primitives::{DisabledReason, ErrorCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::history::Range;
use super::store_keys_of_profile;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, Wait,
    spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<DataClear>()]
}

/// How long a clear waits for `DataCleared` before the engine answers `Timeout`. A big cache takes
/// a while.
pub const CLEAR_BACKSTOP_MS: u64 = 60_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClearParams {
    pub range: Range,
    /// Cookies and site data, sign-ins with them.
    #[serde(default)]
    pub cookies: bool,
    #[serde(default)]
    pub cache: bool,
}

/// `data.clear {range, cookies, cache}`: see the module docs.
pub(crate) struct DataClear;

impl Command for DataClear {
    const ID: &'static str = "data.clear";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = ClearParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        if s.can_clear_site_data {
            Ok(())
        } else {
            Err(DisabledReason {
                code: ErrorCode::Unavailable,
                message: "this web engine cannot clear cookies or the cache",
            })
        }
    }

    fn examples() -> Vec<Example<ClearParams>> {
        vec![
            Example::ok(
                ClearParams {
                    range: Range::All,
                    cookies: true,
                    cache: true,
                },
                "sign out of every site and empty the cache",
            ),
            Example::err(
                ClearParams {
                    range: Range::Hour,
                    cookies: false,
                    cache: false,
                },
                ErrorCode::BadParams,
                "nothing to clear",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: ClearParams) -> Result<Outcome<()>, CmdError> {
        if !p.cookies && !p.cache {
            return Err(CmdError::bad_params("choose cookies, cache or both"));
        }
        let since = p.range.since(ctx.now());
        let stores = store_keys_of_profile(ctx.state());
        let reply = ctx.pending(Wait::DataCleared);
        ctx.effect(Effect::ClearData {
            stores,
            cookies: p.cookies,
            cache: p.cache,
            since,
            reply,
        });
        ctx.effect(Effect::Timer {
            after_ms: CLEAR_BACKSTOP_MS,
            reply,
        });
        Ok(Outcome::Pending(reply))
    }
}
