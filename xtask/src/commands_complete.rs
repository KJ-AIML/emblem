//! `commands-complete` (ADR-001 section 5): every command of the registry has its examples and its
//! place in the script socket's help, and every feature flag is off until turned on (R6).
//!
//! The gate builds the real registry (`emblem_engine::cmds::all()` through `Registry::build`) and
//! checks, for each command:
//! - it has at least one example;
//! - every example's params pass the command's own `check_params`;
//! - if it is on the SCRIPT surface, its id is in `HELP`, the `pub const HELP: &str` of
//!   `apps/emblem-bench/src/main.rs` (the text a person sees when they ask `emblem-bench` what a
//!   script may call);
//!
//! and, for the flags: every entry of `Flags::all()` defaults to `false`, `Settings` carries it
//! (`Settings.flags`), and `Flags::fields()` has an entry for it (a label and a switch), so the
//! Settings page, which is generated from the schema, shows a switch for it (R6). An entry that
//! names no flag is a finding too.
//!
//! A registry that does not build (a duplicate or malformed id) is one finding, since there is
//! nothing to check beyond it. Zero commands is fine: the gate prints
//! `commands-complete ok (0 commands)`.

use std::path::Path;

use emblem_blueprint::{FLAG_PREFIX, FieldKind, FieldMeta, FlagGetter, Flags, Settings};
use emblem_engine::{Registry, Surface, cmds};
use serde_json::Value;

use crate::lex::{Tok, lex};
use crate::verify::Outcome;

/// The file whose `HELP` constant lists the script commands.
const BENCH_MAIN: &str = "apps/emblem-bench/src/main.rs";
/// Where the commands are registered; the location of a finding about one.
const CMDS_DIR: &str = "crates/emblem-engine/src/cmds";
const FLAGS_FILE: &str = "crates/emblem-blueprint/src/flags.rs";

/// One finding in the shape of the other gates: where, what, and a `fix:` hint.
fn finding(location: &str, what: &str, fix: &str) -> String {
    format!("verify[commands-complete] FAIL {location}  {what}\n  fix: {fix}")
}

/// The gate: the real registry, the real `HELP`, the real flags.
pub fn gate(root: &Path) -> Result<Outcome, String> {
    let bench_path = root.join(BENCH_MAIN);
    let bench = std::fs::read_to_string(&bench_path)
        .map_err(|e| format!("read {}: {e}", bench_path.display()))?;
    let help = help_text(&bench);

    let mut findings = Vec::new();
    let count = match Registry::build(cmds::all()) {
        Ok(registry) => {
            findings.extend(check_commands(&registry, help.as_deref()));
            registry.len()
        }
        Err(e) => {
            findings.push(finding(
                CMDS_DIR,
                &format!("the registry does not build: {e}"),
                "give every command its own id, `<entity>.<verb>`",
            ));
            0
        }
    };

    let settings = serde_json::to_value(Settings::default())
        .map_err(|e| format!("Settings::default() is not JSON: {e}"))?;
    findings.extend(check_flags(
        Flags::all(),
        &Settings::default().flags,
        &settings,
        &emblem_blueprint::GRADUATED,
    ));
    findings.extend(check_flag_switches(Flags::all(), Flags::fields()));

    Ok(if findings.is_empty() {
        Outcome::PassWith(format!("{count} commands"))
    } else {
        Outcome::Findings(findings)
    })
}

/// The per-command rules over a built registry. `help` is the text of `HELP`, or `None` when the
/// bench file has no such constant.
pub fn check_commands(registry: &Registry, help: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let on_script = |s: &emblem_engine::CommandSpec| s.surfaces().contains(Surface::Script);

    if help.is_none() && registry.iter().any(on_script) {
        out.push(finding(
            BENCH_MAIN,
            "no top-level `pub const HELP: &str`",
            "add the constant at the top level of the file (not inside a `mod`, a function or an impl): the text `emblem-bench` prints, naming every SCRIPT command",
        ));
    }
    for spec in registry.iter() {
        let id = spec.id();
        let examples = spec.examples();
        if examples.is_empty() {
            out.push(finding(
                CMDS_DIR,
                &format!("{id}: no example"),
                "return at least one `Example` from `Command::examples`: docs, the script help and panic_hunt read them",
            ));
        }
        for (n, example) in examples.iter().enumerate() {
            if let Err(e) = spec.check_params(&example.params) {
                out.push(finding(
                    CMDS_DIR,
                    &format!("{id}: example {} does not pass check_params: {e}", n + 1),
                    "make the example's params a value of the command's `Params` type that its own deserializer accepts",
                ));
            }
        }
        if let Some(help) = help
            && on_script(spec)
            && !mentions(help, id)
        {
            out.push(finding(
                BENCH_MAIN,
                &format!("{id}: a SCRIPT command that `HELP` does not list"),
                "name the command in `HELP`, in apps/emblem-bench/src/main.rs",
            ));
        }
    }
    out
}

