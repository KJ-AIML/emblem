//! `layers`: dependency layering (ADR-001 "Crate tree", ADR-002).
//!
//! The rule engine works on a small model so it can be unit-tested; `from_metadata` builds that
//! model from `cargo metadata --format-version 1 --no-deps`.
//!
//! Every exception is a data row with a reason, never an `if` in code.

use serde_json::Value;

/// Where a workspace crate sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Regular layered crate (L0 to L5). A crate may use only strictly lower layers.
    Layer(u8),
    /// `emblem-testkit` (T): may use anything up to L5; others may use it only as a
    /// dev-dependency.
    Testkit,
    /// Binaries (`apps/*`): not layered, but `RESTRICTED` still applies.
    Binary,
    /// Build tooling (`xtask`): exempt from every rule here.
    Tooling,
}

impl Class {
    /// Position in the stack: a layered crate may use only a crate with a lower rank. Binaries
    /// and tooling rank above everything, so no layered crate may use them.
    fn rank(self) -> u8 {
        match self {
            Class::Layer(l) => l,
            Class::Testkit => 6,
            Class::Binary => 7,
            Class::Tooling => 8,
        }
    }
}

/// The layer table (ADR-001 "Crate tree"). A new crate must be registered here (and needs an ADR
/// proposal first).
pub const TABLE: &[(&str, Class)] = &[
    ("emblem-primitives", Class::Layer(0)),
    ("emblem-blueprint", Class::Layer(1)),
    ("emblem-domain", Class::Layer(2)),
    ("emblem-store", Class::Layer(3)),
    ("emblem-engine", Class::Layer(4)),
    ("emblem-sys-mac", Class::Layer(5)),
    ("emblem-web-wk", Class::Layer(5)),
    ("emblem-sys-win", Class::Layer(5)),
    ("emblem-web-wv2", Class::Layer(5)),
    ("emblem-net", Class::Layer(5)),
    ("emblem-testkit", Class::Testkit),
    ("emblem", Class::Binary),
    ("emblem-bench", Class::Binary),
    ("emblem-mcp", Class::Binary),
    ("xtask", Class::Tooling),
];

/// The one layer whose crates are siblings that must stay apart (ADR-001: "L5 crates never
/// depend on each other"). Every other layer holds one crate, so the plain "strictly lower
/// layers" rule already covers it.
const SIBLING_FREE_LAYER: u8 = 5;

/// The reason of every HTTP-client and TLS row.
const NET_ONLY: &str = "only emblem-net opens a connection, and every request names a purpose (R2). Send it through emblem-net (an app-owned NetWorker), never a client of your own.";

