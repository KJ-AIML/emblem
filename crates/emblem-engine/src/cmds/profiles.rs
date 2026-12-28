//! Profile commands: `profile.new`, `profile.rename`, `profile.switch` and `profile.delete` (P5).
//!
//! A profile is its own redb file and its own WebKit data store (ADR-003, the plan's decisions 3,
//! 5 and 8); the list of profiles is the world's (`Record::Profiles`). The commands do no I/O. A
//! switch is the engine's half and the app's half:
//!
//! 1. the command applies `ProfileSwitched` (the registry now says which profile is current, and
//!    that reaches the world's file), cancels **every download still running or paused** (the row
//!    says `Cancelled` in the leaving profile's file; the answer's `downloadsStopped` is how many,
//!    and the window says `DOWNLOADS_STOPPED`), destroys **every web view of the leaving profile**
//!    (`Effect::DestroyView`, no picture kept) and ends with `Effect::SwitchProfile`;
//! 2. the app flushes the leaving profile's writer, opens the target's file, builds a state from it
//!    (`BrowserState::enter_profile`), hands it to `Engine::install_state`, and runs
//!    `session.restore` as the launch does (R1: one view, the selected tab's). `install_state` also
//!    tells the web engine where the new profile's download ids end (`seed_download_ids`).
//!
//! `profile.new` creates the profile, then switches to it, the same way. `profile.delete` of the
//! current profile enters Personal first (the same two steps), then `Effect::DeleteProfile`, with
//! which the app removes the folder and has the WebKit stores erased.
//!
//! All four are `Surfaces::UI | SCRIPT` and gated by the `spaces` flag in `available` (the
//! `PipLeave` pattern: `Unavailable` while the flag is off). A switch (or a new profile, or a delete
//! of the current profile) is refused with `CLOSE_PRIVATE_FIRST` while a private tab is open: a
//! private tab belongs to no profile and is never saved (R4), so it could not come with the person,
//! and closing it for them would lose a page they did not agree to lose. A script on a real world
//! may not delete a profile (it could not be undone: the folder goes).

use emblem_domain::spaces::clean_name;
use emblem_domain::{BrowserState, DownloadState, Event, Life, Profile};
use emblem_primitives::{DisabledReason, DownloadId, ErrorCode, ProfileId, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::script_on_real_world;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![
        spec::<ProfileNew>(),
        spec::<ProfileRename>(),
        spec::<ProfileSwitch>(),
        spec::<ProfileDelete>(),
    ]
}

/// What a switch, a new profile or a delete of the current profile says while a private tab is
/// open. The window shows exactly this (the notice bar knows it by this text).
pub const CLOSE_PRIVATE_FIRST: &str = "Close private tabs first";

/// The most profiles there are: each one is a file and a menu row, and a script could make them for
/// ever otherwise. `profile.new` at this many is `Unavailable`.
pub const MAX_PROFILES: usize = 16;

/// What the commands say while the `spaces` flag is off (it is by default, R6).
const OFF: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "spaces and profiles are off",
};

const UI_SCRIPT: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);

fn gate(s: &BrowserState) -> Result<(), DisabledReason> {
    if s.settings.flags.spaces {
        Ok(())
    } else {
        Err(OFF)
    }
}

/// What the window says when a switch stopped downloads (`ProfileInfo::downloads_stopped` is more
/// than 0): the notice bar shows exactly this.
pub const DOWNLOADS_STOPPED: &str = "Downloads stopped";

/// A profile, as the four commands answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub(crate) struct ProfileInfo {
    pub id: ProfileId,
    pub name: String,
    /// How many running or paused downloads the switch stopped (they belong to the profile that
    /// was left, and the state that goes would not know them). Left out when none: the window says
    /// `DOWNLOADS_STOPPED` when it is there.
    #[serde(rename = "downloadsStopped", default, skip_serializing_if = "is_zero")]
    pub downloads_stopped: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn info(profile: &Profile) -> ProfileInfo {
    ProfileInfo {
        id: profile.id.clone(),
        name: profile.name.clone(),
        downloads_stopped: 0,
    }
}

fn unavailable(why: &str) -> CmdError {
    CmdError::new(ErrorCode::Unavailable, why)
}

/// Is a private tab open, in the current space or any other (a private tab belongs to no space
/// and no profile on disk, R4)?
fn private_tab_open(s: &BrowserState) -> bool {
    s.tabs_everywhere().any(|t| t.private)
}

pub(super) fn refuse_private(s: &BrowserState) -> Result<(), CmdError> {
    // A switch installs a whole state, with one window's tabs in it (#29).
    super::windows::refuse_several(s)?;
    if private_tab_open(s) {
        Err(unavailable(CLOSE_PRIVATE_FIRST))
    } else {
        Ok(())
    }
}

