//! `never-abort`: no Cargo profile sets `panic = "abort"` (AGENTS.md "Never crash, lints"; R5:
//! `Engine::execute` and every FFI trampoline catch a panic with `catch_unwind`, which an
//! aborting panic skips, taking the whole browser down).
//!
//! What it reads: every workspace manifest (`[profile.<name>] panic`, which only the root's is
//! honoured for, but a member's is flagged too) and `.cargo/config.toml` (or `.cargo/config`),
//! whose `[profile.<name>] panic` and any `rustflags` holding `panic=abort` do the same.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The file, relative to the repo root.
    pub file: PathBuf,
    /// Where in it: `profile.release.panic`, `build.rustflags`.
    pub key: String,
}

impl Violation {
    pub fn render(&self) -> String {
        format!(
            "verify[never-abort] FAIL {}  {}: a panic must unwind (R5: catch_unwind in \
             Engine::execute and the FFI trampolines)\n  fix: remove it; never `panic = \"abort\"`",
            crate::slashes(&self.file.display().to_string()),
            self.key
        )
    }
}

/// Checks the given TOML files: `(path, text, is_cargo_config)`.
pub fn check(files: &[(PathBuf, String, bool)]) -> Result<Vec<Violation>, String> {
    let mut out = Vec::new();
    for (file, text, config) in files {
        let doc: toml::Table = text
            .parse()
            .map_err(|e| format!("{}: {e}", crate::slashes(&file.display().to_string())))?;
        let mut keys = aborting_profiles(&doc);
        if *config {
            keys.extend(aborting_rustflags(&doc));
        }
        keys.sort();
        out.extend(keys.into_iter().map(|key| Violation {
            file: file.clone(),
            key,
        }));
    }
    Ok(out)
}

/// `profile.<name>.panic` keys set to `"abort"`.
fn aborting_profiles(doc: &toml::Table) -> Vec<String> {
    let Some(profiles) = doc.get("profile").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    profiles
        .iter()
        .filter(|(_, p)| p.get("panic").and_then(toml::Value::as_str) == Some("abort"))
        .map(|(name, _)| format!("profile.{name}.panic"))
        .collect()
}

/// `build.rustflags` and `target.<triple>.rustflags` (a string or an array) that hold
/// `panic=abort`.
fn aborting_rustflags(doc: &toml::Table) -> Vec<String> {
    let aborts = |v: &toml::Value| {
        let flags: Vec<&str> = match v {
            toml::Value::String(s) => vec![s.as_str()],
            toml::Value::Array(a) => a.iter().filter_map(toml::Value::as_str).collect(),
            _ => Vec::new(),
        };
        flags
            .iter()
            .any(|f| f.replace(' ', "").contains("panic=abort"))
    };
    let mut out = Vec::new();
    if doc
        .get("build")
        .and_then(|b| b.get("rustflags"))
        .is_some_and(aborts)
    {
        out.push("build.rustflags".to_owned());
    }
    if let Some(targets) = doc.get("target").and_then(toml::Value::as_table) {
        for (triple, t) in targets {
            if t.get("rustflags").is_some_and(aborts) {
                out.push(format!("target.{triple}.rustflags"));
            }
        }
    }
    out
}

/// The files `check` reads under `root`: the manifests given, and the Cargo config if any.
pub fn files(root: &Path, manifests: &[PathBuf]) -> Result<Vec<(PathBuf, String, bool)>, String> {
    let read =
        |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()));
    let mut out = Vec::new();
    for m in manifests {
        out.push((PathBuf::from(crate::display_rel(root, m)), read(m)?, false));
    }
    for name in [".cargo/config.toml", ".cargo/config"] {
        let p = root.join(name);
        if p.is_file() {
            out.push((PathBuf::from(name), read(&p)?, true));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(text: &str, config: bool) -> Vec<String> {
        check(&[(PathBuf::from("Cargo.toml"), text.to_owned(), config)])
            .unwrap()
            .into_iter()
            .map(|v| v.key)
            .collect()
    }

    #[test]
    fn an_aborting_profile_is_flagged() {
        let manifest = "\
[workspace]
[profile.release]
panic = \"abort\"
[profile.dev]
panic = \"unwind\"
[profile.bench-fast]
inherits = \"release\"
panic = \"abort\"
";
        assert_eq!(
            keys(manifest, false),
            ["profile.bench-fast.panic", "profile.release.panic"]
        );
        // The same in the Cargo config.
        assert_eq!(
            keys("[profile.release]\npanic = \"abort\"\n", true),
            ["profile.release.panic"]
        );
    }

    #[test]
    fn the_clippy_panic_lint_and_unwinding_profiles_pass() {
        let manifest = "\
[workspace.lints.clippy]
panic = \"deny\"
[lints.clippy]
panic = \"deny\"
[profile.release]
panic = \"unwind\"
lto = true
[package.metadata.x]
panic = \"abort\"
";
        assert!(keys(manifest, false).is_empty());
        assert!(keys("[alias]\nxtask = \"run -p xtask --\"\n", true).is_empty());
    }

    #[test]
    fn rustflags_that_abort_are_flagged_in_the_config() {
        let config = "\
[build]
rustflags = [\"-C\", \"panic=abort\"]
[target.aarch64-apple-darwin]
rustflags = \"-Cpanic=abort -Copt-level=3\"
[target.x86_64-apple-darwin]
rustflags = [\"-C\", \"opt-level=3\"]
";
        assert_eq!(
            keys(config, true),
            ["build.rustflags", "target.aarch64-apple-darwin.rustflags"]
        );
    }

    #[test]
    fn a_file_that_is_not_toml_is_an_error() {
        assert!(check(&[(PathBuf::from("Cargo.toml"), "[[".to_owned(), false)]).is_err());
    }

    #[test]
    fn the_repo_never_aborts() {
        let root = crate::repo_root();
        let manifests = vec![root.join("Cargo.toml")];
        let found = check(&files(&root, &manifests).unwrap()).unwrap();
        assert!(found.is_empty(), "{found:?}");
    }
}