/// Who may depend on a restricted crate: `(dependency, allowed crates, reason)`. A dependency
/// name ending in `*` is a prefix (`objc2*` covers `objc2-foundation`). The rule holds for every
/// dependency kind (normal, dev, build); `xtask` is exempt like every rule here.
pub const RESTRICTED: &[(&str, &[&str], &str)] = &[
    (
        "redb",
        &["emblem-store"],
        "redb is the one database; only emblem-store opens it (ADR-003). Go through a store function or an engine port.",
    ),
    (
        "gpui",
        &["emblem", "emblem-sys-mac", "emblem-sys-win"],
        "gpui draws the window: only apps/emblem, emblem-sys-mac and emblem-sys-win use it. Expose a trait from emblem-engine instead.",
    ),
    (
        "objc2*",
        &["emblem-sys-mac", "emblem-web-wk"],
        "the Objective-C bindings are unsafe territory: only the two unsafe crates use them (ADR-002, R8).",
    ),
    (
        "windows*",
        &["emblem-sys-win", "emblem-web-wv2"],
        "the Windows bindings are unsafe territory: only the two Windows platform crates use them (ADR-007, R8).",
    ),
    (
        "webview2-com*",
        &["emblem-sys-win", "emblem-web-wv2"],
        "the WebView2 COM bindings are unsafe territory: only the Windows platform crates use them (ADR-007, R8).",
    ),
    ("reqwest", &["emblem-net"], NET_ONLY),
    ("hyper", &["emblem-net"], NET_ONLY),
    ("hyper-util", &["emblem-net"], NET_ONLY),
    ("ureq", &["emblem-net"], NET_ONLY),
    ("isahc", &["emblem-net"], NET_ONLY),
    ("curl", &["emblem-net"], NET_ONLY),
    ("rustls*", &["emblem-net"], NET_ONLY),
    ("native-tls", &["emblem-net"], NET_ONLY),
    (
        "tokio",
        &[
            "emblem-engine",
            "emblem-sys-mac",
            "emblem-web-wk",
            "emblem-sys-win",
            "emblem-web-wv2",
            "emblem-net",
            "emblem-testkit",
            "emblem",
            "emblem-bench",
            "emblem-mcp",
        ],
        "L0-L3 are sync and boring; async code starts at emblem-engine (AGENTS.md).",
    ),
    (
        "tokio-util",
        &[
            "emblem-engine",
            "emblem-sys-mac",
            "emblem-web-wk",
            "emblem-sys-win",
            "emblem-web-wv2",
            "emblem-net",
            "emblem-testkit",
            "emblem",
            "emblem-bench",
            "emblem-mcp",
        ],
        "tokio-util is tokio's: L0-L3 are sync and boring; async code starts at emblem-engine (AGENTS.md).",
    ),
    (
        "gpui-*",
        &["emblem", "emblem-sys-mac", "emblem-sys-win"],
        "GPUI's own crates draw the window like gpui: only apps/emblem, emblem-sys-mac and emblem-sys-win use them. Expose a trait from emblem-engine instead.",
    ),
];

pub fn classify(pkg: &str) -> Option<Class> {
    TABLE.iter().find(|(n, _)| *n == pkg).map(|(_, c)| *c)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepKind {
    Normal,
    Dev,
    Build,
}

#[derive(Debug, Clone)]
pub struct Dep {
    pub name: String,
    pub kind: DepKind,
    /// A workspace member (a path dependency).
    pub workspace: bool,
}

#[derive(Debug, Clone)]
pub struct Crate {
    pub name: String,
    /// Absolute path of the crate's `Cargo.toml`.
    pub manifest: String,
    pub deps: Vec<Dep>,
}

/// The workspace as the rules see it.
#[derive(Debug, Clone, Default)]
pub struct Model {
    pub crates: Vec<Crate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Violation {
    Unregistered {
        krate: String,
    },
    Upward {
        krate: String,
        dep: String,
        from: u8,
        to: u8,
        kind: DepKind,
    },
    L5Sibling {
        krate: String,
        dep: String,
    },
    TestkitAsNormalDep {
        krate: String,
    },
    Restricted {
        krate: String,
        dep: String,
        reason: &'static str,
        allowed: &'static [&'static str],
    },
}

impl Violation {
    /// One finding: a location, the problem, and a `fix:` hint. `manifest_of` names a crate's
    /// manifest for the location.
    pub fn render(&self, manifest_of: &dyn Fn(&str) -> String) -> String {
        match self {
            Violation::Unregistered { krate } => format!(
                "verify[layers] FAIL {}  {krate}: unknown workspace crate\n  fix: register it in xtask/src/layers.rs TABLE; a new crate needs an ADR proposal first (docs/decisions)",
                manifest_of(krate)
            ),
            Violation::Upward {
                krate,
                dep,
                from,
                to,
                kind,
            } => format!(
                "verify[layers] FAIL {}  {krate} ({}) -> {dep} ({}) [{kind:?}]: may only depend on strictly lower layers\n  fix: move the code down to a lower crate, or define a trait (port) in emblem-engine and implement it in the L5 crate",
                manifest_of(krate),
                rank_name(*from),
                rank_name(*to)
            ),
            Violation::L5Sibling { krate, dep } => format!(
                "verify[layers] FAIL {}  {krate} -> {dep}: L5 crates never depend on each other\n  fix: emblem-engine (L4) defines an opaque SurfaceId and a small trait; apps/emblem wires the two L5 crates together at startup (ADR-001 'Crate tree')",
                manifest_of(krate)
            ),
            Violation::TestkitAsNormalDep { krate } => format!(
                "verify[layers] FAIL {}  {krate}: emblem-testkit may only be a dev-dependency\n  fix: move it to [dev-dependencies]",
                manifest_of(krate)
            ),
            Violation::Restricted {
                krate,
                dep,
                reason,
                allowed,
            } => format!(
                "verify[layers] FAIL {}  {krate} depends on `{dep}` (RESTRICTED; allowed only in: {})\n  fix: {reason}",
                manifest_of(krate),
                allowed.join(", ")
            ),
        }
    }
}

/// A rank as a person reads it: `L4`, `testkit`, `binary`, `tooling`.
fn rank_name(rank: u8) -> String {
    match rank {
        0..=5 => format!("L{rank}"),
        6 => "testkit".to_owned(),
        7 => "binary".to_owned(),
        _ => "tooling".to_owned(),
    }
}

/// Does the `RESTRICTED` pattern name `dep`? A trailing `*` makes the pattern a prefix.
pub fn pattern_matches(pattern: &str, dep: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => dep.starts_with(prefix),
        None => pattern == dep,
    }
}