/// The flag rules (R6): each flag of `all` is off in `defaults`, unless it is one of `graduated`
/// (ADR-013: a flag that graduated is on by default, by a recorded decision), and has an entry
/// under `flags` in the serialized default `settings`. A graduated name that is no flag of `all`,
/// or that is still off, is a finding too: the list and the defaults stay in step.
pub fn check_flags(
    all: &[(&str, FlagGetter)],
    defaults: &Flags,
    settings: &Value,
    graduated: &[&str],
) -> Vec<String> {
    let mut out = Vec::new();
    let entries = settings.get("flags").and_then(Value::as_object);
    if entries.is_none() {
        out.push(finding(
            FLAGS_FILE,
            "Settings has no `flags` object",
            "give `Settings` a `flags: Flags` field, so every flag has a switch in the Settings page",
        ));
    }
    for name in graduated {
        match all.iter().find(|(n, _)| n == name) {
            None => out.push(finding(
                FLAGS_FILE,
                &format!("graduated flag `{name}` is no flag"),
                "list only flags of `Flags::all` in `GRADUATED` (ADR-013)",
            )),
            Some((_, get)) if !get(defaults) => out.push(finding(
                FLAGS_FILE,
                &format!("graduated flag `{name}` defaults to false"),
                "a graduated flag is on by default (ADR-013): default it to true, or take it off `GRADUATED`",
            )),
            Some(_) => {}
        }
    }
    for (name, get) in all {
        if get(defaults) && !graduated.contains(name) {
            out.push(finding(
                FLAGS_FILE,
                &format!("flag `{name}` defaults to true"),
                "a new feature is off until the person turns it on (R6): default it to false, or graduate it by an ADR (ADR-013)",
            ));
        }
        if entries.is_some_and(|e| !e.contains_key(*name)) {
            out.push(finding(
                FLAGS_FILE,
                &format!("flag `{name}` has no entry in the default Settings"),
                "list the flag in `Flags` (and in `Flags::all`) so `Settings.flags` carries it",
            ));
        }
    }
    out
}

/// The switch rule (R6): each flag of `all` has an entry in `fields` (`Flags::fields()`, keyed
/// `flags.<name>`) with a label and a bool control, and no entry names a flag that is not in `all`.
/// The Settings page lists the entries, so a flag without one would be a feature nobody can turn
/// on, or one that is on with no way to see it.
pub fn check_flag_switches(all: &[(&str, FlagGetter)], fields: &[FieldMeta]) -> Vec<String> {
    let mut out = Vec::new();
    for (name, _) in all {
        let key = format!("{FLAG_PREFIX}{name}");
        let mut entries = fields.iter().filter(|f| f.key == key);
        let Some(entry) = entries.next() else {
            out.push(finding(
                FLAGS_FILE,
                &format!("flag `{name}` has no switch: `Flags::fields()` has no `{key}` entry"),
                "add a `FieldMeta` for the flag to `Flags::fields()` (a label, a help line, `FieldKind::Bool`), so the Settings page shows its switch",
            ));
            continue;
        };
        if entries.next().is_some() {
            out.push(finding(
                FLAGS_FILE,
                &format!("flag `{name}` has two entries in `Flags::fields()`"),
                "keep one `FieldMeta` per flag",
            ));
        }
        if entry.label.trim().is_empty() {
            out.push(finding(
                FLAGS_FILE,
                &format!("flag `{name}` has a switch with no label"),
                "give the flag's `FieldMeta` a label the person can read",
            ));
        }
        if entry.kind != FieldKind::Bool {
            out.push(finding(
                FLAGS_FILE,
                &format!("flag `{name}` is not a switch: its `FieldMeta` is not `FieldKind::Bool`"),
                "a flag is on or off: make its `FieldMeta` a `FieldKind::Bool`",
            ));
        }
    }
    for f in fields {
        let known = f
            .key
            .strip_prefix(FLAG_PREFIX)
            .is_some_and(|name| all.iter().any(|(n, _)| *n == name));
        if !known {
            out.push(finding(
                FLAGS_FILE,
                &format!("`Flags::fields()` has `{}`, which is no flag", f.key),
                "name the entry `flags.<flag>` for a flag listed in `Flags::all()`, or remove it",
            ));
        }
    }
    out
}

