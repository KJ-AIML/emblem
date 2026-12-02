//! `cargo xtask`: the repo gates (AGENTS.md; ADR-001 "Crate tree", ADR-002).
//!
//! Usage:
//!   cargo xtask verify [--only <gate>]
//!       all gates in order: layers (dependency layering, restricted dependencies), never-abort
//!       (no Cargo profile or config sets `panic = "abort"`), parity (every place the shared code
//!       branches on the OS has a row in `docs/emblem/parity-sites.txt` and an entry in
//!       `docs/emblem/parity-mac-windows.md`), purity (L0-L2 use no I/O, clock,
//!       thread, async or OS crate; engine commands use no store item but `Persisted` and
//!       `Record`), unsafe (allow-list, SAFETY lines, FFI
//!       guard, lint tables), tests (`cargo test --workspace`), commands-complete (every command
//!       has examples that pass `check_params` and, on the script surface, a place in the bench
//!       help; every feature flag is off by default and in `Settings`).
//!   cargo xtask bench <demo-local | demo> [options]
//!       the memory bench (`bench`): the P2 memory demo on local fixtures (`demo-local`, an
//!       automated test) or on 50 real sites against Safari and Search (`demo`, manual).
//!   cargo xtask bundle [--identity NAME] [--out DIR] [--smoke]
//!       the installable `dist/Emblem.app` (`bundle`): release build of `-p emblem` only, the
//!       icon, Info.plist, a code signature (ad-hoc, or the owner's identity), a size check
//!       against the 20 MB budget, and with `--smoke` a launch in a test world.
//!   cargo xtask sign-setup
//!       prints the owner's steps to make a local code-signing identity (`sign_setup`).
//!   cargo xtask icon
//!       redraws the placeholder icon and rebuilds `assets/Emblem.icns` (`icon`).
//!   cargo xtask help
//!
//! `xtask/**` is a gate file: never edit it to make a change pass.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[cfg(target_os = "macos")]
mod bench;
#[cfg(target_os = "macos")]
mod bundle;
mod commands_complete;
#[cfg(target_os = "macos")]
mod icon;
mod layers;
mod lex;
mod never_abort;
mod parity;
mod purity;
#[cfg(target_os = "macos")]
mod sign_setup;
// Only the macOS-only modules' tests use it (kept as two attributes: clippy's allow-unwrap-in-tests
// sees `#[cfg(test)]` only when it stands alone).
#[cfg(test)]
#[cfg(target_os = "macos")]
mod testdir;
mod unsafe_gate;
mod verify;

use verify::Outcome;

const USAGE: &str = "\
usage: cargo xtask <command>

commands:
  verify [--only <gate>]   run the gates: layers, never-abort, parity, purity, unsafe, tests,
                           commands-complete
  bench <demo-local|demo>  the memory bench (`cargo xtask bench help`)
  bundle [--identity NAME] [--out DIR] [--smoke]
                           build, sign and size-check dist/Emblem.app (`cargo xtask bundle --help`)
  sign-setup               print the steps to make a local code-signing identity
  icon                     redraw the placeholder icon and rebuild assets/Emblem.icns
  help                     print this text

exit status: 0 all gates pass, 1 a gate failed, 2 bad usage.";

fn repo_root() -> PathBuf {
    // xtask/ sits directly under the repo root.
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| manifest.to_path_buf())
}

/// Every relative path the gates see uses `/`, on every OS: `Path::display` gives `src\lib.rs`
/// on Windows, and the findings are read by people and agents who match on `/`.
fn slashes(s: &str) -> String {
    s.replace('\\', "/")
}

/// `path` relative to `base` as text; a path outside `base` yields an empty string.
fn display_rel(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .map(|r| slashes(&r.display().to_string()))
        .unwrap_or_default()
}

/// Is `path` a directory the walker skips? Only build output and the repo's own git data:
/// a `target/` directly beside a `Cargo.toml` (the workspace root's, or a crate's), and `.git`
/// directly under `base`. A module directory named `target` or `.git` deeper in a crate is
/// source, and the gates must see it.
fn is_skipped_dir(base: &Path, path: &Path) -> bool {
    let name = path.file_name();
    let parent = path.parent();
    (name.is_some_and(|n| n == "target") && parent.is_some_and(|p| p.join("Cargo.toml").is_file()))
        || (name.is_some_and(|n| n == ".git") && parent == Some(base))
}