/// The effects of leaving the current profile for `to`: every download still running or paused is
/// cancelled (its row says so, in the file of the profile that is left: the web engine would go on
/// reporting ids the next profile's state does not know), the view of every tab of the leaving
/// profile, in the current space and in the parked ones, is destroyed with no picture of the page
/// (the state that held those tabs goes with the switch, so nothing would ever draw the picture;
/// the nap of a sleeping tab goes the same way),
/// and then `SwitchProfile` hands over to the app. How many downloads were stopped.
pub(super) fn leave(ctx: &mut Ctx<'_>, to: &ProfileId) -> usize {
    let state = ctx.state();
    let running: Vec<DownloadId> = state
        .downloads
        .entries
        .iter()
        .filter(|(_, d)| d.state.is_live())
        .map(|(id, _)| *id)
        .collect();
    for id in &running {
        ctx.effect(Effect::CancelDownload { id: *id });
        ctx.emit(Event::DownloadChanged {
            id: *id,
            state: DownloadState::Cancelled,
        });
    }
    // A tab that sleeps has no view but keeps a nap in the web engine (its picture, its back-forward
    // list, its data store): it goes too, as when the tab is closed (`close_tab_events`), or it would
    // stay there for the run with nothing left that could name it.
    let viewed: Vec<TabId> = state
        .tabs_everywhere()
        .filter(|t| t.life.has_view() || t.life == Life::Sleeping)
        .map(|t| t.id)
        .collect();
    for tab in viewed {
        ctx.effect(Effect::DestroyView {
            tab,
            snapshot: false,
        });
    }
    ctx.effect(Effect::SwitchProfile {
        profile: to.clone(),
    });
    running.len()
}

fn bad_name() -> CmdError {
    CmdError::bad_params("name: 1 to 40 characters, no control characters")
}

// ---- profile.new -------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewParams {
    /// What the profile is called: trimmed, 1 to 40 characters, no control characters.
    pub name: String,
}

/// `profile.new {name}`: makes a profile (its id is the next `p<n>`) and enters it. Its file is
/// made when the app opens it, which is now; its first space is named after it. Refused with
/// `CLOSE_PRIVATE_FIRST` while a private tab is open, and at `MAX_PROFILES`.
pub(crate) struct ProfileNew;

impl Command for ProfileNew {
    const ID: &'static str = "profile.new";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = NewParams;
    type Output = ProfileInfo;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        gate(s)
    }

    fn examples() -> Vec<Example<NewParams>> {
        vec![
            Example::err(
                NewParams {
                    name: "Work".to_owned(),
                },
                ErrorCode::Unavailable,
                "spaces and profiles are off (they are by default): nothing is made",
            ),
            Example::err(
                NewParams {
                    name: String::new(),
                },
                ErrorCode::Unavailable,
                "with the flag off nothing is looked at, so not even a name that is no name",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: NewParams) -> Result<Outcome<ProfileInfo>, CmdError> {
        let name = clean_name(&p.name).ok_or_else(bad_name)?;
        let state = ctx.state();
        if state.profiles.list().len() >= MAX_PROFILES {
            return Err(unavailable("there are at most 16 profiles"));
        }
        refuse_private(state)?;
        let id = state.profiles.next_profile_id();
        let profile = Profile {
            id: id.clone(),
            name,
        };
        let mut answer = info(&profile);
        ctx.emit(Event::ProfileAdded { profile });
        ctx.emit(Event::ProfileSwitched {
            profile: id.clone(),
        });
        answer.downloads_stopped = leave(ctx, &id);
        Ok(Outcome::Ready(answer))
    }
}

// ---- profile.rename ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenameParams {
    /// The profile; the current one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileId>,
    pub name: String,
}

/// `profile.rename {profile?, name}`: changes a profile's name. Personal can be renamed too (the id
/// stays `personal`). No view and no tab is touched.
pub(crate) struct ProfileRename;

impl Command for ProfileRename {
    const ID: &'static str = "profile.rename";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = RenameParams;
    type Output = ProfileInfo;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        gate(s)
    }

    fn examples() -> Vec<Example<RenameParams>> {
        vec![Example::err(
            RenameParams {
                profile: None,
                name: "Office".to_owned(),
            },
            ErrorCode::Unavailable,
            "spaces and profiles are off (they are by default): nothing is renamed",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: RenameParams) -> Result<Outcome<ProfileInfo>, CmdError> {
        let name = clean_name(&p.name).ok_or_else(bad_name)?;
        let profiles = &ctx.state().profiles;
        let id = p.profile.unwrap_or_else(|| profiles.current().clone());
        if profiles.get(&id).is_none() {
            return Err(CmdError::not_found(format!("no profile {id}")));
        }
        let answer = ProfileInfo {
            id: id.clone(),
            name: name.clone(),
            downloads_stopped: 0,
        };
        ctx.emit(Event::ProfileRenamed { profile: id, name });
        Ok(Outcome::Ready(answer))
    }
}

// ---- profile.switch ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SwitchParams {
    pub profile: ProfileId,
}