fn restricted_violation(krate: &str, dep: &str) -> Option<Violation> {
    RESTRICTED
        .iter()
        .find(|(pattern, _, _)| pattern_matches(pattern, dep))
        .and_then(|(_, allowed, reason)| {
            (!allowed.contains(&krate)).then(|| Violation::Restricted {
                krate: krate.to_owned(),
                dep: dep.to_owned(),
                reason,
                allowed,
            })
        })
}

/// Check every crate-level rule. Returns violations in a stable order.
pub fn check(model: &Model) -> Vec<Violation> {
    let mut out = Vec::new();
    for c in &model.crates {
        let Some(class) = classify(&c.name) else {
            out.push(Violation::Unregistered {
                krate: c.name.clone(),
            });
            continue;
        };
        if class == Class::Tooling {
            continue;
        }
        for d in &c.deps {
            if d.name == c.name {
                continue;
            }
            // One finding per bad dependency: a restricted dependency is not also a layer finding.
            if let Some(v) = restricted_violation(&c.name, &d.name) {
                out.push(v);
                continue;
            }
            if !d.workspace {
                continue;
            }
            let Some(dep_class) = classify(&d.name) else {
                continue; // unregistered: reported on its own
            };
            if dep_class == Class::Testkit {
                if d.kind != DepKind::Dev {
                    out.push(Violation::TestkitAsNormalDep {
                        krate: c.name.clone(),
                    });
                }
                continue;
            }
            if class == Class::Binary {
                continue; // binaries wire everything together
            }
            let (from, to) = (class.rank(), dep_class.rank());
            if class == Class::Layer(SIBLING_FREE_LAYER) && dep_class == class {
                out.push(Violation::L5Sibling {
                    krate: c.name.clone(),
                    dep: d.name.clone(),
                });
            } else if to >= from {
                out.push(Violation::Upward {
                    krate: c.name.clone(),
                    dep: d.name.clone(),
                    from,
                    to,
                    kind: d.kind,
                });
            }
        }
    }
    out.sort_by_key(|v| format!("{v:?}"));
    out.dedup();
    out
}

/// Build the crate model from `cargo metadata --no-deps` JSON.
pub fn from_metadata(meta: &Value) -> Result<Model, String> {
    let pkgs = meta["packages"]
        .as_array()
        .ok_or("cargo metadata: no packages array")?;
    let members: Vec<&str> = pkgs.iter().filter_map(|p| p["name"].as_str()).collect();
    let mut crates = Vec::new();
    for p in pkgs {
        let name = p["name"]
            .as_str()
            .ok_or("cargo metadata: package without a name")?
            .to_owned();
        let manifest = p["manifest_path"].as_str().unwrap_or_default().to_owned();
        let mut deps = Vec::new();
        for d in p["dependencies"].as_array().into_iter().flatten() {
            let dname = d["name"].as_str().unwrap_or_default().to_owned();
            let kind = match d["kind"].as_str() {
                Some("dev") => DepKind::Dev,
                Some("build") => DepKind::Build,
                _ => DepKind::Normal,
            };
            let workspace = members.contains(&dname.as_str()) || d["path"].is_string();
            deps.push(Dep {
                name: dname,
                kind,
                workspace,
            });
        }
        crates.push(Crate {
            name,
            manifest,
            deps,
        });
    }
    crates.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Model { crates })
}

