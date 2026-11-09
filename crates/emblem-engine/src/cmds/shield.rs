//! `shield.*`: the ad and tracker Shield. The rules are the shipped list (`shield::DEFAULT`) as
//! WebKit content-blocker JSON, plus one "ignore the rest" rule for each host the person paused.
//! A command that changes what the rules should be asks the web engine to install the new list
//! (`Effect::InstallRules`), or to remove the one it has (`Effect::RemoveRules`) when the Shield
//! is off or there is nothing to block: WebKit refuses to compile a list with no rules, so `[]` is
//! never sent.
//!
//! The list is named by the hash of its JSON (`shield::content_rules_hash`), so a list with a
//! paused host is not taken for the one without it. Its identifier in the web engine is
//! `shield::rule_list_id(&hash)`.

use std::collections::BTreeSet;

use emblem_domain::shield::{DEFAULT, RuleSet, content_rules_hash, plain_host, to_content_rules};
use emblem_domain::{BrowserState, Event};
use emblem_primitives::{DisabledReason, ErrorCode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::NoParams;
use crate::{
    Access, CmdError, Command, CommandSpec, Ctx, Effect, Example, Kind, Outcome, Surfaces, spec,
};

pub(super) fn all() -> Vec<CommandSpec> {
    vec![spec::<ShieldPause>(), spec::<ShieldInstall>()]
}

/// What `to_content_rules` writes for a set with nothing in it.
const NO_RULES: &str = "[]";

/// The effect that puts `set` (and the pause rules for `paused`) in force: `InstallRules`, or
/// `RemoveRules` when it compiles to no rule at all.
fn rules_effect(set: &RuleSet, paused: &BTreeSet<String>) -> Effect {
    let json = to_content_rules(set, paused);
    if set.rules.is_empty() || json == NO_RULES {
        return Effect::RemoveRules;
    }
    let hash = content_rules_hash(&json);
    Effect::InstallRules { json, hash }
}

/// The effect for the shipped list: `RemoveRules` while the Shield is off (`shield_on` is false),
/// else `rules_effect`. `shield_on` and `paused` are the switch and the paused hosts to build the
/// rules for, which are the state's own except for a command that changes them
/// (`settings.set`). In a test world (`world_is_test`) the app's `shield_test_extra` rules come
/// after the shipped ones (R9: never in a real world).
pub(super) fn shield_effect(
    state: &BrowserState,
    shield_on: bool,
    paused: &BTreeSet<String>,
) -> Result<Effect, CmdError> {
    if !shield_on {
        return Ok(Effect::RemoveRules);
    }
    // The list is compiled into the binary and a test parses it, so this is a bug if it fails.
    let mut set = RuleSet::parse(DEFAULT)
        .map_err(|e| CmdError::new(ErrorCode::Internal, format!("the shipped Shield list: {e}")))?;
    if state.world_is_test && !state.shield_test_extra.is_empty() {
        let mut rules = set.rules;
        rules.extend(state.shield_test_extra.iter().cloned());
        set = RuleSet::new(rules);
    }
    Ok(rules_effect(&set, paused))
}

// ---- shield.install ---------------------------------------------------------------------------

/// `shield.install {}`, INTERNAL: the app runs it at launch, once the web engine is up. Installs
/// the shipped list with the paused hosts of the settings (or removes the rules, when the Shield
/// is off). It changes no state.
pub(crate) struct ShieldInstall;

impl Command for ShieldInstall {
    const ID: &'static str = "shield.install";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::INTERNAL;
    type Params = NoParams;
    type Output = ();

    fn examples() -> Vec<Example<NoParams>> {
        vec![Example::ok(
            NoParams {},
            "install the Shield rules at launch",
        )]
    }

    fn run(ctx: &mut Ctx<'_>, _: NoParams) -> Result<Outcome<()>, CmdError> {
        let state = ctx.state();
        let effect = shield_effect(
            state,
            state.settings.shield,
            &state.settings.shield_paused_hosts,
        )?;
        ctx.effect(effect);
        Ok(Outcome::Ready(()))
    }
}

// ---- shield.pause -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct PauseParams {
    /// The site's host name (`example.com`): it and its subdomains. Lower-cased, and one trailing
    /// dot dropped.
    pub host: String,
    /// `true` pauses the Shield there, `false` turns it back on.
    pub paused: bool,
}

const NOT_FROM_PRIVATE: DisabledReason = DisabledReason {
    code: ErrorCode::Unavailable,
    message: "not from a private tab",
};

/// `shield.pause {host, paused}`, UI only: pauses the Shield on a site, or lifts the pause
/// (`ShieldPaused`, saved with the settings), and installs the rules for the new set of hosts.
///
/// `Unavailable` ("not from a private tab") while the selected tab is private: the paused host
/// would be saved with the settings, a trace of what a private tab visited (R4). `BadParams` for
/// a host that is not a plain host name (`plain_host`).
pub(crate) struct ShieldPause;

