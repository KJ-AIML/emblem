//! `cargo xtask verify`: the gate table and its options. Every gate is on by default. Adding a
//! gate is one row in `GATES` and an arm in `main.rs::run_gate`; `xtask/**` is a gate file
//! (AGENTS.md: the owner reviews it), so a new gate needs a devlog entry too.

/// The gates, in run order. `commands-complete` builds the command registry and checks it (see
/// `commands_complete`).
pub const GATES: &[&str] = &[
    "layers",
    "never-abort",
    "parity",
    "purity",
    "unsafe",
    "tests",
    "commands-complete",
];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Run only this gate.
    pub only: Option<String>,
}

/// Parse `verify` arguments.
pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--only" => {
                let g = it.next().ok_or("--only needs a gate name")?;
                if !GATES.contains(&g.as_str()) {
                    return Err(format!("unknown gate `{g}`; gates: {}", gate_names()));
                }
                o.only = Some(g.clone());
            }
            other => {
                return Err(format!(
                    "unknown option `{other}`; usage: cargo xtask verify [--only <gate>]"
                ));
            }
        }
    }
    Ok(o)
}

pub fn gate_names() -> String {
    GATES.join(", ")
}

/// Does `opts` select `gate`?
pub fn selected(gate: &str, opts: &Options) -> bool {
    opts.only.as_deref().is_none_or(|only| only == gate)
}

/// `cargo test` arguments of the `tests` gate: the whole workspace, nothing excluded on macOS.
/// (The P0 spike is outside the workspace, so there is nothing to exclude.) On Windows the two
/// macOS-only crates cannot be built, so they are excluded (ADR-007).
pub fn test_args() -> Vec<&'static str> {
    #[cfg(windows)]
    {
        vec![
            "test",
            "--workspace",
            "--exclude",
            "emblem-sys-mac",
            "--exclude",
            "emblem-web-wk",
            "--locked",
        ]
    }
    #[cfg(not(windows))]
    {
        vec!["test", "--workspace", "--locked"]
    }
}

/// What one gate reports.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    /// A pass that says what it checked, printed after `ok`: `commands-complete ok (3 commands)`.
    PassWith(String),
    /// Rendered findings, each a location, the problem and a `fix:` hint.
    Findings(Vec<String>),
}

impl Outcome {
    /// `Pass` for no findings, `Findings` otherwise.
    pub fn from_findings(findings: Vec<String>) -> Outcome {
        if findings.is_empty() {
            Outcome::Pass
        } else {
            Outcome::Findings(findings)
        }
    }

    pub fn passed(&self) -> bool {
        !matches!(self, Outcome::Findings(_))
    }

    /// The summary line of the gate: `layers ok`, `commands-complete ok (3 commands)`,
    /// `unsafe FAILED (2 finding(s))`.
    pub fn line(&self, gate: &str) -> String {
        match self {
            Outcome::Pass => format!("{gate} ok"),
            Outcome::PassWith(detail) => format!("{gate} ok ({detail})"),
            Outcome::Findings(f) => format!("{gate} FAILED ({} finding(s))", f.len()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn gate_list_and_order() {
        assert_eq!(
            GATES,
            [
                "layers",
                "never-abort",
                "parity",
                "purity",
                "unsafe",
                "tests",
                "commands-complete"
            ]
        );
        assert_eq!(
            gate_names(),
            "layers, never-abort, parity, purity, unsafe, tests, commands-complete"
        );
    }

    #[test]
    fn parses_options() {
        assert_eq!(parse_args(&[]).unwrap(), Options::default());
        let o = parse_args(&s(&["--only", "unsafe"])).unwrap();
        assert_eq!(o.only.as_deref(), Some("unsafe"));
        assert!(parse_args(&s(&["--only", "nope"])).is_err());
        assert!(parse_args(&s(&["--only"])).is_err());
        assert!(parse_args(&s(&["--skip-db"])).is_err());
        let e = parse_args(&s(&["--only", "nope"])).unwrap_err();
        assert!(
            e.contains("layers, never-abort, parity, purity, unsafe, tests, commands-complete"),
            "{e}"
        );
    }

    #[test]
    fn every_gate_runs_by_default() {
        for g in GATES {
            assert!(selected(g, &Options::default()), "{g}");
        }
    }

    #[test]
    fn only_selects_one_gate() {
        let o = parse_args(&s(&["--only", "purity"])).unwrap();
        let picked: Vec<_> = GATES.iter().filter(|g| selected(g, &o)).collect();
        assert_eq!(picked, [&"purity"]);
    }

    /// The tests gate runs the whole workspace and leaves nothing out; the P0 spike is outside
    /// the workspace, so there is nothing to exclude.
    #[test]
    fn tests_gate_runs_the_whole_workspace() {
        let args = test_args();
        assert_eq!(args[0], "test");
        assert!(args.contains(&"--workspace"));
        // macOS (and any other Unix) builds everything; Windows excludes exactly the two crates
        // that only build on macOS.
        let excluded: Vec<&str> = args
            .windows(2)
            .filter(|w| w[0] == "--exclude")
            .map(|w| w[1])
            .collect();
        #[cfg(windows)]
        assert_eq!(excluded, ["emblem-sys-mac", "emblem-web-wk"], "{args:?}");
        #[cfg(not(windows))]
        assert!(
            excluded.is_empty() && !args.contains(&"--exclude"),
            "{args:?}"
        );
        assert!(
            !args.contains(&"-p") && !args.contains(&"--package"),
            "{args:?}"
        );
    }

    #[test]
    fn outcomes_print_like_the_brief() {
        assert_eq!(Outcome::Pass.line("layers"), "layers ok");
        assert_eq!(
            Outcome::PassWith("3 commands".into()).line("commands-complete"),
            "commands-complete ok (3 commands)"
        );
        assert!(Outcome::PassWith("0 commands".into()).passed());
        assert_eq!(
            Outcome::Findings(vec!["a".into(), "b".into()]).line("unsafe"),
            "unsafe FAILED (2 finding(s))"
        );
        assert!(Outcome::Pass.passed());
        assert!(Outcome::PassWith("x".into()).passed());
        assert!(!Outcome::Findings(vec!["a".into()]).passed());
        // an empty list of findings is a pass
        assert_eq!(Outcome::from_findings(Vec::new()), Outcome::Pass);
        assert!(matches!(
            Outcome::from_findings(vec!["a".into()]),
            Outcome::Findings(_)
        ));
    }
}