#[cfg(test)]
mod tests {
    use super::*;
    use DepKind::{Dev, Normal};

    fn c(name: &str, deps: &[(&str, DepKind, bool)]) -> Crate {
        Crate {
            name: name.into(),
            manifest: format!("{name}/Cargo.toml"),
            deps: deps
                .iter()
                .map(|(n, k, w)| Dep {
                    name: (*n).into(),
                    kind: *k,
                    workspace: *w,
                })
                .collect(),
        }
    }

    fn model(crates: Vec<Crate>) -> Model {
        Model { crates }
    }

    fn render(v: &Violation) -> String {
        v.render(&|k| format!("{k}/Cargo.toml"))
    }

    /// The architecture as built today: every edge points down, every restricted dependency sits
    /// in its one home.
    #[test]
    fn clean_downward_graph_passes() {
        let g = model(vec![
            c("emblem-primitives", &[]),
            c("emblem-blueprint", &[("emblem-primitives", Normal, true)]),
            c("emblem-domain", &[("emblem-blueprint", Normal, true)]),
            c(
                "emblem-store",
                &[("emblem-domain", Normal, true), ("redb", Normal, false)],
            ),
            c(
                "emblem-engine",
                &[
                    ("emblem-store", Normal, true),
                    ("emblem-testkit", Dev, true),
                    ("tokio", Normal, false),
                ],
            ),
            c(
                "emblem-sys-mac",
                &[
                    ("emblem-engine", Normal, true),
                    ("gpui", Normal, false),
                    ("objc2", Normal, false),
                    ("objc2-foundation", Normal, false),
                ],
            ),
            c(
                "emblem-web-wk",
                &[
                    ("emblem-engine", Normal, true),
                    ("objc2-web-kit", Normal, false),
                ],
            ),
            c(
                "emblem-net",
                &[("emblem-primitives", Normal, true), ("ureq", Normal, false)],
            ),
            c("emblem-testkit", &[("emblem-engine", Normal, true)]),
            c(
                "emblem",
                &[
                    ("emblem-engine", Normal, true),
                    ("emblem-sys-mac", Normal, true),
                    ("emblem-web-wk", Normal, true),
                    ("emblem-net", Normal, true),
                    ("gpui", Normal, false),
                ],
            ),
            c("emblem-bench", &[("emblem-engine", Normal, true)]),
            c("xtask", &[("serde_json", Normal, false)]),
        ]);
        assert!(check(&g).is_empty(), "{:?}", check(&g));
    }

    #[test]
    fn table_has_the_crates_of_adr_001() {
        use Class::{Binary, Layer, Testkit, Tooling};
        assert_eq!(
            TABLE,
            &[
                ("emblem-primitives", Layer(0)),
                ("emblem-blueprint", Layer(1)),
                ("emblem-domain", Layer(2)),
                ("emblem-store", Layer(3)),
                ("emblem-engine", Layer(4)),
                ("emblem-sys-mac", Layer(5)),
                ("emblem-web-wk", Layer(5)),
                ("emblem-sys-win", Layer(5)),
                ("emblem-web-wv2", Layer(5)),
                ("emblem-net", Layer(5)),
                ("emblem-testkit", Testkit),
                ("emblem", Binary),
                ("emblem-bench", Binary),
                ("emblem-mcp", Binary),
                ("xtask", Tooling),
            ]
        );
    }

    #[test]
    fn unregistered_crate_flagged() {
        let v = check(&model(vec![c("emblem-new", &[])]));
        assert!(matches!(&v[..], [Violation::Unregistered { krate }] if krate == "emblem-new"));
        assert!(render(&v[0]).contains("fix:"));
    }

