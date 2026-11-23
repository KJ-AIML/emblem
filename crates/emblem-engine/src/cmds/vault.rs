//! Passwords (P4, ADR-001 F10, R3, R7): the vault's sixteen commands, behind the `passwords` flag.
//!
//! **R3.** No vault command is on the script surface: twelve are the window's (`Surfaces::UI`) and
//! four the engine's own (`Surfaces::INTERNAL`, the app's answers to vault effects).
//! `Registry::build` refuses a `vault.*` command that lists `Surface::Script`.
//!
//! **R7.** Filling and every change the person makes need a `UserGesture` (`Access::Gesture`);
//! only the window's input handler makes one.
//!
//! **Secrets never enter the engine** (P4 decision 5): params, answers, events and effects carry
//! `LoginId`, `HoldId`, `PadId` and `Username` only.
//!
//! - `vault.fill {tab?, login}`: fill a saved sign-in the offer list shows (also needs the web
//!   engine's `sign_in_forms`).
//! - `vault.closeOffer {tab?}`, `vault.answerPrompt {tab?, answer}`, `vault.removeNever {site}`.
//! - `vault.load {}`: the Passwords page asks for the index.
//! - `vault.reveal {login}`, `vault.copyPassword {login}`, `vault.copyUsername {login}`.
//! - `vault.add {site, user, pad}`, `vault.edit {login, site?, user?, pad?}`, `vault.delete {logins}`.
//! - `vault.import {source}`: `"csv"` or `"search"`.
//! - Internal: `vault.indexLoaded {entries}`, `vault.compared {hold, same}`,
//!   `vault.imported {report}`, `vault.expire {}`.
//!
//! P4 Task 0: the constants, params and answers are final; every `run` answers `Unavailable`
//! ("not built yet") and `on_web_event` ignores what it is given (Stream B writes both).

use emblem_domain::BrowserState;
use emblem_domain::vault::import::ImportReport;
use emblem_domain::vault::{Kept, PromptAnswer};
use emblem_primitives::{DisabledReason, ErrorCode, HoldId, LoginId, PadId, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NoParams;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Example, ImportSource, Kind, Outcome, Surfaces,
    WebEvent, spec,
};

/// What every vault command says while the flag is off.
const PASSWORDS_OFF: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "passwords are off: turn on Passwords in Settings",
};

/// What `vault.fill` says when the web engine has no forms world.
const NO_FORMS: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "this web engine cannot fill sign-in forms",
};

/// What every `run` answers until Stream B.
const NOT_BUILT_YET: &str = "not built yet";

/// The note of every Task 0 example.
const FLAG_OFF_NOTE: &str = "the passwords flag is off (it is by default)";

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<VaultFill>(),
        spec::<VaultCloseOffer>(),
        spec::<VaultAnswerPrompt>(),
        spec::<VaultRemoveNever>(),
        spec::<VaultLoad>(),
        spec::<VaultReveal>(),
        spec::<VaultCopyPassword>(),
        spec::<VaultCopyUsername>(),
        spec::<VaultAdd>(),
        spec::<VaultEdit>(),
        spec::<VaultDelete>(),
        spec::<VaultImport>(),
        spec::<VaultIndexLoaded>(),
        spec::<VaultCompared>(),
        spec::<VaultImported>(),
        spec::<VaultExpire>(),
    ]
}

/// `available` of every vault command: only with the flag on.
fn passwords_on(s: &BrowserState) -> Result<(), DisabledReason> {
    if s.settings.flags.passwords {
        Ok(())
    } else {
        Err(PASSWORDS_OFF)
    }
}

fn not_built_yet<T>() -> Result<Outcome<T>, CmdError> {
    Err(CmdError::new(ErrorCode::Unavailable, NOT_BUILT_YET))
}

/// The six `SignIn*` web events, from `tab.webEvent` (`cmds/tab.rs`). Task 0: ignored.
pub(super) fn on_web_event(_ctx: &mut Ctx<'_>, _ev: &WebEvent) {}

// ---- params ----------------------------------------------------------------------------------

/// `{tab?}`: a tab, the selected one when left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TabParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
}

