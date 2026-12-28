//! `settings.set {key, value}`: the one command behind every control of the Settings page (F11,
//! R6), UI only. The settings are the person's: a script cannot change one, and neither can the
//! engine's own wiring. The one exception is `settings.setForTest`, the bench's `settings.set` in a
//! test world only (`Unavailable` anywhere else): a test run that has to change a setting.
//!
//! The page and this command read the same schema (`Settings::fields()`, `Flags::fields()`), so
//! the command knows no setting by name:
//!
//! - `key` is a field's key: a setting's name (`shield`), or `flags.<name>` for a flag. A key that
//!   names no field, the container `flags`, or a flag without its prefix is `BadParams`.
//! - A field whose feature is not built yet (`Status::NotYet`) is `Unavailable`, "not available
//!   yet", whatever the value (nothing is a setting before it is a feature, R6).
//! - `value` is checked against the field's kind, and anything else is `BadParams`:
//!   - a switch takes a bool;
//!   - a picker takes one of its listed values;
//!   - a stepper takes a whole number of milliseconds from `min_ms` to `max_ms`;
//!   - a host set takes a list of at most `HOST_SET_MAX` (200) host names, each made as
//!     `shield.pause` makes its host (`plain_host`: trimmed, lower case, one trailing dot
//!     dropped). The list is cut at 200 as it comes, before any entry is read, so a huge list
//!     costs nothing; two spellings of one host are one entry. `popup_sites` holds registrable
//!     domains, the form the pop-up ledger looks a site up by (`popups::site_of`), so a host
//!     there is the site it belongs to (`www.example.com` is `example.com`); a bare public
//!     suffix (`com`, `github.io`), which no page's site is, is refused.
//!     `agent_confirm_hosts` (MCP 3e-ii) takes its entries as `high_risk::listed_host` makes
//!     them: an internationalised name in its `xn--` form, an IPv4 address dotted, and a scheme,
//!     a path, a port, an IPv6 address or a bare domain ending refused, each with its own reason.
//! - A change that would break a safety rule is refused (`BadParams`, and nothing is written):
//!   the wait before an unused tab sleeps is at least a minute (the stepper's `min_ms`), and the
//!   low-memory wait (`pressure_warning_ms`) is never longer than the normal one
//!   (`sleep_after_ms`). Only a change to one of those two is judged by the second rule, so a file
//!   that already breaks it (edited by hand) does not lock the other controls.
//! - It emits `SettingsChanged` with the whole new settings, as `window.toggleTabsPosition` does,
//!   so the store writes them as it writes any other change. A value that is already there emits
//!   nothing.
//! - Switching the Shield, or the hosts it is paused on, also installs or removes the rules in the
//!   web engine (`Effect::InstallRules`, `RemoveRules`), as `shield.pause` does: the switch must
//!   not say off while the list is still in force.
//! - `script_socket` is read once, at launch (R9): the change is saved and does nothing now. The
//!   field says so (`FieldMeta::needs_restart`) and the page shows it.
//!
//! A private tab changes nothing here: the settings are global, and what is typed is the
//! person's, not a trace of a page.
//!
//! The messages are short reasons a person can read ("the low-memory wait (5 minutes) ..."): the
//! window shows them in its notice bar.

use emblem_blueprint::{
    FLAG_PREFIX, FieldKind, FieldMeta, HOST_SET_MAX, Settings, Status, duration_text,
};
use emblem_domain::shield::plain_host;
use emblem_domain::{BrowserState, Event, popups};
use emblem_primitives::{DisabledReason, ErrorCode, ProfileId, SiteUrl};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::profiles::{leave, refuse_private};
use super::shield::shield_effect;
use super::spaces::enter_first_space;
use super::test_world_only;
use crate::{Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome, Surfaces, spec};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<SettingsSet>(), spec::<SettingsSetForTest>()]
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetParams {
    /// The field: a setting's name (`shield`, `sleep_after_ms`), or `flags.<name>` for a flag
    /// (`flags.bookmarks_bar`).
    pub key: String,
    /// The new value: a bool, one of a picker's values, a number of milliseconds, or a list of
    /// host names, as the field's kind says.
    pub value: Value,
}