/// `profile.switch {profile}`: enters another profile (see the module docs for the two halves).
/// The current profile is a no-op success. Refused with `CLOSE_PRIVATE_FIRST` while a private tab
/// is open.
pub(crate) struct ProfileSwitch;

impl Command for ProfileSwitch {
    const ID: &'static str = "profile.switch";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = SwitchParams;
    type Output = ProfileInfo;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        gate(s)
    }

    fn examples() -> Vec<Example<SwitchParams>> {
        vec![Example::err(
            SwitchParams {
                profile: ProfileId::personal(),
            },
            ErrorCode::Unavailable,
            "spaces and profiles are off (they are by default): nothing is switched",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, p: SwitchParams) -> Result<Outcome<ProfileInfo>, CmdError> {
        let state = ctx.state();
        let target = state
            .profiles
            .get(&p.profile)
            .ok_or_else(|| CmdError::not_found(format!("no profile {}", p.profile)))?;
        let mut answer = info(target);
        if state.profiles.current() == &p.profile {
            return Ok(Outcome::Ready(answer));
        }
        refuse_private(state)?;
        ctx.emit(Event::ProfileSwitched {
            profile: p.profile.clone(),
        });
        answer.downloads_stopped = leave(ctx, &p.profile);
        Ok(Outcome::Ready(answer))
    }
}

// ---- profile.delete ----------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteParams {
    /// The profile; the current one when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileId>,
}

/// `profile.delete {profile?}`: removes a profile from the list and, through `Effect::DeleteProfile`,
/// its folder and its WebKit stores (the person's confirmation is the window's). Personal cannot be
/// deleted. Deleting the current profile enters Personal first (the same two halves as
/// `profile.switch`, so it is refused with `CLOSE_PRIVATE_FIRST` while a private tab is open); the
/// delete itself is the last effect, after the switch away. A script on a real world may not delete
/// a profile.
pub(crate) struct ProfileDelete;

impl Command for ProfileDelete {
    const ID: &'static str = "profile.delete";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = UI_SCRIPT;
    type Params = DeleteParams;
    type Output = ProfileInfo;

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        gate(s)
    }

    fn examples() -> Vec<Example<DeleteParams>> {
        vec![
            Example::err(
                DeleteParams { profile: None },
                ErrorCode::Unavailable,
                "spaces and profiles are off (they are by default): nothing is deleted",
            ),
            Example::err(
                DeleteParams {
                    profile: Some(ProfileId::personal()),
                },
                ErrorCode::Unavailable,
                "Personal is never deleted, and with the flag off nothing is looked at",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: DeleteParams) -> Result<Outcome<ProfileInfo>, CmdError> {
        if script_on_real_world(ctx) {
            return Err(unavailable("deleting a profile is not scriptable here"));
        }
        let state = ctx.state();
        let id = p
            .profile
            .unwrap_or_else(|| state.profiles.current().clone());
        if id.is_personal() {
            return Err(unavailable("Personal cannot be deleted"));
        }
        let doomed = state
            .profiles
            .get(&id)
            .ok_or_else(|| CmdError::not_found(format!("no profile {id}")))?;
        let mut answer = info(doomed);
        let leaving = state.profiles.current() == &id;
        if leaving {
            refuse_private(state)?;
            ctx.emit(Event::ProfileSwitched {
                profile: ProfileId::personal(),
            });
        }
        ctx.emit(Event::ProfileRemoved {
            profile: id.clone(),
        });
        if leaving {
            answer.downloads_stopped = leave(ctx, &ProfileId::personal());
        }
        ctx.effect(Effect::DeleteProfile { profile: id });
        Ok(Outcome::Ready(answer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Surface;

    #[test]
    fn the_four_commands_are_for_the_window_and_scripts_and_gated_by_the_flag() {
        let specs = all();
        let ids: Vec<&str> = specs.iter().map(CommandSpec::id).collect();
        assert_eq!(
            ids,
            [
                "profile.new",
                "profile.rename",
                "profile.switch",
                "profile.delete"
            ]
        );
        let on = BrowserState {
            settings: emblem_blueprint::Settings {
                flags: emblem_blueprint::Flags {
                    spaces: true,
                    ..emblem_blueprint::Flags::default()
                },
                ..emblem_blueprint::Settings::default()
            },
            ..BrowserState::default()
        };
        for spec in &specs {
            assert!(spec.surfaces().contains(Surface::Ui), "{}", spec.id());
            assert!(spec.surfaces().contains(Surface::Script), "{}", spec.id());
            assert!(
                !spec.surfaces().contains(Surface::Internal),
                "{}",
                spec.id()
            );
            let off = spec.is_available(&BrowserState::default());
            assert_eq!(off.map_err(|e| e.code), Err(ErrorCode::Unavailable));
            assert!(spec.is_available(&on).is_ok(), "{}", spec.id());
        }
    }
}