/// `vault.fill {tab?, login}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct FillParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
    pub login: LoginId,
}

/// `vault.answerPrompt {tab?, answer}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AnswerParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
    pub answer: PromptAnswer,
}

/// `vault.removeNever {site}`: a site of the Never list, as it is listed (`Site::text`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NeverParams {
    pub site: String,
}

/// `{login}`: one saved sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginParams {
    pub login: LoginId,
}

/// `vault.add {site, user, pad}`: the password is in the app's pad `pad`. `site` and `user` are
/// the text the person typed: the command reads them (`Site::parse`, `Username::new`) and answers
/// `BadParams` with the rule when they are not a site or a username.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddParams {
    pub site: String,
    pub user: String,
    pub pad: PadId,
}

/// `vault.edit {login, site?, user?, pad?}`: what is left out stays. Text as for `vault.add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditParams {
    pub login: LoginId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pad: Option<PadId>,
}

/// `vault.delete {logins}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteParams {
    pub logins: Vec<LoginId>,
}

/// `vault.import {source}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportParams {
    pub source: ImportSource,
}

/// `vault.indexLoaded {entries}`: the app's answer to `Effect::VaultLoadIndex`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct IndexParams {
    pub entries: Vec<Kept>,
}

/// `vault.compared {hold, same}`: the app's answer to `Effect::VaultCompare`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ComparedParams {
    pub hold: HoldId,
    pub same: bool,
}

/// `vault.imported {report}`: the app's answer to `Effect::VaultImport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportedParams {
    pub report: ImportReport,
}

// ---- the window's commands -------------------------------------------------------------------