/// `settings.set {key, value}`, UI only: see the module docs.
pub(crate) struct SettingsSet;

impl Command for SettingsSet {
    const ID: &'static str = "settings.set";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = SetParams;
    type Output = ();

    fn examples() -> Vec<Example<SetParams>> {
        let p = |key: &str, value: Value| SetParams {
            key: key.to_owned(),
            value,
        };
        vec![
            Example::ok(p("shield", json!(false)), "turn the Shield off"),
            Example::ok(
                p("tabs_position", json!("top")),
                "the tab strip along the top",
            ),
            Example::ok(
                p("space_motion", json!("follow")),
                "the sidebar follows two fingers when going to another Space",
            ),
            Example::ok(
                p("window_style", json!("space")),
                "the window lit by the Space's colour",
            ),
            Example::ok(
                p("sleep_after_ms", json!(1_800_000)),
                "unused tabs sleep after 30 minutes",
            ),
            Example::ok(
                p("keep_awake_hosts", json!(["Meet.Example.com."])),
                "a host set (the host is normalised)",
            ),
            Example::ok(
                p("flags.bookmarks_bar", json!(true)),
                "a flag is a switch under `flags.`",
            ),
            Example::err(
                p("tabs_position", json!("bottom")),
                ErrorCode::BadParams,
                "not one of the picker's values",
            ),
            Example::err(
                p("space_motion", json!("spin")),
                ErrorCode::BadParams,
                "not one of the picker's values",
            ),
            Example::err(
                p("window_style", json!("glass")),
                ErrorCode::BadParams,
                "not one of the picker's values",
            ),
            Example::err(
                p("sleep_after_ms", json!(30_000)),
                ErrorCode::BadParams,
                "tabs never sleep sooner than a minute",
            ),
            Example::err(
                p("pressure_warning_ms", json!(3_600_000)),
                ErrorCode::BadParams,
                "the low-memory wait cannot be longer than the normal one",
            ),
            Example::err(
                p("no_such_setting", json!(true)),
                ErrorCode::BadParams,
                "unknown key",
            ),
            Example::err(
                p("flags.easylist", json!(true)),
                ErrorCode::Unavailable,
                "the feature is not built yet",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: SetParams) -> Result<Outcome<()>, CmdError> {
        let field = Settings::field(&p.key)
            .ok_or_else(|| CmdError::bad_params(format!("there is no setting `{}`", p.key)))?;
        if field.status == Status::NotYet {
            return Err(CmdError::new(
                ErrorCode::Unavailable,
                format!("{} is not available yet", field.label),
            ));
        }
        let value = checked(field, &p.value)?;
        let old = &ctx.state().settings;
        let new = with_value(old, field.key, &value)?;
        if new == *old {
            return Ok(Outcome::Ready(()));
        }
        safe(field, &new)?;
        // The rules for the Shield as it will be once the event is applied.
        let effect =
            if new.shield != old.shield || new.shield_paused_hosts != old.shield_paused_hosts {
                Some(shield_effect(
                    ctx.state(),
                    new.shield,
                    &new.shield_paused_hosts,
                )?)
            } else {
                None
            };
        // Spaces turned off while a later space is shown: the first space is entered (the person
        // would otherwise be left on tabs with no way to switch). Turned off inside a profile other
        // than Personal, the window goes back to Personal the way `profile.switch` does (the
        // profile commands are dark with the flag off, so there would be no way back, and the
        // browser would keep writing into that profile); a private tab open refuses the change,
        // as it refuses a switch. Turned on again, nothing moves.
        let back_to_personal =
            old.flags.spaces && !new.flags.spaces && !ctx.state().profiles.current().is_personal();
        // With another window open (#29), turning Spaces off would strand it in a space it cannot
        // leave, and turning Several windows off would leave it with no way to another.
        if (old.flags.spaces && !new.flags.spaces)
            || (old.flags.several_windows && !new.flags.several_windows)
        {
            super::windows::refuse_several(ctx.state())?;
        }
        if back_to_personal {
            refuse_private(ctx.state())?;
        } else if old.flags.spaces && !new.flags.spaces {
            enter_first_space(ctx);
        }
        if old.flags.passwords != new.flags.passwords {
            super::vault::on_flag_change(ctx, new.flags.passwords);
        }
        // Split view (#28) turned on with the selected tab in a pair: its partner is on screen
        // again, and wakes (after the event: `wake_partner` reads the flag from the state, so it
        // is asked with the flag as it will be). Turned off, the state steps the partner back to
        // `Background` itself (`BrowserState::settle_on_screen`), and it sleeps by the timer.
        let split_turned_on = !old.flags.split_view && new.flags.split_view;
        ctx.emit(Event::SettingsChanged(new));
        if split_turned_on {
            super::split::wake_partner_on_flag(ctx);
        }
        if let Some(effect) = effect {
            ctx.effect(effect);
        }
        if back_to_personal {
            let personal = ProfileId::personal();
            ctx.emit(Event::ProfileSwitched {
                profile: personal.clone(),
            });
            leave(ctx, &personal);
        }
        Ok(Outcome::Ready(()))
    }
}

/// `settings.setForTest {key, value}`, SCRIPT, test worlds only: `settings.set` for a script, so
/// the bench can check that a setting survives a relaunch. It is `SettingsSet::run` itself, not a
/// copy. Anywhere but a test world it is `Unavailable`: on a real world a script cannot change a
/// setting, and `settings.set` stays UI only.
pub(crate) struct SettingsSetForTest;

impl Command for SettingsSetForTest {
    const ID: &'static str = "settings.setForTest";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::SCRIPT;
    type Params = SetParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        test_world_only(s.world_is_test)
    }

    fn examples() -> Vec<Example<SetParams>> {
        let p = |key: &str, value: Value| SetParams {
            key: key.to_owned(),
            value,
        };
        vec![
            Example::ok(
                p("search_engine", json!("kagi")),
                "searches go to Kagi (test worlds)",
            ),
            Example::err(
                p("tabs_position", json!("bottom")),
                ErrorCode::BadParams,
                "not one of the picker's values",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: SetParams) -> Result<Outcome<()>, CmdError> {
        SettingsSet::run(ctx, p)
    }
}

/// `value` as `field`'s kind takes it, in its normal form (host sets: normalised, one entry per
/// host); `BadParams` when it is none.
fn checked(field: &FieldMeta, value: &Value) -> Result<Value, CmdError> {
    let label = field.label;
    match field.kind {
        FieldKind::Bool => match value {
            Value::Bool(_) => Ok(value.clone()),
            _ => Err(CmdError::bad_params(format!(
                "{label} is a switch: it takes on or off"
            ))),
        },
        FieldKind::Choice(options) => match value.as_str() {
            Some(chosen) if options.iter().any(|(v, _)| *v == chosen) => Ok(value.clone()),
            _ => Err(CmdError::bad_params(format!(
                "{label} takes one of {}",
                options
                    .iter()
                    .map(|(v, _)| *v)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        },
        FieldKind::Duration { min_ms, max_ms, .. } => match value.as_u64() {
            Some(ms) if (min_ms..=max_ms).contains(&ms) => Ok(value.clone()),
            _ => Err(CmdError::bad_params(format!(
                "{label} must be between {} and {}",
                duration_text(min_ms),
                duration_text(max_ms)
            ))),
        },
        FieldKind::HostSet => hosts(field, value),
    }
}

/// A host set's list in its normal form: sorted and without repeats (the set's own order).
fn hosts(field: &FieldMeta, value: &Value) -> Result<Value, CmdError> {
    let Some(list) = value.as_array() else {
        return Err(CmdError::bad_params(format!(
            "{} takes a list of site names",
            field.label
        )));
    };
    // Cut before any entry is read: a huge list costs a length check, not a pass over it.
    if list.len() > HOST_SET_MAX {
        return Err(CmdError::bad_params(format!(
            "at most {HOST_SET_MAX} sites can be listed"
        )));
    }
    let mut set = std::collections::BTreeSet::new();
    for entry in list {
        let Some(text) = entry.as_str() else {
            let shown: String = entry.to_string().chars().take(30).collect();
            return Err(CmdError::bad_params(format!(
                "each site must be text, not `{shown}`"
            )));
        };
        let host = if field.key == "agent_confirm_hosts" {
            emblem_domain::high_risk::listed_host(text).map_err(CmdError::bad_params)?
        } else {
            plain_host(text)
                .and_then(|host| site_for(field, host))
                .ok_or_else(|| {
                    let shown: String = text.trim().chars().take(60).collect();
                    CmdError::bad_params(format!("`{shown}` is not a site name"))
                })?
        };
        set.insert(host);
    }
    Ok(Value::Array(set.into_iter().map(Value::String).collect()))
}

/// What a host is called in `field`'s set: itself, except in the pop-up allow list, which holds
/// registrable domains (`popups::site_of`, what the ledger looks a page's site up by). A bare
/// public suffix (`com`, `github.io`) is no site there (it would never match a page) and is
/// refused.
fn site_for(field: &FieldMeta, host: String) -> Option<String> {
    if field.key != "popup_sites" {
        return Some(host);
    }
    if emblem_domain::site_identity::is_public_suffix(&host) {
        return None;
    }
    let url = SiteUrl::parse(&format!("https://{host}/")).ok()?;
    popups::site_of(&url)
}

/// `old` with the field at `key` set to `value`, by way of its serialised form: the schema names
/// the field, the struct has the last word. A field whose entry does not fit the struct (the wrong
/// kind, or a flag that is no member of `Flags`) does not read back as sent and is `Internal`: a
/// bug in the schema, which a test of every field catches.
fn with_value(old: &Settings, key: &str, value: &Value) -> Result<Settings, CmdError> {
    let broken = |what: &str| {
        CmdError::new(
            ErrorCode::Internal,
            format!("the schema does not fit the settings at `{key}`: {what}"),
        )
    };
    let mut json = serde_json::to_value(old).map_err(|e| broken(&e.to_string()))?;
    let slot = slot(&mut json, key).ok_or_else(|| broken("no such member"))?;
    *slot = value.clone();
    let new: Settings = serde_json::from_value(json).map_err(|e| broken(&e.to_string()))?;
    // The reader is forgiving (a value of the wrong type becomes the default): look at what it made.
    let back = serde_json::to_value(&new).map_err(|e| broken(&e.to_string()))?;
    if slot_ref(&back, key) != Some(value) {
        return Err(broken("the value did not read back"));
    }
    Ok(new)
}

/// The member of the serialised settings `key` names: `shield`, or `flags.<name>`.
fn slot<'a>(json: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    let object: &mut Map<String, Value> = json.as_object_mut()?;
    match key.strip_prefix(FLAG_PREFIX) {
        Some(flag) => object.get_mut("flags")?.as_object_mut()?.get_mut(flag),
        None => object.get_mut(key),
    }
}

fn slot_ref<'a>(json: &'a Value, key: &str) -> Option<&'a Value> {
    match key.strip_prefix(FLAG_PREFIX) {
        Some(flag) => json.get("flags")?.get(flag),
        None => json.get(key),
    }
}

/// The safety rules (see the module docs) for a change to `field` that makes `new`.
fn safe(field: &FieldMeta, new: &Settings) -> Result<(), CmdError> {
    let (wait, low) = (new.sleep_after_ms, new.pressure_warning_ms);
    if matches!(field.key, "sleep_after_ms" | "pressure_warning_ms") && low > wait {
        let (low, wait) = (duration_text(low), duration_text(wait));
        return Err(CmdError::bad_params(
            if field.key == "pressure_warning_ms" {
                format!("the low-memory wait ({low}) can't be longer than the normal wait ({wait})")
            } else {
                format!(
                    "the low-memory wait ({low}) would be longer than the normal wait ({wait}); \
                 shorten it first"
                )
            },
        ));
    }
    Ok(())
}