/// Recursively list `*.rs` files under `dir` (sorted, relative to `base`, `/` separators),
/// skipping build output and `.git` (see `is_skipped_dir`). A missing `dir` yields no files.
fn rust_files(base: &Path, dir: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries =
            std::fs::read_dir(&d).map_err(|e| format!("read_dir {}: {e}", d.display()))?;
        for entry in entries {
            let path = entry.map_err(|e| format!("read_dir entry: {e}"))?.path();
            if path.is_dir() {
                if !is_skipped_dir(base, &path) {
                    stack.push(path);
                }
            } else if path.extension().is_some_and(|x| x == "rs") {
                let src = std::fs::read_to_string(&path)
                    .map_err(|e| format!("read {}: {e}", path.display()))?;
                out.push((PathBuf::from(display_rel(base, &path)), src));
            }
        }
    }
    out.sort();
    Ok(out)
}

fn cargo_command() -> Command {
    Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
}

/// The workspace as `cargo metadata --no-deps` reports it.
fn load_model(root: &Path) -> Result<layers::Model, String> {
    let output = cargo_command()
        .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let meta: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("cargo metadata json: {e}"))?;
    layers::from_metadata(&meta)
}

/// The directory of a crate: the parent of its manifest.
fn crate_dir(c: &layers::Crate) -> Result<PathBuf, String> {
    Path::new(&c.manifest)
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("{}: manifest without a directory", c.name))
}

fn gate_layers(root: &Path) -> Result<Outcome, String> {
    let model = load_model(root)?;
    let manifest_of = |k: &str| {
        model
            .crates
            .iter()
            .find(|c| c.name == k)
            .map(|c| display_rel(root, Path::new(&c.manifest)))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| k.to_owned())
    };
    Ok(Outcome::from_findings(
        layers::check(&model)
            .iter()
            .map(|v| v.render(&manifest_of))
            .collect(),
    ))
}

fn gate_never_abort(root: &Path) -> Result<Outcome, String> {
    let model = load_model(root)?;
    let mut manifests = vec![root.join("Cargo.toml")];
    for c in &model.crates {
        let m = PathBuf::from(&c.manifest);
        if !manifests.contains(&m) {
            manifests.push(m);
        }
    }
    let files = never_abort::files(root, &manifests)?;
    Ok(Outcome::from_findings(
        never_abort::check(&files)?
            .iter()
            .map(never_abort::Violation::render)
            .collect(),
    ))
}

/// `parity`: the places the shared code branches on the OS, against `parity-sites.txt` and the
/// registry (`parity`).
fn gate_parity(root: &Path) -> Result<Outcome, String> {
    let mut files = Vec::new();
    for dir in ["apps", "crates"] {
        for (path, src) in rust_files(root, &root.join(dir))? {
            let rel = slashes(&path.display().to_string());
            if parity::in_scope(&rel) {
                files.push((rel, parity::count_sites(&src)));
            }
        }
    }
    let read =
        |p: &str| std::fs::read_to_string(root.join(p)).map_err(|e| format!("read {p}: {e}"));
    let rows = parity::parse_table(&read(parity::TABLE)?)?;
    let ids = parity::registry_ids(&read(parity::REGISTRY)?);
    let findings = parity::check(&files, &rows, &ids);
    if !findings.is_empty() {
        return Ok(Outcome::Findings(findings));
    }
    let branches: usize = files.iter().map(|(_, n)| n).sum();
    Ok(Outcome::PassWith(format!(
        "{branches} OS branches in {} files, {} registry entries",
        rows.len(),
        ids.len()
    )))
}

fn gate_purity(root: &Path) -> Result<Outcome, String> {
    let model = load_model(root)?;
    let mut files = Vec::new();
    for c in model
        .crates
        .iter()
        .filter(|c| purity::is_pure_crate(&c.name))
    {
        files.extend(rust_files(root, &crate_dir(c)?.join("src"))?);
    }
    let commands = rust_files(root, &root.join(purity::COMMANDS_DIR))?;
    if commands.is_empty() {
        return Err(format!(
            "{}: no command sources (moved? update purity::COMMANDS_DIR)",
            purity::COMMANDS_DIR
        ));
    }
    Ok(Outcome::from_findings(
        purity::check(&files)
            .iter()
            .chain(&purity::check_commands(&commands))
            .map(purity::Violation::render)
            .collect(),
    ))
}