    #[test]
    fn layers_rejects_upward_dep() {
        // domain (L2) -> store (L3)
        let v = check(&model(vec![c(
            "emblem-domain",
            &[("emblem-store", Normal, true)],
        )]));
        assert!(
            matches!(&v[..], [Violation::Upward { krate, dep, from: 2, to: 3, .. }] if krate == "emblem-domain" && dep == "emblem-store"),
            "{v:?}"
        );
        assert!(render(&v[0]).starts_with("verify[layers] FAIL emblem-domain/Cargo.toml"));
        // a dev-dependency counts too
        let v = check(&model(vec![c(
            "emblem-primitives",
            &[("emblem-blueprint", Dev, true)],
        )]));
        assert!(
            matches!(&v[..], [Violation::Upward { kind: Dev, .. }]),
            "{v:?}"
        );
        // the engine (L4) may not use an L5 crate
        let v = check(&model(vec![c(
            "emblem-engine",
            &[("emblem-sys-mac", Normal, true)],
        )]));
        assert!(
            matches!(&v[..], [Violation::Upward { from: 4, to: 5, .. }]),
            "{v:?}"
        );
        // a layered crate may not use a binary
        let v = check(&model(vec![c(
            "emblem-engine",
            &[("emblem", Normal, true)],
        )]));
        assert!(
            matches!(&v[..], [Violation::Upward { from: 4, .. }]),
            "{v:?}"
        );
    }

    #[test]
    fn layers_rejects_l5_sibling_dep() {
        // web-wk -> sys-mac, and the other way round
        for (from, to) in [
            ("emblem-web-wk", "emblem-sys-mac"),
            ("emblem-sys-mac", "emblem-web-wk"),
        ] {
            let v = check(&model(vec![c(from, &[(to, Normal, true)])]));
            assert!(
                matches!(&v[..], [Violation::L5Sibling { krate, dep }] if krate == from && dep == to),
                "{from} -> {to}: {v:?}"
            );
            assert!(render(&v[0]).contains("SurfaceId"), "{}", render(&v[0]));
            // also as a dev-dependency
            let v = check(&model(vec![c(from, &[(to, Dev, true)])]));
            assert!(matches!(&v[..], [Violation::L5Sibling { .. }]), "{v:?}");
        }
    }

    #[test]
    fn testkit_only_as_dev_dependency() {
        for k in ["emblem-engine", "emblem-store", "emblem", "emblem-bench"] {
            let v = check(&model(vec![c(k, &[("emblem-testkit", Normal, true)])]));
            assert!(
                matches!(&v[..], [Violation::TestkitAsNormalDep { krate }] if krate == k),
                "{k}: {v:?}"
            );
            assert!(
                check(&model(vec![c(k, &[("emblem-testkit", Dev, true)])])).is_empty(),
                "{k}"
            );
        }
    }

    #[test]
    fn layers_rejects_redb_outside_store() {
        for k in [
            "emblem-primitives",
            "emblem-domain",
            "emblem-engine",
            "emblem-sys-mac",
            "emblem-testkit",
            "emblem",
        ] {
            let v = check(&model(vec![c(k, &[("redb", Normal, false)])]));
            assert!(
                matches!(&v[..], [Violation::Restricted { krate, dep, .. }] if krate == k && dep == "redb"),
                "{k}: {v:?}"
            );
        }
        // also as a dev-dependency
        let v = check(&model(vec![c("emblem-engine", &[("redb", Dev, false)])]));
        assert!(matches!(&v[..], [Violation::Restricted { .. }]), "{v:?}");
        // the one home
        assert!(check(&model(vec![c("emblem-store", &[("redb", Normal, false)])])).is_empty());
        let s = render(&check(&model(vec![c("emblem-engine", &[("redb", Normal, false)])]))[0]);
        assert!(s.contains("RESTRICTED"), "{s}");
        assert!(s.contains("emblem-store"), "{s}");
        assert!(s.contains("\n  fix:"), "{s}");
    }