/// The text of the top-level `pub const HELP: &str = ...;` in a source file: every string literal
/// between the `=` and the `;`, joined (so a `concat!` of literals reads as one text). A comment
/// or a string elsewhere in the file is not part of it, and neither is a `HELP` inside a `mod`, a
/// function or an impl, or one that is not `pub`. `None` if the file has no such constant.
pub fn help_text(src: &str) -> Option<String> {
    let tokens = lex(src).tokens;
    let toks: Vec<&Tok> = tokens.iter().map(|t| &t.tok).collect();
    // The brace depth before each token: only depth 0 is the top level of the file.
    let mut depth = 0_usize;
    let depths: Vec<usize> = toks
        .iter()
        .map(|t| {
            let before = depth;
            match t {
                Tok::Punct('{') => depth += 1,
                Tok::Punct('}') => depth = depth.saturating_sub(1),
                _ => {}
            }
            before
        })
        .collect();
    let is_ident = |t: &Tok, name: &str| matches!(t, Tok::Ident(s) if s == name);
    let at = toks.windows(6).enumerate().position(|(i, w)| {
        depths.get(i) == Some(&0)
            && is_ident(w[0], "pub")
            && is_ident(w[1], "const")
            && is_ident(w[2], "HELP")
            && matches!(w[3], Tok::Punct(':'))
            && matches!(w[4], Tok::Punct('&'))
            && is_ident(w[5], "str")
    })?;
    let after = toks.get(at + 6..)?;
    let eq = after.iter().position(|t| matches!(t, Tok::Punct('=')))?;
    let mut text = String::new();
    for t in after.get(eq + 1..)? {
        match t {
            Tok::Punct(';') => return Some(text),
            Tok::Str(s) => text.push_str(s),
            _ => {}
        }
    }
    None
}