fn gate_unsafe(root: &Path) -> Result<Outcome, String> {
    let model = load_model(root)?;
    let mut crates = Vec::new();
    for c in &model.crates {
        crates.push(unsafe_gate::CrateSrc {
            name: c.name.clone(),
            files: rust_files(root, &crate_dir(c)?)?,
        });
    }
    let mut findings: Vec<String> = unsafe_gate::check(&crates)
        .iter()
        .map(unsafe_gate::Violation::render)
        .collect();

    // ruling A: the root table and the two repeats agree
    let read =
        |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()));
    let workspace = unsafe_gate::lint_tables(&read(&root.join("Cargo.toml"))?, true)
        .map_err(|e| format!("Cargo.toml: {e}"))?;
    let mut repeats = Vec::new();
    for (name, _) in unsafe_gate::UNSAFE_ALLOWED {
        let Some(c) = model.crates.iter().find(|c| c.name == *name) else {
            continue;
        };
        let tables = unsafe_gate::lint_tables(&read(Path::new(&c.manifest))?, false)
            .map_err(|e| format!("{}: {e}", display_rel(root, Path::new(&c.manifest))))?;
        repeats.push(((*name).to_owned(), tables));
    }
    findings.extend(
        unsafe_gate::check_lint_tables(&workspace, &repeats)
            .iter()
            .map(unsafe_gate::Violation::render),
    );

    // rule 5: every other member takes the workspace's lints
    let mut members = Vec::new();
    for c in &model.crates {
        let manifest = Path::new(&c.manifest);
        let shown = display_rel(root, manifest);
        let uses = unsafe_gate::uses_workspace_lints(&read(manifest)?)
            .map_err(|e| format!("{shown}: {e}"))?;
        members.push(unsafe_gate::WorkspaceLints {
            krate: c.name.clone(),
            manifest: shown,
            uses,
        });
    }
    findings.extend(
        unsafe_gate::check_workspace_lints(&members)
            .iter()
            .map(unsafe_gate::Violation::render),
    );
    Ok(Outcome::from_findings(findings))
}

fn gate_tests(root: &Path) -> Result<Outcome, String> {
    let args = verify::test_args();
    let status = cargo_command()
        .args(&args)
        .current_dir(root)
        .status()
        .map_err(|e| format!("cargo {}: {e}", args.join(" ")))?;
    Ok(if status.success() {
        Outcome::Pass
    } else {
        Outcome::Findings(vec![format!(
            "verify[tests] FAIL `cargo {}` failed (see output above)\n  fix: make the failing test pass; never weaken it",
            args.join(" ")
        )])
    })
}

/// One enabled gate.
fn run_gate(root: &Path, name: &str) -> Result<Outcome, String> {
    match name {
        "layers" => gate_layers(root),
        "never-abort" => gate_never_abort(root),
        "parity" => gate_parity(root),
        "purity" => gate_purity(root),
        "unsafe" => gate_unsafe(root),
        "tests" => gate_tests(root),
        "commands-complete" => commands_complete::gate(root),
        other => Err(format!(
            "gate `{other}` is in xtask/src/verify.rs GATES but has no runner in main.rs"
        )),
    }
}

/// Print the outcome of one gate; true if it passed.
fn report(gate: &str, result: Result<Outcome, String>) -> bool {
    match result {
        Ok(outcome) => {
            if let Outcome::Findings(findings) = &outcome {
                for f in findings {
                    eprintln!("{f}");
                }
                eprintln!("{}", outcome.line(gate));
            } else {
                println!("{}", outcome.line(gate));
            }
            outcome.passed()
        }
        Err(e) => {
            eprintln!("verify[{gate}] ERROR {e}");
            false
        }
    }
}