    #[test]
    fn layers_rejects_gpui_in_engine() {
        for k in [
            "emblem-engine",
            "emblem-store",
            "emblem-web-wk",
            "emblem-testkit",
            "emblem-bench",
        ] {
            let v = check(&model(vec![c(k, &[("gpui", Normal, false)])]));
            assert!(
                matches!(&v[..], [Violation::Restricted { krate, dep, .. }] if krate == k && dep == "gpui"),
                "{k}: {v:?}"
            );
        }
        for k in ["emblem", "emblem-sys-mac"] {
            assert!(
                check(&model(vec![c(k, &[("gpui", Normal, false)])])).is_empty(),
                "{k}"
            );
        }
    }

    #[test]
    fn objc2_family_only_in_the_two_unsafe_crates() {
        for dep in [
            "objc2",
            "objc2-foundation",
            "objc2-app-kit",
            "objc2-web-kit",
        ] {
            for k in ["emblem-engine", "emblem", "emblem-testkit"] {
                let v = check(&model(vec![c(k, &[(dep, Normal, false)])]));
                assert!(
                    matches!(&v[..], [Violation::Restricted { dep: d, .. }] if d == dep),
                    "{k} -> {dep}: {v:?}"
                );
            }
            for k in ["emblem-sys-mac", "emblem-web-wk"] {
                assert!(
                    check(&model(vec![c(k, &[(dep, Normal, false)])])).is_empty(),
                    "{k} -> {dep}"
                );
            }
        }
    }

    /// ADR-007: the Windows bindings and the WebView2 COM bindings live in the two Windows
    /// platform crates only, as the Objective-C ones live in the two Mac crates.
    #[test]
    fn windows_bindings_only_in_the_two_windows_crates() {
        for dep in [
            "windows",
            "windows-sys",
            "windows-core",
            "webview2-com",
            "webview2-com-sys",
        ] {
            for k in [
                "emblem-engine",
                "emblem",
                "emblem-testkit",
                "emblem-sys-mac",
            ] {
                let v = check(&model(vec![c(k, &[(dep, Normal, false)])]));
                assert!(
                    matches!(&v[..], [Violation::Restricted { dep: d, .. }] if d == dep),
                    "{k} -> {dep}: {v:?}"
                );
            }
            for k in ["emblem-sys-win", "emblem-web-wv2"] {
                assert!(
                    check(&model(vec![c(k, &[(dep, Normal, false)])])).is_empty(),
                    "{k} -> {dep}"
                );
            }
        }
    }

    /// L5 crates are siblings that never depend on each other, the two Windows ones included.
    #[test]
    fn the_windows_l5_crates_are_siblings_too() {
        for (from, to) in [
            ("emblem-web-wv2", "emblem-sys-win"),
            ("emblem-sys-win", "emblem-web-wv2"),
            ("emblem-sys-win", "emblem-sys-mac"),
            ("emblem-web-wv2", "emblem-web-wk"),
            ("emblem-sys-mac", "emblem-sys-win"),
        ] {
            let v = check(&model(vec![c(from, &[(to, Normal, true)])]));
            assert!(!v.is_empty(), "{from} -> {to} must be refused");
        }
    }

    /// Only `apps/emblem`, `emblem-sys-mac` and `emblem-sys-win` may draw with GPUI.
    #[test]
    fn gpui_is_allowed_in_the_windows_system_crate_only_of_the_new_two() {
        assert!(
            check(&model(vec![c(
                "emblem-sys-win",
                &[("gpui", Normal, false)]
            )]))
            .is_empty()
        );
        let v = check(&model(vec![c(
            "emblem-web-wv2",
            &[("gpui", Normal, false)],
        )]));
        assert!(
            matches!(&v[..], [Violation::Restricted { dep, .. }] if dep == "gpui"),
            "{v:?}"
        );
    }

