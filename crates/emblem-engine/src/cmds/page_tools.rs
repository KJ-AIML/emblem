//! The page tools of the File and View menus (P3e), for the window only unless said:
//!
//! - `page.print {id?}` (⌘P): `Effect::Print`, a print sheet on the window.
//! - `page.exportPdf {id?, path?}` and `page.savePage {id?, path?}` (Export as PDF…, Save Page
//!   As…): without `path` the app asks where (`Effect::ChooseSavePath`, `suggested_file_name`);
//!   with `path` the web engine writes (`Effect::SavePage`), `Pending` until `WebEvent::PageSaved`.
//! - `page.share {id?}` (Share…): `Effect::Share`, the share picker with the address.
//! - `page.inspect {id?, panel}` (⌥⌘I, ⌥⌘J, ⌥⌘C; flag `web_inspector` and the web engine's
//!   inspector): `Effect::Inspect`. Never for a private tab or a reading view.
//! - `tab.stop {id?}` (⌘., UI and SCRIPT): `Effect::StopLoading`.
//! - `tab.stopSound {id?}` (⇧⌘M): `Effect::PauseMedia`.
//!
//! Stream A of P3e builds the bodies; the skeleton answers `Unavailable` "not built yet" for each.

use emblem_domain::BrowserState;
use emblem_primitives::{DisabledReason, ErrorCode, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::MaybeTab;
use crate::effects::{InspectPanel, SaveKind};
use crate::{Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surfaces, spec};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<PagePrint>(),
        spec::<PageExportPdf>(),
        spec::<PageSavePage>(),
        spec::<PageShare>(),
        spec::<PageInspect>(),
        spec::<TabStop>(),
        spec::<TabStopSound>(),
    ]
}

/// What a command of the skeleton answers until its stream builds it.
pub(crate) const NOT_BUILT_YET: &str = "not built yet";

/// The skeleton's answer.
fn not_built_yet<T>() -> Result<Outcome<T>, CmdError> {
    Err(CmdError::new(ErrorCode::Unavailable, NOT_BUILT_YET))
}

/// The file name a save of the page offers (`Effect::ChooseSavePath`): the trimmed title, else
/// the host, else "Page", with `/` and `:` made `-`, at most 120 characters, then the kind's
/// extension once.
///
/// Stream A fills this in; the skeleton answers "Page" with the extension.
pub fn suggested_file_name(title: &str, host: Option<&str>, kind: SaveKind) -> String {
    let _ = (title, host);
    format!("Page.{}", kind.extension())
}

/// `{ id?, path? }`: the tab (the selected one when left out) and, once the person chose it, where
/// to write the file (absolute, the kind's extension).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// `{ id?, panel }`: the tab and the part of the inspector to open.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InspectParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<TabId>,
    pub panel: InspectPanel,
}

/// The one example of a stub: what it answers today.
fn stub_example<P>(params: P) -> Vec<Example<P>> {
    vec![Example::err(
        params,
        ErrorCode::Unavailable,
        "not built yet (P3e stub)",
    )]
}

// ---- page.print -------------------------------------------------------------------------------

/// `page.print {id?}`: see the module docs.
pub(crate) struct PagePrint;

impl Command for PagePrint {
    const ID: &'static str = "page.print";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        stub_example(MaybeTab { id: None })
    }

    fn run(_ctx: &mut Ctx<'_>, _p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        not_built_yet()
    }
}

// ---- page.exportPdf, page.savePage ------------------------------------------------------------

/// `page.exportPdf {id?, path?}`: see the module docs.
pub(crate) struct PageExportPdf;

impl Command for PageExportPdf {
    const ID: &'static str = "page.exportPdf";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = SaveParams;
    type Output = ();

    fn examples() -> Vec<Example<SaveParams>> {
        stub_example(SaveParams::default())
    }

    fn run(_ctx: &mut Ctx<'_>, _p: SaveParams) -> Result<Outcome<()>, CmdError> {
        not_built_yet()
    }
}

/// `page.savePage {id?, path?}`: see the module docs.
pub(crate) struct PageSavePage;

impl Command for PageSavePage {
    const ID: &'static str = "page.savePage";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = SaveParams;
    type Output = ();

    fn examples() -> Vec<Example<SaveParams>> {
        stub_example(SaveParams::default())
    }

    fn run(_ctx: &mut Ctx<'_>, _p: SaveParams) -> Result<Outcome<()>, CmdError> {
        not_built_yet()
    }
}

// ---- page.share -------------------------------------------------------------------------------

/// `page.share {id?}`: see the module docs.
pub(crate) struct PageShare;

impl Command for PageShare {
    const ID: &'static str = "page.share";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        stub_example(MaybeTab { id: None })
    }

    fn run(_ctx: &mut Ctx<'_>, _p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        not_built_yet()
    }
}

// ---- page.inspect -----------------------------------------------------------------------------

/// The inspector is off: the flag (R6) or the web engine.
const NO_INSPECTOR: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "the Web Inspector is off (Settings > Advanced) or not available",
};

/// `page.inspect {id?, panel}`: see the module docs.
pub(crate) struct PageInspect;

impl Command for PageInspect {
    const ID: &'static str = "page.inspect";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = InspectParams;
    type Output = ();

    /// Only with the flag `web_inspector` on and an inspector in the web engine
    /// (`BrowserState::has_inspector`, from `Capabilities::inspector`).
    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        if s.settings.flags.web_inspector && s.has_inspector {
            Ok(())
        } else {
            Err(NO_INSPECTOR)
        }
    }

    fn examples() -> Vec<Example<InspectParams>> {
        vec![Example::err(
            InspectParams {
                id: None,
                panel: InspectPanel::Inspector,
            },
            ErrorCode::Unavailable,
            "the flag is off (it is by default)",
        )]
    }

    fn run(_ctx: &mut Ctx<'_>, _p: InspectParams) -> Result<Outcome<()>, CmdError> {
        not_built_yet()
    }
}

// ---- tab.stop, tab.stopSound ------------------------------------------------------------------

/// `tab.stop {id?}`: see the module docs.
pub(crate) struct TabStop;

impl Command for TabStop {
    const ID: &'static str = "tab.stop";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        stub_example(MaybeTab { id: None })
    }

    fn run(_ctx: &mut Ctx<'_>, _p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        not_built_yet()
    }
}

/// `tab.stopSound {id?}`: see the module docs.
pub(crate) struct TabStopSound;

impl Command for TabStopSound {
    const ID: &'static str = "tab.stopSound";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = MaybeTab;
    type Output = ();

    fn examples() -> Vec<Example<MaybeTab>> {
        stub_example(MaybeTab { id: None })
    }

    fn run(_ctx: &mut Ctx<'_>, _p: MaybeTab) -> Result<Outcome<()>, CmdError> {
        not_built_yet()
    }
}