fn run_verify(root: &Path, args: &[String]) -> ExitCode {
    let opts = match verify::parse_args(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("verify: {e}");
            return ExitCode::from(2);
        }
    };
    let mut all_ok = true;
    for gate in verify::GATES.iter().filter(|g| verify::selected(g, &opts)) {
        all_ok &= report(gate, run_gate(root, gate));
    }
    println!("verify: {}", if all_ok { "OK" } else { "FAILED" });
    if all_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("verify") => run_verify(&repo_root(), args.get(1..).unwrap_or_default()),
        #[cfg(target_os = "macos")]
        Some("bench") => bench::run(&repo_root(), args.get(1..).unwrap_or_default()),
        #[cfg(target_os = "macos")]
        Some("bundle") => bundle::run(&repo_root(), args.get(1..).unwrap_or_default()),
        #[cfg(target_os = "macos")]
        Some("sign-setup") => {
            sign_setup::run();
            ExitCode::SUCCESS
        }
        #[cfg(target_os = "macos")]
        Some("icon") => icon::run(&repo_root(), args.get(1..).unwrap_or_default()),
        #[cfg(not(target_os = "macos"))]
        Some(cmd @ ("bench" | "bundle" | "sign-setup" | "icon")) => {
            eprintln!(
                "cargo xtask {cmd}: macOS only for now (P7 adds the Windows variants in W2 and W6)"
            );
            ExitCode::from(2)
        }
        Some(other) => {
            eprintln!("xtask: unknown command `{other}`\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    /// A throw-away directory under the OS temp dir, removed on drop.
    struct TempTree(PathBuf);

    impl TempTree {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("emblem-xtask-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempTree(dir)
        }

        fn write(&self, rel: &str, text: &str) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn relative_paths_use_forward_slashes() {
        // the string rule: a backslash path (what `Path::display` gives on Windows) becomes `/`
        assert_eq!(slashes("src\\lib.rs"), "src/lib.rs");
        assert_eq!(slashes("crates/a\\b/c.rs"), "crates/a/b/c.rs");
        // the path helper built from the real separator of this OS
        let base = Path::new("repo");
        let file = base.join("crates").join("x").join("Cargo.toml");
        assert_eq!(display_rel(base, &file), "crates/x/Cargo.toml");
        // a path outside `base` yields nothing
        assert_eq!(display_rel(base, Path::new("elsewhere/a.rs")), "");
    }

    fn listed(files: &[(PathBuf, String)]) -> Vec<String> {
        files
            .iter()
            .map(|(p, _)| slashes(&p.display().to_string()))
            .collect()
    }

    #[test]
    fn rust_files_are_listed_sorted_relative_and_skip_build_output() {
        let t = TempTree::new("walk");
        t.write("Cargo.toml", "[workspace]\n");
        t.write("crates/a/Cargo.toml", "[package]\n");
        t.write("crates/a/src/lib.rs", "// a\n");
        t.write("crates/a/src/deep/mod.rs", "// deep\n");
        t.write("crates/a/tests/t.rs", "// t\n");
        t.write("crates/a/build.rs", "// b\n");
        // build output: the workspace-root target/ and a crate-root target/
        t.write("target/debug/build/gen.rs", "// generated\n");
        t.write("crates/a/target/debug/gen.rs", "// generated\n");
        t.write(".git/hooks/x.rs", "// git\n");
        let files = rust_files(&t.0, &t.0.join("crates/a")).unwrap();
        assert_eq!(
            listed(&files),
            [
                "crates/a/build.rs",
                "crates/a/src/deep/mod.rs",
                "crates/a/src/lib.rs",
                "crates/a/tests/t.rs"
            ]
        );
        assert_eq!(files[2].1, "// a\n");
        // the whole tree: the root target/ and .git are skipped there too
        let all = rust_files(&t.0, &t.0).unwrap();
        assert_eq!(listed(&all), listed(&files));
        // a directory that does not exist has no files
        assert!(rust_files(&t.0, &t.0.join("nope")).unwrap().is_empty());
    }

    /// Only cargo's own output directories are skipped: a module directory that happens to be
    /// called `target` (or `.git`) deeper in a crate is source and must be scanned.
    #[test]
    fn rust_files_scan_nested_directories_named_target() {
        let t = TempTree::new("nested-target");
        t.write("Cargo.toml", "[workspace]\n");
        t.write("crates/a/Cargo.toml", "[package]\n");
        t.write("crates/a/src/lib.rs", "mod target;\n");
        t.write("crates/a/src/target/mod.rs", "unsafe fn x() {}\n");
        t.write("crates/a/src/deep/target/y.rs", "// y\n");
        t.write("crates/a/tests/target/z.rs", "// z\n");
        t.write("crates/a/src/.git/w.rs", "// w\n");
        t.write("crates/a/target/debug/gen.rs", "// generated\n");
        t.write("target/debug/gen.rs", "// generated\n");
        let want = [
            "crates/a/src/.git/w.rs",
            "crates/a/src/deep/target/y.rs",
            "crates/a/src/lib.rs",
            "crates/a/src/target/mod.rs",
            "crates/a/tests/target/z.rs",
        ];
        // the unsafe gate scans the crate directory ...
        let files = rust_files(&t.0, &t.0.join("crates/a")).unwrap();
        assert_eq!(listed(&files), want);
        // ... and the purity gate scans `src/` of the crate
        let src = rust_files(&t.0, &t.0.join("crates/a/src")).unwrap();
        assert_eq!(
            listed(&src),
            [
                "crates/a/src/.git/w.rs",
                "crates/a/src/deep/target/y.rs",
                "crates/a/src/lib.rs",
                "crates/a/src/target/mod.rs"
            ]
        );
    }

    #[test]
    fn the_repo_root_is_the_parent_of_xtask() {
        assert!(repo_root().join("xtask/Cargo.toml").is_file());
        assert!(repo_root().join("Cargo.toml").is_file());
    }
}