    /// R2: an HTTP client (and the TLS stacks under one) is allowed in `emblem-net` only.
    /// `xtask` is exempt.
    #[test]
    fn layers_rejects_ureq_outside_net() {
        for dep in [
            "ureq",
            "reqwest",
            "hyper",
            "isahc",
            "curl",
            "rustls",
            "rustls-platform-verifier",
            "native-tls",
        ] {
            for k in [
                "emblem-primitives",
                "emblem-domain",
                "emblem-store",
                "emblem-engine",
                "emblem-sys-mac",
                "emblem-web-wk",
                "emblem-testkit",
                "emblem",
                "emblem-bench",
            ] {
                let v = check(&model(vec![c(k, &[(dep, Normal, false)])]));
                assert!(
                    matches!(&v[..], [Violation::Restricted { dep: d, allowed, .. }] if d == dep && *allowed == ["emblem-net"]),
                    "{k} -> {dep}: {v:?}"
                );
                // A dev-dependency counts too.
                let v = check(&model(vec![c(k, &[(dep, Dev, false)])]));
                assert!(
                    matches!(&v[..], [Violation::Restricted { .. }]),
                    "{k} -> {dep} (dev): {v:?}"
                );
            }
            assert!(
                check(&model(vec![c("emblem-net", &[(dep, Normal, false)])])).is_empty(),
                "emblem-net -> {dep}"
            );
            assert!(
                check(&model(vec![c("xtask", &[(dep, Normal, false)])])).is_empty(),
                "xtask -> {dep}"
            );
        }
        // emblem-net is an L5 crate like the others: no sibling, nothing above it.
        let v = check(&model(vec![c(
            "emblem-net",
            &[("emblem-web-wk", Normal, true)],
        )]));
        assert!(matches!(&v[..], [Violation::L5Sibling { .. }]), "{v:?}");
        let v = check(&model(vec![c(
            "emblem-engine",
            &[("emblem-net", Normal, true)],
        )]));
        assert!(
            matches!(&v[..], [Violation::Upward { from: 4, to: 5, .. }]),
            "{v:?}"
        );
        let s = render(&check(&model(vec![c("emblem", &[("ureq", Normal, false)])]))[0]);
        assert!(s.contains("emblem-net") && s.contains("R2"), "{s}");
    }

    #[test]
    fn no_tokio_in_l0_to_l3() {
        for k in [
            "emblem-primitives",
            "emblem-blueprint",
            "emblem-domain",
            "emblem-store",
        ] {
            let v = check(&model(vec![c(k, &[("tokio", Normal, false)])]));
            assert!(
                matches!(&v[..], [Violation::Restricted { dep, .. }] if dep == "tokio"),
                "{k}: {v:?}"
            );
        }
        for k in [
            "emblem-engine",
            "emblem-sys-mac",
            "emblem-web-wk",
            "emblem-testkit",
            "emblem",
            "emblem-bench",
        ] {
            assert!(
                check(&model(vec![c(k, &[("tokio", Normal, false)])])).is_empty(),
                "{k}"
            );
        }
    }

    /// Task 17: `tokio-util` follows `tokio`, `hyper-util` the HTTP clients, and GPUI's own
    /// `gpui-*` crates follow `gpui` (an exact row let each slip through).
    #[test]
    fn tokio_util_hyper_util_and_gpui_crates_are_restricted() {
        for (krate, dep) in [
            ("emblem-domain", "tokio-util"),
            ("emblem-store", "tokio-util"),
            ("emblem", "hyper-util"),
            ("emblem-engine", "hyper-util"),
            ("emblem-engine", "gpui-macros"),
            ("emblem-web-wk", "gpui-platform"),
        ] {
            let v = check(&model(vec![c(krate, &[(dep, Normal, false)])]));
            assert!(
                matches!(&v[..], [Violation::Restricted { dep: d, .. }] if d == dep),
                "{krate} -> {dep}: {v:?}"
            );
        }
        for (krate, dep) in [
            ("emblem-engine", "tokio-util"),
            ("emblem", "tokio-util"),
            ("emblem-net", "hyper-util"),
            ("emblem", "gpui-macros"),
            ("emblem-sys-mac", "gpui-platform"),
        ] {
            let v = check(&model(vec![c(krate, &[(dep, Normal, false)])]));
            assert!(v.is_empty(), "{krate} -> {dep}: {v:?}");
        }
        let allowed = |dep: &str| {
            RESTRICTED
                .iter()
                .find(|(d, _, _)| *d == dep)
                .map(|(_, a, _)| a.to_vec())
        };
        assert_eq!(allowed("tokio-util"), allowed("tokio"));
        assert_eq!(allowed("gpui-*"), allowed("gpui"));
    }