macro_rules! vault_command {
    (
        $(#[$doc:meta])*
        $name:ident, $id:literal, $access:expr, $surfaces:expr, $params:ty, $example:expr
    ) => {
        $(#[$doc])*
        pub(crate) struct $name;

        impl Command for $name {
            const ID: &'static str = $id;
            const KIND: Kind = Kind::Action;
            const ACCESS: Access = $access;
            const SURFACES: Surfaces = $surfaces;
            type Params = $params;
            type Output = ();

            fn available(s: &BrowserState) -> Result<(), DisabledReason> {
                passwords_on(s)
            }

            fn examples() -> Vec<Example<$params>> {
                vec![Example::err($example, ErrorCode::Unavailable, FLAG_OFF_NOTE)]
            }

            fn run(_ctx: &mut Ctx<'_>, _p: $params) -> Result<Outcome<()>, CmdError> {
                not_built_yet()
            }
        }
    };
}

/// `vault.fill {tab?, login}`, UI, a gesture: fill the sign-in `login` of the offer that is open on
/// the tab. The engine checks the offer, the login, the 500 ms guard, the site and that the tab is
/// not private (Stream B).
pub(crate) struct VaultFill;

impl Command for VaultFill {
    const ID: &'static str = "vault.fill";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Gesture;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = FillParams;
    type Output = ();

    /// With the flag on and a web engine that can fill (`BrowserState::has_sign_in_forms`, from
    /// `Capabilities::sign_in_forms`).
    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        passwords_on(s)?;
        if s.has_sign_in_forms {
            Ok(())
        } else {
            Err(NO_FORMS)
        }
    }

    fn examples() -> Vec<Example<FillParams>> {
        vec![Example::err(
            FillParams {
                tab: None,
                login: LoginId(1),
            },
            ErrorCode::Unavailable,
            FLAG_OFF_NOTE,
        )]
    }

    fn run(_ctx: &mut Ctx<'_>, _p: FillParams) -> Result<Outcome<()>, CmdError> {
        not_built_yet()
    }
}

vault_command!(
    /// `vault.closeOffer {tab?}`, UI: the offer list goes (Esc, a click outside).
    VaultCloseOffer, "vault.closeOffer", Access::Open, Surfaces::UI, TabParams,
    TabParams { tab: None }
);
vault_command!(
    /// `vault.answerPrompt {tab?, answer}`, UI, a gesture: Save (Update), Not now, Never.
    VaultAnswerPrompt, "vault.answerPrompt", Access::Gesture, Surfaces::UI, AnswerParams,
    AnswerParams { tab: None, answer: PromptAnswer::NotNow }
);
vault_command!(
    /// `vault.removeNever {site}`, UI, a gesture: the site leaves the Never list.
    VaultRemoveNever, "vault.removeNever", Access::Gesture, Surfaces::UI, NeverParams,
    NeverParams { site: "https://example.com".to_owned() }
);
vault_command!(
    /// `vault.load {}`, UI: the Passwords page asks for the index (`Effect::VaultLoadIndex`).
    VaultLoad, "vault.load", Access::Open, Surfaces::UI, NoParams, NoParams {}
);
vault_command!(
    /// `vault.reveal {login}`, UI, a gesture: Touch ID, then the password on the page for 15 s.
    VaultReveal, "vault.reveal", Access::Gesture, Surfaces::UI, LoginParams,
    LoginParams { login: LoginId(1) }
);
vault_command!(
    /// `vault.copyPassword {login}`, UI, a gesture: Touch ID, then the clipboard for 90 s.
    VaultCopyPassword, "vault.copyPassword", Access::Gesture, Surfaces::UI, LoginParams,
    LoginParams { login: LoginId(1) }
);
vault_command!(
    /// `vault.copyUsername {login}`, UI, a gesture: a normal copy.
    VaultCopyUsername, "vault.copyUsername", Access::Gesture, Surfaces::UI, LoginParams,
    LoginParams { login: LoginId(1) }
);
vault_command!(
    /// `vault.add {site, user, pad}`, UI, a gesture: a new saved sign-in from the Passwords page.
    VaultAdd, "vault.add", Access::Gesture, Surfaces::UI, AddParams,
    AddParams {
        site: "https://example.com".to_owned(),
        user: "t4-user".to_owned(),
        pad: PadId(1),
    }
);
vault_command!(
    /// `vault.edit {login, site?, user?, pad?}`, UI, a gesture.
    VaultEdit, "vault.edit", Access::Gesture, Surfaces::UI, EditParams,
    EditParams {
        login: LoginId(1),
        site: None,
        user: Some("t4-user".to_owned()),
        pad: None,
    }
);
vault_command!(
    /// `vault.delete {logins}`, UI, a gesture (the page asks first).
    VaultDelete, "vault.delete", Access::Gesture, Surfaces::UI, DeleteParams,
    DeleteParams { logins: vec![LoginId(1)] }
);
vault_command!(
    /// `vault.import {source}`, UI, a gesture: a CSV file, or Search's keychain items.
    VaultImport, "vault.import", Access::Gesture, Surfaces::UI, ImportParams,
    ImportParams { source: ImportSource::Csv }
);

// ---- the engine's own: the app's answers -----------------------------------------------------

vault_command!(
    /// `vault.indexLoaded {entries}`, internal: the saved sign-ins' metadata.
    VaultIndexLoaded, "vault.indexLoaded", Access::Open, Surfaces::INTERNAL, IndexParams,
    IndexParams { entries: vec![] }
);
vault_command!(
    /// `vault.compared {hold, same}`, internal: the held password is the saved one, or not.
    VaultCompared, "vault.compared", Access::Open, Surfaces::INTERNAL, ComparedParams,
    ComparedParams { hold: HoldId(1), same: true }
);
vault_command!(
    /// `vault.imported {report}`, internal: what an import did.
    VaultImported, "vault.imported", Access::Open, Surfaces::INTERNAL, ImportedParams,
    ImportedParams { report: ImportReport::default() }
);
vault_command!(
    /// `vault.expire {}`, internal: the sign-in tracker's one-shot timer fired.
    VaultExpire, "vault.expire", Access::Open, Surfaces::INTERNAL, NoParams, NoParams {}
);