/// Does `help` name the command `id`? As a whole word: `tab.new` is not in `tab.newPrivate` nor
/// in `subtab.new`.
pub fn mentions(help: &str, id: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    help.match_indices(id).any(|(i, _)| {
        let before = help.get(..i).and_then(|s| s.chars().next_back());
        let after = help.get(i + id.len()..).and_then(|s| s.chars().next());
        !before.is_some_and(|c| word(c) || c == '.') && !after.is_some_and(word)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_engine::{
        Access, CmdError, Command, CommandSpec, Ctx, Example, Kind, Outcome as CmdOutcome,
        Surfaces, spec,
    };
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize, Serializer};

    /// A query on `$surfaces` with `()` params and the examples `$examples`.
    macro_rules! cmd {
        ($name:ident, $id:literal, $surfaces:expr, $examples:expr) => {
            struct $name;
            impl Command for $name {
                const ID: &'static str = $id;
                const KIND: Kind = Kind::Query;
                const ACCESS: Access = Access::Open;
                const SURFACES: Surfaces = $surfaces;
                type Params = ();
                type Output = ();
                fn examples() -> Vec<Example<()>> {
                    $examples
                }
                fn run(_: &mut Ctx<'_>, _: ()) -> Result<CmdOutcome<()>, CmdError> {
                    Ok(CmdOutcome::Ready(()))
                }
            }
        };
    }

    const UI_AND_SCRIPT: Surfaces = Surfaces::UI.union(Surfaces::SCRIPT);

    cmd!(TabNew, "tab.new", UI_AND_SCRIPT, vec![Example::ok((), "")]);
    cmd!(
        TabNewPrivate,
        "tab.newPrivate",
        UI_AND_SCRIPT,
        vec![Example::ok((), "")]
    );
    cmd!(
        WindowToggle,
        "window.toggle",
        Surfaces::UI,
        vec![Example::ok((), "")]
    );
    cmd!(
        Internal,
        "tabs.tick",
        Surfaces::INTERNAL,
        vec![Example::ok((), "")]
    );
    cmd!(NoExample, "page.text", Surfaces::SCRIPT, Vec::new());

    /// Params that serialize to something they cannot be read back from.
    #[derive(Serialize, Deserialize, JsonSchema)]
    struct Lopsided {
        #[serde(serialize_with = "as_text")]
        n: u32,
    }

    fn as_text<S: Serializer>(_: &u32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str("not a number")
    }

    struct BadExample;
    impl Command for BadExample {
        const ID: &'static str = "page.shot";
        const KIND: Kind = Kind::Query;
        const ACCESS: Access = Access::Open;
        const SURFACES: Surfaces = Surfaces::UI;
        type Params = Lopsided;
        type Output = ();
        fn examples() -> Vec<Example<Lopsided>> {
            vec![Example::ok(Lopsided { n: 1 }, "")]
        }
        fn run(_: &mut Ctx<'_>, _: Lopsided) -> Result<CmdOutcome<()>, CmdError> {
            Ok(CmdOutcome::Ready(()))
        }
    }

    fn registry(specs: Vec<CommandSpec>) -> Registry {
        Registry::build(vec![specs]).unwrap()
    }

    #[test]
    fn complete_commands_pass() {
        let r = registry(vec![
            spec::<TabNew>(),
            spec::<TabNewPrivate>(),
            spec::<WindowToggle>(),
            spec::<Internal>(),
        ]);
        let help = "emblem-bench can call: tab.new, tab.newPrivate";
        assert_eq!(check_commands(&r, Some(help)), Vec::<String>::new());
        // No command, nothing to say: the state of the repo before Task 13.
        assert!(check_commands(&registry(Vec::new()), None).is_empty());
    }

    #[test]
    fn a_command_without_an_example_is_a_finding() {
        let r = registry(vec![spec::<NoExample>()]);
        let f = check_commands(&r, Some("page.text"));
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("page.text: no example"), "{}", f[0]);
        assert!(
            f[0].starts_with("verify[commands-complete] FAIL "),
            "{}",
            f[0]
        );
        assert!(f[0].contains("\n  fix: "), "{}", f[0]);
    }

    #[test]
    fn an_example_that_fails_check_params_is_a_finding() {
        let r = registry(vec![spec::<BadExample>()]);
        let f = check_commands(&r, Some(""));
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(
            f[0].contains("page.shot: example 1 does not pass check_params"),
            "{}",
            f[0]
        );
        assert!(
            f[0].contains("bad params at n"),
            "names the field: {}",
            f[0]
        );
    }

    #[test]
    fn a_script_command_must_be_in_help_and_others_need_not() {
        let r = registry(vec![
            spec::<TabNew>(),
            spec::<WindowToggle>(),
            spec::<Internal>(),
        ]);
        // `tab.newPrivate` in the text is not `tab.new`.
        let f = check_commands(&r, Some("calls: tab.newPrivate, window.toggle, tabs.tick"));
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(
            f[0].contains("tab.new: a SCRIPT command that `HELP` does not list"),
            "{}",
            f[0]
        );
        assert!(f[0].contains(BENCH_MAIN), "{}", f[0]);
        // Listed, the finding is gone; the UI-only and the internal command never needed to be.
        assert!(check_commands(&r, Some("tab.new")).is_empty());
    }

    #[test]
    fn a_script_command_with_no_help_constant_is_one_finding() {
        let r = registry(vec![spec::<TabNew>(), spec::<TabNewPrivate>()]);
        let f = check_commands(&r, None);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(
            f[0].contains("no top-level `pub const HELP: &str`"),
            "{}",
            f[0]
        );
        assert!(
            f[0].contains("not inside a `mod`"),
            "says where it must be: {}",
            f[0]
        );
        // Without a SCRIPT command the constant is not needed.
        let r = registry(vec![spec::<WindowToggle>()]);
        assert!(check_commands(&r, None).is_empty());
    }

    #[test]
    fn help_text_is_the_literals_of_the_constant_and_nothing_else() {
        let src = r##"
            //! tab.docs is only a comment
            const OTHER: &str = "tab.other";
            // pub const HELP: &str = "tab.commented";
            pub const HELP: &str = concat!("tab.one\n", r#"tab.two"#, "tab.three");
            fn main() { println!("tab.main"); }
        "##;
        let help = help_text(src).unwrap();
        assert_eq!(help, "tab.one\\ntab.twotab.three");
        for gone in ["tab.docs", "tab.other", "tab.commented", "tab.main"] {
            assert!(!help.contains(gone), "{gone}");
        }
        assert_eq!(
            help_text(r#"pub const HELP: &str = "";"#),
            Some(String::new())
        );
        assert_eq!(
            help_text(r#"pub const HELP: &str = "a" ; const X: &str = "b";"#),
            Some("a".into())
        );
        assert_eq!(help_text("fn main() {}"), None);
        // Only a top-level `pub const`: one in a module, a function or an impl is not the one the
        // bench prints, and a private one is not public.
        for hidden in [
            r#"mod help { pub const HELP: &str = "tab.new"; }"#,
            r#"fn main() { pub const HELP: &str = "tab.new"; }"#,
            r#"impl X { pub const HELP: &str = "tab.new"; }"#,
            r#"const HELP: &str = "tab.new";"#,
        ] {
            assert_eq!(help_text(hidden), None, "{hidden}");
        }
        // After a block closes, the top level is back.
        let src = r#"mod a { const X: u8 = 1; } pub const HELP: &str = "tab.new";"#;
        assert_eq!(help_text(src), Some("tab.new".into()));
        // A top-level one wins over one inside a module that comes first.
        let src = r#"mod m { pub const HELP: &str = "inner"; } pub const HELP: &str = "outer";"#;
        assert_eq!(help_text(src), Some("outer".into()));
        assert_eq!(
            help_text(r#"pub const HELP: u8 = 1; const X: &str = "x";"#),
            None
        );
        // An unterminated constant is not a text.
        assert_eq!(help_text(r#"pub const HELP: &str = "a""#), None);
    }

    #[test]
    fn help_is_matched_by_whole_ids() {
        assert!(mentions("tab.new", "tab.new"));
        assert!(mentions("  tab.new  open a tab", "tab.new"));
        assert!(mentions("tab.new, tab.close", "tab.new"));
        assert!(mentions("see tab.new.", "tab.new"));
        assert!(mentions("- tab.close\n- tab.new\n", "tab.new"));
        assert!(!mentions("tab.newPrivate", "tab.new"));
        assert!(!mentions("tab.new_window", "tab.new"));
        assert!(!mentions("subtab.new", "tab.new"));
        assert!(!mentions("x.tab.new", "tab.new"));
        assert!(!mentions("", "tab.new"));
        // The second place counts when the first is a longer id.
        assert!(mentions("tab.newPrivate and tab.new", "tab.new"));
    }

    #[test]
    fn real_flags_are_off_and_in_the_default_settings() {
        let settings = serde_json::to_value(Settings::default()).unwrap();
        let f = check_flags(
            Flags::all(),
            &Settings::default().flags,
            &settings,
            &emblem_blueprint::GRADUATED,
        );
        assert!(f.is_empty(), "{f:?}");
    }

    #[test]
    fn only_a_graduated_flag_may_default_on() {
        let settings = serde_json::json!({ "flags": { "grown": true, "sneaky": true } });
        let all: &[(&str, FlagGetter)] = &[("grown", |_| true), ("sneaky", |_| true)];
        let f = check_flags(all, &Flags::default(), &settings, &["grown"]);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("flag `sneaky` defaults to true"), "{}", f[0]);
        // A graduated name that is no flag, or a graduated flag that is off, is a finding.
        let off: &[(&str, FlagGetter)] = &[("grown", |_| false)];
        let f = check_flags(off, &Flags::default(), &settings, &["grown", "ghost"]);
        assert_eq!(f.len(), 2, "{f:?}");
        assert!(
            f.iter()
                .any(|x| x.contains("graduated flag `ghost` is no flag"))
        );
        assert!(
            f.iter()
                .any(|x| x.contains("graduated flag `grown` defaults to false"))
        );
    }

    #[test]
    fn a_flag_that_defaults_on_is_a_finding() {
        let settings = serde_json::json!({ "flags": { "sneaky": true, "calm": false } });
        let all: &[(&str, FlagGetter)] = &[("sneaky", |_| true), ("calm", |_| false)];
        let f = check_flags(all, &Flags::default(), &settings, &[]);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("flag `sneaky` defaults to true"), "{}", f[0]);
        assert!(f[0].contains("R6"), "{}", f[0]);
    }

    #[test]
    fn a_flag_with_no_settings_entry_is_a_finding() {
        let all: &[(&str, FlagGetter)] = &[("listed", |_| false), ("lost", |_| false)];
        let settings = serde_json::json!({ "flags": { "listed": false } });
        let f = check_flags(all, &Flags::default(), &settings, &[]);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(
            f[0].contains("flag `lost` has no entry in the default Settings"),
            "{}",
            f[0]
        );
        // No `flags` object at all: one finding for that, and one per flag for its entry.
        let f = check_flags(
            all,
            &Flags::default(),
            &serde_json::json!({ "shield": true }),
            &[],
        );
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("Settings has no `flags` object"), "{}", f[0]);
        let f = check_flags(
            all,
            &Flags::default(),
            &serde_json::json!({ "flags": 3 }),
            &[],
        );
        assert_eq!(f.len(), 1, "{f:?}");
    }

    // ---- every flag has a switch (R6) ----------------------------------------------------------

    use emblem_blueprint::Section;

    const fn switch(key: &'static str, label: &'static str) -> FieldMeta {
        FieldMeta::new(key, Section::General, label, "help.", FieldKind::Bool)
    }

    #[test]
    fn every_flag_has_a_switch() {
        // The real flags, against the real entries.
        let f = check_flag_switches(Flags::all(), Flags::fields());
        assert!(f.is_empty(), "{f:?}");
        assert!(!Flags::fields().is_empty());
        // The gate as a whole says so too.
        assert!(gate(&crate::repo_root()).unwrap().passed());
    }

    #[test]
    fn a_flag_without_a_field_is_a_finding() {
        let all: &[(&str, FlagGetter)] = &[("listed", |_| false), ("lost", |_| false)];
        let fields = [switch("flags.listed", "Listed")];
        let f = check_flag_switches(all, &fields);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("flag `lost` has no switch"), "{}", f[0]);
        assert!(f[0].contains("flags.lost"), "{}", f[0]);
        assert!(f[0].contains("\n  fix: "), "{}", f[0]);
        // No entries at all: one finding per flag.
        assert_eq!(check_flag_switches(all, &[]).len(), 2);
        // The entry has to carry the prefix: the bare name is the wrong key.
        let f = check_flag_switches(&all[..1], &[switch("listed", "Listed")]);
        assert_eq!(
            f.len(),
            2,
            "no `flags.listed`, and `listed` names no flag: {f:?}"
        );
    }

    #[test]
    fn a_flag_with_a_blank_label_or_no_bool_control_is_a_finding() {
        let all: &[(&str, FlagGetter)] = &[("a", |_| false)];
        let f = check_flag_switches(all, &[switch("flags.a", "  ")]);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(
            f[0].contains("flag `a` has a switch with no label"),
            "{}",
            f[0]
        );
        let picker = FieldMeta::new(
            "flags.a",
            Section::General,
            "A",
            "help.",
            FieldKind::HostSet,
        );
        let f = check_flag_switches(all, &[picker]);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("flag `a` is not a switch"), "{}", f[0]);
    }

    #[test]
    fn a_field_for_no_flag_and_a_doubled_field_are_findings() {
        let all: &[(&str, FlagGetter)] = &[("a", |_| false)];
        let f = check_flag_switches(all, &[switch("flags.a", "A"), switch("flags.ghost", "G")]);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("`flags.ghost`, which is no flag"), "{}", f[0]);
        // A setting that is not a flag does not belong to `Flags::fields()`.
        let f = check_flag_switches(all, &[switch("flags.a", "A"), switch("shield", "S")]);
        assert_eq!(f.len(), 1, "{f:?}");
        let f = check_flag_switches(all, &[switch("flags.a", "A"), switch("flags.a", "A again")]);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].contains("flag `a` has two entries"), "{}", f[0]);
    }

    #[test]
    fn the_gate_passes_on_this_repo() {
        let o = gate(&crate::repo_root()).unwrap();
        assert!(o.passed(), "{o:?}");
        let line = o.line("commands-complete");
        assert!(
            line.starts_with("commands-complete ok (") && line.ends_with(" commands)"),
            "{line}"
        );
    }

    #[test]
    fn a_missing_bench_file_is_an_error_not_a_pass() {
        let dir = std::env::temp_dir().join(format!("emblem-xtask-cc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let e = gate(&dir).unwrap_err();
        assert!(e.contains("main.rs"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_bench_file_of_this_repo_has_a_help_constant() {
        let src = std::fs::read_to_string(crate::repo_root().join(BENCH_MAIN)).unwrap();
        assert!(
            help_text(&src).is_some(),
            "apps/emblem-bench/src/main.rs has no HELP"
        );
    }
}