    #[test]
    fn xtask_is_exempt() {
        let v = check(&model(vec![c(
            "xtask",
            &[("emblem-engine", Normal, true), ("redb", Normal, false)],
        )]));
        assert!(v.is_empty(), "{v:?}");
    }

    /// The allow-lists are data rows; a typo in one would silently allow nothing.
    #[test]
    fn restricted_rows_name_registered_crates() {
        for (dep, allowed, reason) in RESTRICTED {
            assert!(!reason.is_empty(), "{dep}: a row needs a reason");
            for k in *allowed {
                assert!(classify(k).is_some(), "{dep}: `{k}` is not in TABLE");
            }
        }
    }

    /// `tokio` is allowed in every crate above L3: the row must follow the table.
    #[test]
    fn tokio_row_is_every_crate_above_l3() {
        let (_, allowed, _) = RESTRICTED
            .iter()
            .find(|(dep, _, _)| *dep == "tokio")
            .expect("a tokio row");
        let mut want: Vec<&str> = TABLE
            .iter()
            .filter(|(_, class)| match class {
                Class::Layer(l) => *l >= 4,
                Class::Testkit | Class::Binary => true,
                Class::Tooling => false,
            })
            .map(|(n, _)| *n)
            .collect();
        let mut got: Vec<&str> = allowed.to_vec();
        want.sort_unstable();
        got.sort_unstable();
        assert_eq!(got, want);
    }

    #[test]
    fn from_metadata_reads_kinds_and_workspace_deps() {
        let meta = serde_json::json!({
            "packages": [
                {
                    "name": "emblem-engine",
                    "manifest_path": "/r/crates/emblem-engine/Cargo.toml",
                    "dependencies": [
                        { "name": "emblem-store", "kind": null, "path": "/r/crates/emblem-store" },
                        { "name": "emblem-testkit", "kind": "dev", "path": "/r/crates/emblem-testkit" },
                        { "name": "tokio", "kind": null },
                        { "name": "cc", "kind": "build" }
                    ]
                },
                {
                    "name": "emblem-store",
                    "manifest_path": "/r/crates/emblem-store/Cargo.toml",
                    "dependencies": []
                }
            ]
        });
        let m = from_metadata(&meta).unwrap();
        assert_eq!(
            m.crates.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
            ["emblem-engine", "emblem-store"]
        );
        let engine = &m.crates[0];
        assert_eq!(engine.manifest, "/r/crates/emblem-engine/Cargo.toml");
        let dep = |n: &str| engine.deps.iter().find(|d| d.name == n).unwrap();
        assert_eq!(
            (dep("emblem-store").kind, dep("emblem-store").workspace),
            (Normal, true)
        );
        assert_eq!(dep("emblem-testkit").kind, Dev);
        assert!(dep("emblem-testkit").workspace);
        assert!(!dep("tokio").workspace);
        assert_eq!(dep("cc").kind, DepKind::Build);
        assert!(from_metadata(&serde_json::json!({})).is_err());
    }

    #[test]
    fn render_has_fix_hint() {
        let v = Violation::Restricted {
            krate: "emblem-engine".into(),
            dep: "redb".into(),
            reason: "do x",
            allowed: &["emblem-store"],
        };
        let s = v.render(&|k| format!("crates/{k}/Cargo.toml"));
        assert!(
            s.starts_with("verify[layers] FAIL crates/emblem-engine/Cargo.toml"),
            "{s}"
        );
        assert!(s.contains("do x"), "{s}");
        assert!(s.contains("\n  fix:"), "{s}");
    }
}