impl Command for ShieldPause {
    const ID: &'static str = "shield.pause";
    const KIND: Kind = Kind::Action;
    const ACCESS: Access = Access::Open;
    const SURFACES: Surfaces = Surfaces::UI;
    type Params = PauseParams;
    type Output = ();

    fn available(s: &BrowserState) -> Result<(), DisabledReason> {
        if s.strip.selected_tab().is_some_and(|t| t.private) {
            Err(NOT_FROM_PRIVATE)
        } else {
            Ok(())
        }
    }

    fn examples() -> Vec<Example<PauseParams>> {
        vec![
            Example::ok(
                PauseParams {
                    host: "example.com".to_owned(),
                    paused: true,
                },
                "pause the Shield on a site",
            ),
            Example::ok(
                PauseParams {
                    host: "Example.com.".to_owned(),
                    paused: false,
                },
                "turn it back on (the host is normalised)",
            ),
            Example::err(
                PauseParams {
                    host: String::new(),
                    paused: true,
                },
                ErrorCode::BadParams,
                "not a host",
            ),
        ]
    }

    fn run(ctx: &mut Ctx<'_>, p: PauseParams) -> Result<Outcome<()>, CmdError> {
        let host = plain_host(&p.host).ok_or_else(|| {
            CmdError::bad_params(format!("`{}` is not a host name", p.host.trim()))
        })?;
        let state = ctx.state();
        // The rules for the hosts as they will be once the event is applied.
        let mut paused = state.settings.shield_paused_hosts.clone();
        if p.paused {
            paused.insert(host.clone());
        } else {
            paused.remove(&host);
        }
        let effect = shield_effect(state, state.settings.shield, &paused)?;
        ctx.emit(Event::ShieldPaused {
            host,
            paused: p.paused,
        });
        ctx.effect(effect);
        Ok(Outcome::Ready(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::shield::Rule;

    fn block(domain: &str) -> Rule {
        Rule::Block {
            domain: domain.to_owned(),
        }
    }

    #[test]
    fn a_set_with_no_rules_removes_instead_of_installing_an_empty_list() {
        let none = RuleSet::new(Vec::new());
        assert_eq!(rules_effect(&none, &BTreeSet::new()), Effect::RemoveRules);
        // Pause rules on their own undo nothing: still nothing to install.
        let paused = BTreeSet::from(["example.com".to_owned()]);
        assert_eq!(rules_effect(&none, &paused), Effect::RemoveRules);
        // A set whose rules are all invalid compiles to `[]` as well.
        let invalid = RuleSet::new(vec![block("not a domain")]);
        assert_eq!(to_content_rules(&invalid, &BTreeSet::new()), NO_RULES);
        assert_eq!(
            rules_effect(&invalid, &BTreeSet::new()),
            Effect::RemoveRules
        );
    }

    #[test]
    fn a_set_with_rules_installs_them_named_by_the_hash_of_the_json() {
        let set = RuleSet::new(vec![block("ads.example")]);
        let Effect::InstallRules { json, hash } = rules_effect(&set, &BTreeSet::new()) else {
            panic!("expected InstallRules");
        };
        assert_eq!(json, to_content_rules(&set, &BTreeSet::new()));
        assert_eq!(hash, content_rules_hash(&json));
        // The same rules with a paused host are another list.
        let paused = BTreeSet::from(["example.com".to_owned()]);
        let Effect::InstallRules { hash: other, .. } = rules_effect(&set, &paused) else {
            panic!("expected InstallRules");
        };
        assert_ne!(hash, other);
    }

    #[test]
    fn the_shipped_list_installs_unless_the_shield_is_off() {
        let paused = BTreeSet::new();
        let mut state = BrowserState::default();
        assert!(matches!(
            shield_effect(&state, state.settings.shield, &paused),
            Ok(Effect::InstallRules { .. })
        ));
        state.settings.shield = false;
        assert_eq!(
            shield_effect(&state, state.settings.shield, &paused),
            Ok(Effect::RemoveRules)
        );
        // The switch asked about is the one given, not the state's: `settings.set` asks about
        // the value it is about to write.
        assert!(matches!(
            shield_effect(&state, true, &paused),
            Ok(Effect::InstallRules { .. })
        ));
    }

    fn installed_json(state: &BrowserState) -> String {
        match shield_effect(state, state.settings.shield, &BTreeSet::new()) {
            Ok(Effect::InstallRules { json, .. }) => json,
            other => panic!("expected InstallRules, got {other:?}"),
        }
    }

    #[test]
    fn test_extra_rules_count_only_in_a_test_world() {
        let shipped = installed_json(&BrowserState::default());
        let mut state = BrowserState {
            shield_test_extra: vec![block("ads.localhost")],
            ..BrowserState::default()
        };
        // A real world ignores them, even if the app had set them (R9).
        assert_eq!(installed_json(&state), shipped);
        state.world_is_test = true;
        let with_extra = installed_json(&state);
        assert_ne!(with_extra, shipped);
        assert!(with_extra.contains("ads\\\\.localhost"), "{with_extra}");
        // The shipped rules are all still there, first.
        assert!(with_extra.starts_with(shipped.trim_end_matches(']')));
    }
}
