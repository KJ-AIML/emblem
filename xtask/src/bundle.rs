//! `cargo xtask bundle [--identity NAME] [--out DIR] [--smoke]`: the installable `Emblem.app`
//! (P3 Task 10; ADR-001 section 5 "Signing, without an Apple developer account").
//!
//! What it does, in order:
//! 1. `cargo tree -e features -p emblem` must not show `bench-seed`; then
//!    `cargo build --release --locked -p emblem` and nothing else: never `emblem-bench`, never
//!    `--workspace`, never a feature switch (the bench's seeding code is not in the shipped app).
//! 2. Writes `<out>/Emblem.app` (`--out`, default `dist`; a relative one is under the repo root):
//!    `Contents/MacOS/emblem`, `Contents/Info.plist`, `Contents/Resources/Emblem.icns` (the
//!    committed icon, made by `cargo xtask icon`). `bench` assembles its bundle with the same
//!    function (`assemble`), so what it measures is what ships.
//! 3. Signs it: ad-hoc (`codesign --force --deep --sign -`), or with `--identity NAME` (the
//!    owner's self-signed identity; `cargo xtask sign-setup` prints how to make one). No hardened
//!    runtime: the app is not notarised. Verifies with `codesign --verify --deep --strict`; a
//!    failure fails the task. Prints the `codesign -dv` summary.
//! 4. Measures the whole bundle and checks it against `Budgets::DEFAULT.app_size_mb`. Over the
//!    budget is a failure with the line `app size N MB > budget 20 MB`; the budget is never
//!    relaxed here. Sizes are megabytes of 2^20 bytes, as `bench::measure::MB` counts (about
//!    4.9% looser than the decimal megabyte the Finder shows).
//! 5. `--smoke`: runs the bundle's binary as `<bundle>/Contents/MacOS/emblem --world
//!    bundle-smoke` (never without `--world`: an installed bundle without it opens the real
//!    profile, R9), waits for its pid file and script socket, asks `window.probe` once, stops
//!    it with SIGTERM, and removes the test world.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use emblem_blueprint::Budgets;
use emblem_primitives::World;

use crate::bench::{self, BUNDLE_ID, BenchWorld};

/// The bundle's folder name.
pub const APP_NAME: &str = "Emblem.app";

/// `CFBundleExecutable`: the binary in `Contents/MacOS`, which `cargo build` names after the
/// `emblem` package.
pub const EXECUTABLE: &str = "emblem";

/// `CFBundleIconFile`: the icon's name in `Contents/Resources`, without `.icns`.
pub const ICON_NAME: &str = "Emblem";

/// The committed icon, relative to the repo root (`cargo xtask icon` makes it).
pub const ICON_REL: &str = "assets/Emblem.icns";

/// The test world `--smoke` runs in (R9: a world of its own, never the real profile).
pub const SMOKE_WORLD: &str = "bundle-smoke";

/// Bytes in a megabyte, as the other budgets count them (`bench::measure::MB`, 2^20).
pub const MB: u64 = bench::measure::MB;

const USAGE: &str = "\
usage: cargo xtask bundle [--identity NAME] [--out DIR] [--smoke]

  builds the release app (`cargo build --release -p emblem`) and writes DIR/Emblem.app
  (DIR defaults to `dist`; a relative DIR is under the repo root), signed ad-hoc, or with the
  code-signing identity NAME (`cargo xtask sign-setup` says how to make one). Verifies the
  signature and checks the bundle size against the 20 MB budget (megabytes of 2^20 bytes).
  --out replaces DIR/Emblem.app: an Emblem.app already there is removed first.
  --smoke   then runs the bundle with `--world bundle-smoke`, asks it `window.probe` over the
            script socket, stops it and removes that test world.

exit status: 0 done, 1 failed (build, signature, size over budget, smoke), 2 bad usage.";

// ---- Info.plist -----------------------------------------------------------------------------

/// The workspace version (`[workspace.package] version`; xtask inherits it): the app's
/// `CFBundleShortVersionString` and `CFBundleVersion`.
pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// The part of a property list that Info.plist uses.
enum Plist {
    Str(String),
    Bool(bool),
    Dict(Vec<(&'static str, Plist)>),
    Array(Vec<Plist>),
}

impl Plist {
    /// Writes the value in Apple's layout (tabs, one element per line); a dict's own
    /// `<dict>` line starts at the caller's indent.
    fn write(&self, depth: usize, out: &mut String) {
        match self {
            Plist::Str(s) => {
                out.push_str("<string>");
                out.push_str(&xml_escape(s));
                out.push_str("</string>\n");
            }
            Plist::Bool(true) => out.push_str("<true/>\n"),
            Plist::Bool(false) => out.push_str("<false/>\n"),
            Plist::Dict(entries) => {
                out.push_str("<dict>\n");
                for (key, value) in entries {
                    let inner = "\t".repeat(depth + 1);
                    out.push_str(&inner);
                    out.push_str("<key>");
                    out.push_str(key);
                    out.push_str("</key>\n");
                    out.push_str(&inner);
                    value.write(depth + 1, out);
                }
                out.push_str(&"\t".repeat(depth));
                out.push_str("</dict>\n");
            }
            Plist::Array(items) => {
                out.push_str("<array>\n");
                for item in items {
                    out.push_str(&"\t".repeat(depth + 1));
                    item.write(depth + 1, out);
                }
                out.push_str(&"\t".repeat(depth));
                out.push_str("</array>\n");
            }
        }
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The URL schemes the app opens as a web browser (`CFBundleURLTypes`).
pub const WEB_SCHEMES: [&str; 2] = ["http", "https"];

/// What macOS shows under its "find devices on local networks" question (`NSLocalNetworkUsageDescription`).
pub const LOCAL_NETWORK_USAGE: &str = "Emblem connects to devices on your own network only to open pages you ask for, such as your router's page or a site you are building.";

/// The bundle's `Info.plist` for app version `version`. Pure: the same text every time.
///
/// `NSAllowsArbitraryLoadsInWebContent`: a browser's pages load `http://` sites, and without the
/// key App Transport Security drops every cleartext load to a named host from a bundled app's
/// web views (IP addresses and `localhost` are exempt, `ok.localhost` is not: the Shield control
/// script never loaded). The key lifts ATS for web content only; the app's own connections stay
/// under it. (Search ships the broader `NSAllowsArbitraryLoads`; Safari's bundle has neither
/// key.) `LSFileQuarantineEnabled`: files the app writes are quarantined, as a browser's
/// downloads should be. The three usage descriptions: a page may ask for the camera, the
/// microphone or the location, and without the strings macOS ends an unsandboxed app that the
/// person has let use one.
///
/// `NSLocalNetworkUsageDescription`: the first time a page on the person's own network (a router
/// page, a development server, `192.168.x.x`) is opened, macOS asks "find devices on local networks";
/// without the key the question carries no sentence of ours (QA 0.1.0: the prompt also stole the
/// keyboard focus of the test runs).
///
/// `id` is the bundle identifier: `BUNDLE_ID` for the shipped app; the bench's bundle has its own
/// (`bench::BENCH_BUNDLE_ID`).
pub fn info_plist(version: &str, id: &str) -> String {
    let text = |v: &str| Plist::Str(v.to_owned());
    // Emblem's web views deny every camera, microphone and location request (emblem-web-wk
    // `delegates`, Task 17), so "only gives access when you allow it" stays true: nothing allows it.
    // But with the camera and microphone sentences here, WebKit asks macOS (TCC) before it asks
    // that delegate, so a page's first `getUserMedia` on a machine raises macOS's own camera or
    // microphone question, and the page is denied whatever the answer. Dropping those two sentences
    // is an owner decision (a TCC request without its sentence ends the process). Location: the
    // delegate's no comes first, and macOS is never asked.
    let usage = |what: &str| {
        Plist::Str(format!(
            "Websites you visit can ask to use your {what}. Emblem only gives access when you allow it."
        ))
    };
    let dict = Plist::Dict(vec![
        ("CFBundleIdentifier", text(id)),
        ("CFBundleExecutable", text(EXECUTABLE)),
        ("CFBundleName", text("Emblem")),
        ("CFBundleDisplayName", text("Emblem")),
        ("CFBundlePackageType", text("APPL")),
        ("CFBundleShortVersionString", text(version)),
        ("CFBundleVersion", text(version)),
        ("CFBundleIconFile", text(ICON_NAME)),
        ("LSMinimumSystemVersion", text("14.0")),
        (
            "LSApplicationCategoryType",
            text("public.app-category.productivity"),
        ),
        ("LSFileQuarantineEnabled", Plist::Bool(true)),
        ("NSHighResolutionCapable", Plist::Bool(true)),
        ("NSPrincipalClass", text("NSApplication")),
        (
            "NSAppTransportSecurity",
            Plist::Dict(vec![(
                "NSAllowsArbitraryLoadsInWebContent",
                Plist::Bool(true),
            )]),
        ),
        ("NSCameraUsageDescription", usage("camera")),
        ("NSMicrophoneUsageDescription", usage("microphone")),
        ("NSLocationWhenInUseUsageDescription", usage("location")),
        ("NSLocalNetworkUsageDescription", text(LOCAL_NETWORK_USAGE)),
        // A web browser to macOS: the app is offered as the default web browser (System Settings >
        // Desktop & Dock) only when it says it opens these links and HTML documents; AppKit then
        // hands a clicked link to `application:openURLs:` (`apps/emblem/src/links.rs`).
        (
            "CFBundleURLTypes",
            Plist::Array(vec![Plist::Dict(vec![
                ("CFBundleURLName", text("Web site URL")),
                ("CFBundleTypeRole", text("Viewer")),
                (
                    "CFBundleURLSchemes",
                    Plist::Array(WEB_SCHEMES.iter().map(|s| text(s)).collect()),
                ),
            ])]),
        ),
        // HTML files as an ALTERNATE handler: "Open With > Emblem" is offered, and Emblem never
        // takes `.html` away from the app the person chose for it.
        (
            "CFBundleDocumentTypes",
            Plist::Array(
                [
                    ("HTML document", "public.html"),
                    ("XHTML document", "public.xhtml"),
                ]
                .iter()
                .map(|(name, uti)| {
                    Plist::Dict(vec![
                        ("CFBundleTypeName", text(name)),
                        ("CFBundleTypeRole", text("Viewer")),
                        ("LSHandlerRank", text("Alternate")),
                        ("LSItemContentTypes", Plist::Array(vec![text(uti)])),
                    ])
                })
                .collect(),
            ),
        ),
    ]);
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n",
    );
    dict.write(0, &mut out);
    out.push_str("</plist>\n");
    out
}

// ---- the build ------------------------------------------------------------------------------

/// The arguments of the one build `bundle` runs: the app only, in release. Never the bench
/// (`emblem-bench`), never `--workspace`, never a feature switch: the bundle must not carry
/// `bench-seed`.
pub fn build_args() -> Vec<&'static str> {
    vec!["build", "--release", "--locked", "-p", "emblem"]
}

/// What the home folder is written as in the shipped binary.
pub const HOME_REMAP: &str = "/home/user";

/// The rustc flags for the bundle's release build, or `None` to leave the environment as it is.
/// The binary names the paths of the code it was built from (panic locations, the standard library
/// and the registry's crates); built on a person's Mac they start with their home folder, which a
/// downloaded app must not carry (QA 0.1.0 found the owner's folder name in the binary). So the
/// build adds `--remap-path-prefix=<HOME>=/home/user` to the flags that are already set
/// (`CARGO_ENCODED_RUSTFLAGS` first, else `RUSTFLAGS` split on blanks), and passes the lot as
/// `CARGO_ENCODED_RUSTFLAGS`: its separator is not a blank, so a home folder with a space in its
/// name stays one argument. Cargo keys its build cache on the flag list, so a bundle build and a
/// plain `cargo build --release` do not share compiled crates. `None` when `HOME` is unset, empty
/// or the root.
pub fn bundle_rustflags(
    encoded: Option<&str>,
    plain: Option<&str>,
    home: Option<&str>,
) -> Option<Vec<String>> {
    let home = home
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| !h.is_empty())?;
    let mut flags: Vec<String> = match (encoded, plain) {
        (Some(e), _) => e
            .split('\u{1f}')
            .filter(|f| !f.is_empty())
            .map(str::to_owned)
            .collect(),
        (None, Some(p)) => p.split_whitespace().map(str::to_owned).collect(),
        (None, None) => Vec::new(),
    };
    let remap = format!("--remap-path-prefix={home}={HOME_REMAP}");
    if !flags.contains(&remap) {
        flags.push(remap);
    }
    Some(flags)
}

/// The arguments of the feature check that runs before the build.
pub fn tree_args() -> Vec<&'static str> {
    vec!["tree", "--locked", "-e", "features", "-p", "emblem"]
}

/// Does `cargo tree -e features` output show feature `feature` switched on somewhere?
pub fn mentions_feature(tree: &str, feature: &str) -> bool {
    tree.contains(&format!("feature \"{feature}\""))
}

/// Fails if the app's dependency graph switches `bench-seed` on (it is for the bench's seeded
/// sessions, through xtask, and never for the shipped binary).
pub fn ensure_no_bench_seed(root: &Path) -> Result<(), String> {
    let out = crate::cargo_command()
        .args(tree_args())
        .current_dir(root)
        .output()
        .map_err(|e| format!("cargo tree: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo {} failed: {}",
            tree_args().join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let tree = String::from_utf8_lossy(&out.stdout);
    if !tree.contains("emblem-store") {
        return Err("cargo tree did not list emblem-store: cannot tell the features".to_owned());
    }
    if mentions_feature(&tree, "bench-seed") {
        return Err(format!(
            "`cargo {}` shows the `bench-seed` feature: the shipped app must not carry the bench's seeding code",
            tree_args().join(" ")
        ));
    }
    Ok(())
}

// ---- the bundle on disk ---------------------------------------------------------------------

/// Writes the bundle's files into `app` (its folders are created; the binary is replaced, not
/// overwritten in place, so a running copy keeps its own inode):
/// `Contents/MacOS/emblem` (the release binary of `root`, from `target_dir`), `Contents/Info.plist` and
/// `Contents/Resources/Emblem.icns` (the committed icon). `cargo xtask bench` assembles its
/// bundle with this too.
pub fn assemble(root: &Path, app: &Path) -> Result<(), String> {
    assemble_as(root, app, BUNDLE_ID)
}

/// `assemble` with the bundle identifier `id` (`bench::assemble_bundle`: the bench's own).
pub fn assemble_as(root: &Path, app: &Path, id: &str) -> Result<(), String> {
    assemble_from(&target_dir(root), root, app, id)
}

/// The folder cargo builds into for the repo at `root` (Task 10 M6): cargo's own answer,
/// `target_directory` of `cargo metadata --format-version 1 --no-deps` run in `root` (it follows
/// `CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR` and a `build.target-dir` in any cargo config;
/// `--no-deps` reads no index, so nothing goes over the network). Reading `<root>/target/release`
/// while cargo built elsewhere would bundle a stale binary. If `cargo metadata` gives no answer,
/// `CARGO_TARGET_DIR` (relative to `root` when relative) or `<root>/target` (`target_dir_from`).
pub fn target_dir(root: &Path) -> PathBuf {
    let mut cmd = crate::cargo_command();
    cmd.args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .current_dir(root)
        .stderr(Stdio::null());
    cmd.output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| target_dir_of(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_else(|| target_dir_from(root, std::env::var_os("CARGO_TARGET_DIR")))
}

/// `target_directory` of a `cargo metadata` reply; `None` when it has none (or an empty one).
fn target_dir_of(json: &str) -> Option<PathBuf> {
    let reply: serde_json::Value = serde_json::from_str(json).ok()?;
    let dir = reply.get("target_directory")?.as_str()?;
    (!dir.is_empty()).then(|| PathBuf::from(dir))
}

/// `target_dir` for the value `env` of `CARGO_TARGET_DIR` (an empty one is unset).
fn target_dir_from(root: &Path, env: Option<OsString>) -> PathBuf {
    match env.filter(|v| !v.is_empty()) {
        Some(dir) => root.join(dir),
        None => root.join("target"),
    }
}

/// `assemble_as` with the release binary taken from the target folder `target`.
fn assemble_from(target: &Path, root: &Path, app: &Path, id: &str) -> Result<(), String> {
    let binary = target.join("release").join(EXECUTABLE);
    if !binary.is_file() {
        return Err(format!(
            "{} is missing: build it first (cargo build --release -p emblem)",
            binary.display()
        ));
    }
    let icon = root.join(ICON_REL);
    if !icon.is_file() {
        return Err(format!(
            "{ICON_REL} is missing: make it with `cargo xtask icon`"
        ));
    }
    let contents = app.join("Contents");
    let macos = contents.join("MacOS");
    let resources = contents.join("Resources");
    for dir in [&macos, &resources] {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let exe = macos.join(EXECUTABLE);
    let _old = std::fs::remove_file(&exe);
    std::fs::copy(&binary, &exe).map_err(|e| format!("copy to {}: {e}", exe.display()))?;
    let plist = contents.join("Info.plist");
    std::fs::write(&plist, info_plist(app_version(), id))
        .map_err(|e| format!("{}: {e}", plist.display()))?;
    let icon_to = resources.join(format!("{ICON_NAME}.icns"));
    std::fs::copy(&icon, &icon_to).map_err(|e| format!("copy to {}: {e}", icon_to.display()))?;
    Ok(())
}

/// `<out>/Emblem.app`, free: an earlier bundle there is removed whole (this one folder, by its
/// name), and `out` is created.
fn fresh_app(out: &Path) -> Result<PathBuf, String> {
    let app = out.join(APP_NAME);
    match std::fs::symlink_metadata(&app) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&app)
            .map_err(|e| format!("remove the old {}: {e}", app.display()))?,
        Ok(_) => {
            return Err(format!(
                "{} exists and is not a folder; left alone",
                app.display()
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", app.display())),
    }
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(app)
}

/// Every file under `dir` with its size in bytes (links are not followed).
fn files_with_sizes(dir: &Path) -> Result<Vec<(PathBuf, u64)>, String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries =
            std::fs::read_dir(&d).map_err(|e| format!("read_dir {}: {e}", d.display()))?;
        for entry in entries {
            let path = entry
                .map_err(|e| format!("read_dir {}: {e}", d.display()))?
                .path();
            let meta =
                std::fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if meta.is_dir() {
                stack.push(path);
            } else {
                out.push((path, meta.len()));
            }
        }
    }
    Ok(out)
}

/// The size of a bundle: the bytes of all its files.
pub fn dir_size(dir: &Path) -> Result<u64, String> {
    Ok(files_with_sizes(dir)?
        .iter()
        .fold(0_u64, |sum, (_, n)| sum.saturating_add(*n)))
}

/// The size against the budget: `Ok` when `bytes` is at most `budget_mb` megabytes, `Err` above
/// it, each with the line to print. The size is rounded up to a tenth of a megabyte, so an
/// over-budget bundle never reads as the budget itself. A megabyte is 2^20 bytes (`MB`, the same
/// as `bench::measure::MB`), about 4.9% more than the decimal megabyte the Finder shows.
pub fn check_size(bytes: u64, budget_mb: u32) -> Result<String, String> {
    let limit = u64::from(budget_mb).saturating_mul(MB);
    let size = format!("app size {}", mb_text(bytes));
    if bytes <= limit {
        Ok(format!("{size} <= budget {budget_mb} MB"))
    } else {
        Err(format!("{size} > budget {budget_mb} MB"))
    }
}

/// The size in megabytes as the line prints it (a tenth of a megabyte, rounded up).
fn mb_text(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10).div_ceil(MB);
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

// ---- signing --------------------------------------------------------------------------------

/// The arguments of `codesign` that sign `app`: ad-hoc (`-`) without an identity, else the
/// named one. No `--options runtime`: the app is not notarised.
pub fn sign_args(app: &Path, identity: Option<&str>) -> Vec<OsString> {
    vec![
        "--force".into(),
        "--deep".into(),
        "--sign".into(),
        identity.unwrap_or("-").into(),
        app.as_os_str().to_owned(),
    ]
}

/// The arguments of `codesign` that verify `app`.
pub fn verify_args(app: &Path) -> Vec<OsString> {
    vec![
        "--verify".into(),
        "--deep".into(),
        "--strict".into(),
        app.as_os_str().to_owned(),
    ]
}

/// Runs `codesign` with `args`; the output when it exits 0, else an error with what it said.
fn codesign(args: &[OsString]) -> Result<std::process::Output, String> {
    let what = args
        .first()
        .map_or_else(String::new, |a| a.to_string_lossy().into_owned());
    let out = Command::new("/usr/bin/codesign")
        .args(args)
        .output()
        .map_err(|e| format!("codesign {what}: {e}"))?;
    if out.status.success() {
        Ok(out)
    } else {
        Err(format!(
            "codesign {what} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// Signs, verifies and summarises (`codesign -dv`, which prints on stderr): the summary lines.
fn sign_and_verify(app: &Path, identity: Option<&str>) -> Result<Vec<String>, String> {
    codesign(&sign_args(app, identity))?;
    codesign(&verify_args(app))?;
    let described = codesign(&["-dv".into(), app.as_os_str().to_owned()])?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&described.stdout),
        String::from_utf8_lossy(&described.stderr)
    );
    Ok(text.lines().map(str::to_owned).collect())
}

// ---- smoke ----------------------------------------------------------------------------------

/// The arguments of the smoke launch. Always `--world NAME` with `NAME` a test world's name
/// (R9: the bundle is not under `target/`, so without `--world` it would open the real profile).
pub fn smoke_args(world: &str) -> Result<Vec<OsString>, String> {
    let parsed = World::parse(world).map_err(|e| format!("smoke world `{world}`: {e}"))?;
    if !parsed.is_test() {
        return Err(format!("smoke world `{world}` is not a test world"));
    }
    Ok(vec!["--world".into(), world.into()])
}

/// The one command the smoke test launches: `<exe> --world <world>`.
pub fn smoke_command(exe: &Path, world: &str) -> Result<Command, String> {
    let args = smoke_args(world)?;
    let mut cmd = Command::new(exe);
    cmd.args(args);
    Ok(cmd)
}

/// How long the app has to write its pid file and answer `window.probe`.
const SMOKE_LAUNCH: Duration = Duration::from_secs(30);
/// How long it has to exit after SIGTERM before it is killed (and the smoke test fails).
const SMOKE_STOP: Duration = Duration::from_secs(10);

fn is_emblem(pid: i32) -> bool {
    emblem_sys_mac::proc::process_name(pid).is_some_and(|n| n == EXECUTABLE)
}

/// Waits for the pid file and the script socket of the launched app, asks `window.probe` once:
/// what it answered.
fn smoke_probe(child: &mut Child, world: &BenchWorld, started: Instant) -> Result<String, String> {
    let deadline = started + SMOKE_LAUNCH;
    let pid = loop {
        if let Some(status) = child.try_wait().map_err(|e| format!("wait: {e}"))? {
            return Err(format!("the app exited while starting ({status})"));
        }
        if let Some(pid) = bench::pid_in_file(world) {
            break pid;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "no pid file {} after {SMOKE_LAUNCH:?}",
                world.profile.join(bench::PID_FILE).display()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let pid_after = started.elapsed();
    if i32::try_from(child.id()).ok() != Some(pid) {
        return Err(format!(
            "the pid file says {pid}, the process started is {}",
            child.id()
        ));
    }
    let within = SMOKE_LAUNCH.max(started.elapsed() + Duration::from_secs(5));
    let (launch, _conn, probe) = bench::first_probe(world, started, within)?;
    let tabs = probe.get("tabs").and_then(serde_json::Value::as_array);
    let Some(tabs) = tabs else {
        return Err(format!("window.probe answered without `tabs`: {probe}"));
    };
    Ok(format!(
        "pid file {pid} after {pid_after:.2?}, socket {} after {:.2?}, window.probe answered after {:.2?}: {} tab(s)\n  {probe}",
        world.socket.display(),
        launch.socket_file.unwrap_or(launch.first_probe),
        launch.first_probe,
        tabs.len()
    ))
}

/// SIGTERM, then up to `within` for the child to exit (and be reaped); killed after that and
/// reported as an error.
fn terminate(child: &mut Child, within: Duration) -> Result<ExitStatus, String> {
    if let Some(status) = child.try_wait().map_err(|e| format!("wait: {e}"))? {
        return Ok(status);
    }
    let pid = i32::try_from(child.id()).map_err(|e| format!("pid: {e}"))?;
    let _sent = bench::signal(pid, "TERM");
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().map_err(|e| format!("wait: {e}"))? {
            return Ok(status);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _killed = child.kill();
    let _reaped = child.wait();
    Err(format!(
        "the app did not exit within {within:?} of SIGTERM; killed"
    ))
}

/// The last lines of the app's own output, for a failed smoke test.
fn log_tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(15);
    lines.get(from..).unwrap_or_default().join("\n")
}

/// `--smoke`: runs `<app>/Contents/MacOS/emblem --world bundle-smoke`, checks it answers
/// `window.probe`, stops it and removes the test world. The lines to print.
fn smoke(app: &Path) -> Result<Vec<String>, String> {
    let exe = app.join("Contents").join("MacOS").join(EXECUTABLE);
    if !exe.is_file() {
        return Err(format!("{} is missing", exe.display()));
    }
    let home = bench::home()?;
    let world = BenchWorld::named(&home, SMOKE_WORLD, BUNDLE_ID)?;
    if let Some(pid) = bench::pid_in_file(&world)
        && is_emblem(pid)
    {
        return Err(format!(
            "an Emblem (pid {pid}) is running in the test world {SMOKE_WORLD}; stop it first"
        ));
    }
    // What an earlier, interrupted run left (this test world only), gone first.
    let leftovers = world.remove();
    if !leftovers.is_empty() {
        return Err(leftovers.join("; "));
    }

    let log = std::env::temp_dir().join(format!("emblem-bundle-smoke-{}.log", std::process::id()));
    let log_out = std::fs::File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    let log_err = log_out
        .try_clone()
        .map_err(|e| format!("{}: {e}", log.display()))?;
    let mut cmd = smoke_command(&exe, SMOKE_WORLD)?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));
    let mut lines = vec![format!("{} --world {SMOKE_WORLD}", exe.display())];
    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("start {}: {e}", exe.display()))?;

    let probed = smoke_probe(&mut child, &world, started);
    let stopped = terminate(&mut child, SMOKE_STOP);
    let removed = world.remove();
    if !world.socket.starts_with(&world.profile) {
        let _gone = std::fs::remove_file(&world.socket);
    }

    let mut problems = Vec::new();
    match probed {
        Ok(text) => lines.push(text),
        Err(e) => problems.push(e),
    }
    match stopped {
        Ok(status) => lines.push(format!("stopped with SIGTERM: {status}")),
        Err(e) => problems.push(e),
    }
    if removed.is_empty() {
        lines.push(format!("removed the test world {}", world.name));
    } else {
        problems.extend(removed);
    }
    if problems.is_empty() {
        let _gone = std::fs::remove_file(&log);
        Ok(lines)
    } else {
        Err(format!(
            "{}\n  the app's output ({}):\n{}",
            problems.join("\n  "),
            log.display(),
            log_tail(&log)
        ))
    }
}

// ---- the command ----------------------------------------------------------------------------

/// What `cargo xtask bundle` was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// The code-signing identity (`--identity`); ad-hoc without one.
    pub identity: Option<String>,
    /// The folder that gets `Emblem.app` (`--out`, default `dist`).
    pub out: PathBuf,
    /// Run the smoke test after the build.
    pub smoke: bool,
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Options, String> {
        let mut o = Options {
            identity: None,
            out: PathBuf::from("dist"),
            smoke: false,
        };
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--smoke" => o.smoke = true,
                "--identity" => {
                    let name = it.next().filter(|n| !n.is_empty());
                    o.identity = Some(name.ok_or("--identity needs a name")?.clone());
                }
                "--out" => {
                    let dir = it.next().filter(|d| !d.is_empty());
                    o.out = PathBuf::from(dir.ok_or("--out needs a folder")?);
                }
                other => return Err(format!("unknown option `{other}`")),
            }
        }
        Ok(o)
    }
}

/// `path` as the repo shows it: relative to `root` when it is under it.
fn shown(root: &Path, path: &Path) -> String {
    match crate::display_rel(root, path) {
        rel if rel.is_empty() => path.display().to_string(),
        rel => rel,
    }
}

/// Everything up to a signed bundle: the feature check, the build, the files, the signature.
fn make_bundle(root: &Path, out: &Path, identity: Option<&str>) -> Result<PathBuf, String> {
    ensure_no_bench_seed(root)?;
    println!("bundle: cargo {}", build_args().join(" "));
    let built = Instant::now();
    let mut cmd = crate::cargo_command();
    cmd.args(build_args()).current_dir(root);
    // The shipped binary must not carry the build machine's home folder (the paths panics and debug
    // info name): see `bundle_rustflags`.
    if let Some(flags) = bundle_rustflags(
        std::env::var("CARGO_ENCODED_RUSTFLAGS").ok().as_deref(),
        std::env::var("RUSTFLAGS").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    ) {
        cmd.env("CARGO_ENCODED_RUSTFLAGS", flags.join("\u{1f}"));
    }
    bench::run_status(cmd, &format!("cargo {}", build_args().join(" ")))?;
    println!("bundle: built in {:.1?}", built.elapsed());

    let app = fresh_app(out)?;
    assemble(root, &app)?;
    let plist = app.join("Contents").join("Info.plist");
    let lint = Command::new("/usr/bin/plutil")
        .arg("-lint")
        .arg(&plist)
        .output()
        .map_err(|e| format!("plutil: {e}"))?;
    if !lint.status.success() {
        return Err(format!(
            "Info.plist is not a valid property list: {}{}",
            String::from_utf8_lossy(&lint.stdout),
            String::from_utf8_lossy(&lint.stderr)
        ));
    }
    println!("bundle: wrote {}", shown(root, &app));

    let who = identity.map_or_else(|| "ad-hoc".to_owned(), |i| format!("identity `{i}`"));
    println!("bundle: signing ({who}), then verifying");
    let summary = sign_and_verify(&app, identity)?;
    println!("bundle: codesign --verify --deep --strict: ok; codesign -dv:");
    for line in summary {
        println!("  {line}");
    }
    Ok(app)
}

/// `cargo xtask bundle`.
pub fn run(root: &Path, args: &[String]) -> ExitCode {
    if matches!(
        args.first().map(String::as_str),
        Some("help" | "--help" | "-h")
    ) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let opts = match Options::parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("bundle: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let out = if opts.out.is_absolute() {
        opts.out.clone()
    } else {
        root.join(&opts.out)
    };
    let app = match make_bundle(root, &out, opts.identity.as_deref()) {
        Ok(app) => app,
        Err(e) => {
            eprintln!("bundle: FAILED {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut ok = true;

    // the size, against the budget (never relaxed here)
    match dir_size(&app) {
        Ok(bytes) => match check_size(bytes, Budgets::DEFAULT.app_size_mb) {
            Ok(line) => println!("{line}"),
            Err(line) => {
                eprintln!("{line}");
                ok = false;
            }
        },
        Err(e) => {
            eprintln!("bundle: FAILED measuring {}: {e}", app.display());
            ok = false;
        }
    }
    // the largest files: where a smaller bundle would have to save
    if let Ok(mut files) = files_with_sizes(&app) {
        files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (path, n) in files.iter().take(4) {
            println!("  {:>9}  {}", mb_text(*n), shown(&app, path));
        }
    }

    if opts.smoke {
        match smoke(&app) {
            Ok(lines) => {
                for line in lines {
                    println!("smoke: {line}");
                }
            }
            Err(e) => {
                eprintln!("smoke: FAILED {e}");
                ok = false;
            }
        }
    }

    if ok {
        println!("bundle: OK {}", shown(root, &app));
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "bundle: FAILED (the bundle is left at {})",
            shown(root, &app)
        );
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TempDir;
    use emblem_primitives::World;
    use std::ffi::OsStr;

    // ---- a small reader for the XML property list: the tests parse the plist, they do not
    // search its text ------------------------------------------------------------------------

    #[derive(Debug, Clone, PartialEq)]
    enum Pv {
        Str(String),
        Bool(bool),
        Dict(Vec<(String, Pv)>),
        Array(Vec<Pv>),
    }

    #[derive(Debug, PartialEq)]
    enum Tok {
        Open(String),
        Close(String),
        Empty(String),
        Text(String),
    }

    fn unescape(s: &str) -> String {
        s.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&")
    }

    fn tokens(xml: &str) -> Result<Vec<Tok>, String> {
        let mut out = Vec::new();
        let mut rest = xml;
        while let Some(lt) = rest.find('<') {
            let text = &rest[..lt];
            if !text.trim().is_empty() {
                out.push(Tok::Text(unescape(text)));
            }
            let gt = rest[lt..].find('>').ok_or("an unterminated tag")? + lt;
            let tag = &rest[lt + 1..gt];
            rest = &rest[gt + 1..];
            if tag.starts_with('?') || tag.starts_with('!') {
                continue;
            }
            let name = |t: &str| t.split_whitespace().next().unwrap_or("").to_owned();
            if let Some(close) = tag.strip_prefix('/') {
                out.push(Tok::Close(name(close)));
            } else if let Some(empty) = tag.strip_suffix('/') {
                out.push(Tok::Empty(name(empty)));
            } else {
                out.push(Tok::Open(name(tag)));
            }
        }
        if !rest.trim().is_empty() {
            return Err(format!("text after the last tag: {rest}"));
        }
        Ok(out)
    }

    type Toks = std::iter::Peekable<std::vec::IntoIter<Tok>>;

    fn expect_close(toks: &mut Toks, name: &str) -> Result<(), String> {
        match toks.next() {
            Some(Tok::Close(n)) if n == name => Ok(()),
            other => Err(format!("</{name}> was expected, got {other:?}")),
        }
    }

    fn value(toks: &mut Toks) -> Result<Pv, String> {
        match toks.next() {
            Some(Tok::Empty(n)) if n == "true" => Ok(Pv::Bool(true)),
            Some(Tok::Empty(n)) if n == "false" => Ok(Pv::Bool(false)),
            Some(Tok::Open(n)) if n == "string" => {
                let text = match toks.peek() {
                    Some(Tok::Text(_)) => match toks.next() {
                        Some(Tok::Text(t)) => t,
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                expect_close(toks, "string")?;
                Ok(Pv::Str(text))
            }
            Some(Tok::Open(n)) if n == "dict" => {
                let mut entries = Vec::new();
                loop {
                    match toks.next() {
                        Some(Tok::Close(n)) if n == "dict" => return Ok(Pv::Dict(entries)),
                        Some(Tok::Open(n)) if n == "key" => {
                            let key = match toks.next() {
                                Some(Tok::Text(t)) => t,
                                other => return Err(format!("a key name, got {other:?}")),
                            };
                            expect_close(toks, "key")?;
                            entries.push((key, value(toks)?));
                        }
                        other => return Err(format!("inside a dict: {other:?}")),
                    }
                }
            }
            Some(Tok::Open(n)) if n == "array" => {
                let mut items = Vec::new();
                while !matches!(toks.peek(), Some(Tok::Close(n)) if n == "array") {
                    items.push(value(toks)?);
                }
                expect_close(toks, "array")?;
                Ok(Pv::Array(items))
            }
            other => Err(format!("a value was expected, got {other:?}")),
        }
    }

    fn parse_plist(xml: &str) -> Result<Vec<(String, Pv)>, String> {
        let mut toks = tokens(xml)?.into_iter().peekable();
        match toks.next() {
            Some(Tok::Open(n)) if n == "plist" => {}
            other => return Err(format!("<plist> was expected, got {other:?}")),
        }
        let Pv::Dict(top) = value(&mut toks)? else {
            return Err("the top value is not a dict".to_owned());
        };
        expect_close(&mut toks, "plist")?;
        match toks.next() {
            None => Ok(top),
            Some(extra) => Err(format!("after </plist>: {extra:?}")),
        }
    }

    fn s(v: &str) -> Pv {
        Pv::Str(v.to_owned())
    }

    fn get<'a>(plist: &'a [(String, Pv)], key: &str) -> Option<&'a Pv> {
        plist.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    // ---- Info.plist ------------------------------------------------------------------------

    #[test]
    fn bundle_plist_has_web_content_ats_and_icon() {
        let xml = info_plist("1.2.3", BUNDLE_ID);
        assert!(xml.starts_with("<?xml"));
        assert!(xml.trim_end().ends_with("</plist>"));
        let plist = parse_plist(&xml).unwrap();
        for (key, want) in [
            ("CFBundleIdentifier", s("app.emblem.Emblem")),
            ("CFBundleExecutable", s("emblem")),
            ("CFBundleName", s("Emblem")),
            ("CFBundleDisplayName", s("Emblem")),
            ("CFBundlePackageType", s("APPL")),
            ("CFBundleIconFile", s("Emblem")),
            ("LSMinimumSystemVersion", s("14.0")),
            ("NSHighResolutionCapable", Pv::Bool(true)),
            ("NSPrincipalClass", s("NSApplication")),
            (
                "LSApplicationCategoryType",
                s("public.app-category.productivity"),
            ),
            // files the app writes are quarantined (a browser's key)
            ("LSFileQuarantineEnabled", Pv::Bool(true)),
        ] {
            assert_eq!(get(&plist, key), Some(&want), "{key}");
        }
        // The icon file named there is the committed one (CFBundleIconFile has no extension).
        assert_eq!(
            Path::new(ICON_REL).file_stem(),
            Some(OsStr::new("Emblem")),
            "CFBundleIconFile names the file in Resources"
        );
        // App Transport Security: lifted for web content only, never app-wide.
        assert_eq!(
            get(&plist, "NSAppTransportSecurity"),
            Some(&Pv::Dict(vec![(
                "NSAllowsArbitraryLoadsInWebContent".to_owned(),
                Pv::Bool(true)
            )])),
            "the ATS dict holds the web-content key and nothing else"
        );
        assert_eq!(get(&plist, "NSAllowsArbitraryLoads"), None);
        // Usage descriptions: without them macOS ends an app that is allowed to use the device.
        for (key, what) in [
            ("NSCameraUsageDescription", "camera"),
            ("NSMicrophoneUsageDescription", "microphone"),
            ("NSLocationWhenInUseUsageDescription", "location"),
        ] {
            assert_eq!(
                get(&plist, key),
                Some(&s(&format!(
                    "Websites you visit can ask to use your {what}. Emblem only gives access when you allow it."
                ))),
                "{key}"
            );
        }
        // The local-network question carries a sentence of ours, and the sentence promises nothing
        // the app does not do.
        assert_eq!(
            get(&plist, "NSLocalNetworkUsageDescription"),
            Some(&s(LOCAL_NETWORK_USAGE)),
        );
        assert!(LOCAL_NETWORK_USAGE.len() > 40 && LOCAL_NETWORK_USAGE.is_ascii());
        // A web browser to macOS: http and https as URL schemes (what makes the app a candidate for
        // the default web browser), and HTML only as an ALTERNATE handler (Emblem never claims the
        // person's `.html` files).
        let Some(Pv::Array(url_types)) = get(&plist, "CFBundleURLTypes") else {
            panic!("CFBundleURLTypes is an array");
        };
        assert_eq!(url_types.len(), 1);
        let Pv::Dict(url_type) = &url_types[0] else {
            panic!("a URL type is a dict");
        };
        assert_eq!(
            get(url_type, "CFBundleURLSchemes"),
            Some(&Pv::Array(vec![s("http"), s("https")])),
            "exactly the web schemes: never `file`, `javascript` or Emblem's own"
        );
        assert_eq!(get(url_type, "CFBundleTypeRole"), Some(&s("Viewer")));
        assert_eq!(WEB_SCHEMES, ["http", "https"]);
        let Some(Pv::Array(doc_types)) = get(&plist, "CFBundleDocumentTypes") else {
            panic!("CFBundleDocumentTypes is an array");
        };
        let mut utis = Vec::new();
        for doc in doc_types {
            let Pv::Dict(doc) = doc else {
                panic!("a document type is a dict");
            };
            assert_eq!(get(doc, "LSHandlerRank"), Some(&s("Alternate")), "{doc:?}");
            assert_eq!(get(doc, "CFBundleTypeRole"), Some(&s("Viewer")), "{doc:?}");
            let Some(Pv::Array(types)) = get(doc, "LSItemContentTypes") else {
                panic!("LSItemContentTypes is an array");
            };
            utis.extend(types.iter().cloned());
        }
        assert_eq!(utis, vec![s("public.html"), s("public.xhtml")]);
        // no key twice (a dict reader would keep only one of them)
        let mut keys: Vec<&str> = plist.iter().map(|(k, _)| k.as_str()).collect();
        let n = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), n, "a key is set twice");
    }

    /// Apple's own parser agrees that the file is a property list.
    #[test]
    #[cfg(target_os = "macos")]
    fn the_plist_passes_plutil() {
        let dir = TempDir::new("plutil");
        let file = dir.path().join("Info.plist");
        std::fs::write(&file, info_plist(app_version(), BUNDLE_ID)).unwrap();
        let out = Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn plist_version_matches_workspace() {
        let manifest: toml::Table = std::fs::read_to_string(crate::repo_root().join("Cargo.toml"))
            .unwrap()
            .parse()
            .unwrap();
        let workspace_version = manifest
            .get("workspace")
            .and_then(|w| w.get("package"))
            .and_then(|p| p.get("version"))
            .and_then(toml::Value::as_str)
            .unwrap();
        assert_eq!(app_version(), workspace_version);
        let plist = parse_plist(&info_plist(app_version(), BUNDLE_ID)).unwrap();
        for key in ["CFBundleShortVersionString", "CFBundleVersion"] {
            assert_eq!(get(&plist, key), Some(&s(workspace_version)), "{key}");
        }
    }

    // ---- the build ---------------------------------------------------------------------------

    #[test]
    fn the_bundle_build_remaps_the_home_folder_and_keeps_the_flags_already_set() {
        let remap = "--remap-path-prefix=/Users/jo=/home/user".to_owned();
        // nothing set: just the remap
        assert_eq!(
            bundle_rustflags(None, None, Some("/Users/jo")),
            Some(vec![remap.clone()])
        );
        // a trailing slash does not change the prefix
        assert_eq!(
            bundle_rustflags(None, None, Some("/Users/jo/")),
            Some(vec![remap.clone()])
        );
        // RUSTFLAGS set: kept, split on blanks, remap last
        assert_eq!(
            bundle_rustflags(None, Some("-C target-cpu=native"), Some("/Users/jo")),
            Some(vec!["-C".into(), "target-cpu=native".into(), remap.clone()])
        );
        // the encoded variable wins over RUSTFLAGS, as it does in cargo
        assert_eq!(
            bundle_rustflags(Some("-Cx\u{1f}-Cy"), Some("-Cz"), Some("/Users/jo")),
            Some(vec!["-Cx".into(), "-Cy".into(), remap.clone()])
        );
        // already there: not added twice
        assert_eq!(
            bundle_rustflags(None, Some(&remap), Some("/Users/jo")),
            Some(vec![remap.clone()])
        );
        // a home folder with a blank in it stays ONE argument
        assert_eq!(
            bundle_rustflags(None, None, Some("/Users/Jo Smith")),
            Some(vec![
                "--remap-path-prefix=/Users/Jo Smith=/home/user".into()
            ])
        );
        // no usable home: leave the environment alone
        for home in [None, Some(""), Some("/")] {
            assert_eq!(bundle_rustflags(None, Some("-Cx"), home), None, "{home:?}");
        }
        // the build step actually uses it
        let source = include_str!("bundle.rs");
        let step = &source[source.find("fn make_bundle(").unwrap()..];
        let step = &step[..step.find("\n}\n").unwrap()];
        assert!(step.contains("bundle_rustflags("), "{step}");
        assert!(step.contains("CARGO_ENCODED_RUSTFLAGS"), "{step}");
    }

    #[test]
    fn bundle_build_excludes_bench_seed() {
        let args = build_args();
        assert_eq!(args.first(), Some(&"build"));
        assert!(args.contains(&"--release"));
        // exactly `-p emblem`: not the bench, not the workspace, no feature switches
        assert_eq!(args.iter().filter(|a| **a == "-p").count(), 1, "{args:?}");
        assert!(args.windows(2).any(|w| w == ["-p", "emblem"]), "{args:?}");
        for banned in [
            "emblem-bench",
            "--workspace",
            "--all",
            "--features",
            "-F",
            "--no-default-features",
            "bench-seed",
        ] {
            assert!(
                !args.iter().any(|a| a.contains(banned)),
                "the build line must not name `{banned}`: {args:?}"
            );
        }

        // the reader of `cargo tree`'s output
        assert!(mentions_feature(
            "emblem-store v0.1.0\n└── emblem-store feature \"bench-seed\"\n",
            "bench-seed"
        ));
        assert!(!mentions_feature(
            "emblem-store feature \"default\"\n",
            "bench-seed"
        ));

        // and the real graph: `cargo tree -e features -p emblem` has no bench-seed. (xtask asks
        // emblem-store for it, for the bench's seeded sessions; the app does not.)
        assert_eq!(tree_args()[..4], ["tree", "--locked", "-e", "features"]);
        assert!(tree_args().windows(2).any(|w| w == ["-p", "emblem"]));
        ensure_no_bench_seed(&crate::repo_root()).unwrap();
    }

    // ---- size ----------------------------------------------------------------------------------

    #[test]
    fn bundle_size_checked() {
        let budget = Budgets::DEFAULT.app_size_mb;
        assert_eq!(budget, 20);
        let limit = u64::from(budget) * MB;
        // below
        assert_eq!(
            check_size(12 * MB, budget),
            Ok("app size 12.0 MB <= budget 20 MB".to_owned())
        );
        assert!(check_size(limit - 1, budget).is_ok());
        // at the budget: allowed
        assert_eq!(
            check_size(limit, budget),
            Ok("app size 20.0 MB <= budget 20 MB".to_owned())
        );
        // above: the number is rounded up, so it never reads as the budget itself
        assert_eq!(
            check_size(limit + 1, budget),
            Err("app size 20.1 MB > budget 20 MB".to_owned())
        );
        assert_eq!(
            check_size(25 * MB + MB / 2, budget),
            Err("app size 25.5 MB > budget 20 MB".to_owned())
        );
        // the budget is the argument: no other number is built in
        assert!(check_size(11 * MB, 10).is_err());
        assert!(check_size(10 * MB, 10).is_ok());
    }

    #[test]
    fn a_bundle_is_measured_as_the_sum_of_its_files() {
        let dir = TempDir::new("dirsize");
        let app = dir.path().join("Emblem.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::create_dir_all(app.join("Contents/Resources")).unwrap();
        std::fs::write(app.join("Contents/MacOS/emblem"), vec![0_u8; 1000]).unwrap();
        std::fs::write(app.join("Contents/Info.plist"), vec![0_u8; 234]).unwrap();
        std::fs::write(app.join("Contents/Resources/Emblem.icns"), vec![0_u8; 66]).unwrap();
        assert_eq!(dir_size(&app), Ok(1300));
        assert!(dir_size(&dir.path().join("missing")).is_err());
    }

    // ---- signing -------------------------------------------------------------------------------

    #[test]
    fn signing_is_ad_hoc_by_default_and_takes_a_named_identity() {
        let app = Path::new("dist/Emblem.app");
        let os = |l: &[&str]| l.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            sign_args(app, None),
            os(&["--force", "--deep", "--sign", "-", "dist/Emblem.app"])
        );
        assert_eq!(
            sign_args(app, Some("Emblem Local")),
            os(&[
                "--force",
                "--deep",
                "--sign",
                "Emblem Local",
                "dist/Emblem.app"
            ])
        );
        assert_eq!(
            verify_args(app),
            os(&["--verify", "--deep", "--strict", "dist/Emblem.app"])
        );
        // not notarised, so no hardened runtime
        for args in [sign_args(app, None), sign_args(app, Some("x"))] {
            assert!(!args.iter().any(|a| a == "--options" || a == "runtime"));
        }
    }

    // ---- smoke ---------------------------------------------------------------------------------

    /// The one place the smoke test builds its launch line always names a world (R9): without
    /// `--world` an installed bundle opens the real profile.
    #[test]
    fn smoke_never_launches_without_world() {
        let exe = Path::new("dist/Emblem.app/Contents/MacOS/emblem");
        assert!(World::parse(SMOKE_WORLD).unwrap().is_test());
        for name in [SMOKE_WORLD, "x", "a-b-9"] {
            let cmd = smoke_command(exe, name).unwrap();
            assert_eq!(cmd.get_program(), exe.as_os_str());
            let args: Vec<&OsStr> = cmd.get_args().collect();
            assert_eq!(args, ["--world", name], "{name}");
        }
        // a name that is not a test world's gives no command at all
        for bad in ["", "Upper", "has space", "../escape", &"a".repeat(33)] {
            assert!(smoke_command(exe, bad).is_err(), "{bad:?}");
        }
    }

    /// `--help` says what `--out` does to a bundle that is already there, and which megabyte the
    /// budget is in.
    #[test]
    fn usage_says_out_replaces_the_old_bundle_and_the_megabyte() {
        assert!(USAGE.contains("--out replaces DIR/Emblem.app"), "{USAGE}");
        assert!(USAGE.contains("2^20"), "{USAGE}");
    }

    // ---- options -------------------------------------------------------------------------------

    fn args(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn options_parse() {
        let o = Options::parse(&[]).unwrap();
        assert_eq!(
            o,
            Options {
                identity: None,
                out: "dist".into(),
                smoke: false
            }
        );
        let o = Options::parse(&args(&[
            "--identity",
            "Emblem Local",
            "--out",
            "/tmp/x",
            "--smoke",
        ]))
        .unwrap();
        assert_eq!(
            o,
            Options {
                identity: Some("Emblem Local".to_owned()),
                out: "/tmp/x".into(),
                smoke: true
            }
        );
        for bad in [
            &["--identity"][..],
            &["--identity", ""],
            &["--out"],
            &["--out", ""],
            &["--world", "x"],
            &["dist"],
        ] {
            assert!(Options::parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    // ---- the bundle on disk --------------------------------------------------------------------

    #[test]
    fn assemble_writes_the_layout_and_the_same_plist_every_time() {
        let dir = TempDir::new("assemble");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("target/release")).unwrap();
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("target/release/emblem"), b"binary").unwrap();
        std::fs::write(root.join(ICON_REL), b"icns").unwrap();
        let app = dir.path().join("out/Emblem.app");

        assemble_from(&root.join("target"), &root, &app, BUNDLE_ID).unwrap();
        let plist_1 = std::fs::read(app.join("Contents/Info.plist")).unwrap();
        assert_eq!(
            std::fs::read(app.join("Contents/MacOS/emblem")).unwrap(),
            b"binary"
        );
        assert_eq!(
            std::fs::read(app.join("Contents/Resources/Emblem.icns")).unwrap(),
            b"icns"
        );
        assert_eq!(plist_1, info_plist(app_version(), BUNDLE_ID).into_bytes());

        // again, over the first: the same bytes
        assemble_from(&root.join("target"), &root, &app, BUNDLE_ID).unwrap();
        assert_eq!(
            std::fs::read(app.join("Contents/Info.plist")).unwrap(),
            plist_1
        );

        // no icon, no bundle: it says how to make one
        std::fs::remove_file(root.join(ICON_REL)).unwrap();
        let other = dir.path().join("other/Emblem.app");
        let err = assemble_from(&root.join("target"), &root, &other, BUNDLE_ID).unwrap_err();
        assert!(err.contains("cargo xtask icon"), "{err}");
    }

    /// Task 17 fix round 1 (m-9): the target folder is cargo's own answer (`cargo metadata
    /// --no-deps`'s `target_directory`, which follows `CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR`
    /// and any `build.target-dir`); a reply without it is no answer. And on this repo it is the
    /// folder cargo really uses.
    #[test]
    fn the_target_folder_is_cargo_metadatas() {
        let json = r#"{"packages":[],"target_directory":"/tmp/bt","workspace_root":"/r"}"#;
        assert_eq!(target_dir_of(json), Some(PathBuf::from("/tmp/bt")));
        for bad in [
            "",
            "{}",
            "[]",
            r#"{"target_directory":""}"#,
            r#"{"target_directory":1}"#,
        ] {
            assert_eq!(target_dir_of(bad), None, "{bad}");
        }
        // Live, on this repo: with neither variable set, `<root>/target`.
        let moved = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"]
            .iter()
            .any(|v| std::env::var_os(v).is_some());
        if !moved {
            let root = crate::repo_root();
            assert_eq!(target_dir(&root), root.join("target"));
        }
    }

    /// Task 10 M6 (Task 17): the binary comes from the folder cargo built into: `CARGO_TARGET_DIR`
    /// when it is set (relative to the repo when relative), else `<root>/target`. A stale
    /// `<root>/target/release/emblem` is not taken when cargo built elsewhere (the bench too: it
    /// assembles through `assemble_as`).
    #[test]
    fn the_binary_comes_from_the_folder_cargo_built_into() {
        let dir = TempDir::new("target-dir");
        let root = dir.path().join("repo");
        let elsewhere = dir.path().join("elsewhere");
        assert_eq!(target_dir_from(&root, None), root.join("target"));
        assert_eq!(target_dir_from(&root, Some("".into())), root.join("target"));
        assert_eq!(
            target_dir_from(&root, Some(elsewhere.clone().into())),
            elsewhere
        );
        assert_eq!(target_dir_from(&root, Some("t2".into())), root.join("t2"));
        for (folder, bytes) in [
            (root.join("target"), b"stale"),
            (elsewhere.clone(), b"fresh"),
        ] {
            std::fs::create_dir_all(folder.join("release")).unwrap();
            std::fs::write(folder.join("release").join(EXECUTABLE), bytes).unwrap();
        }
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join(ICON_REL), b"icns").unwrap();
        let app = dir.path().join("out/Emblem.app");
        assemble_from(
            &target_dir_from(&root, Some(elsewhere.into())),
            &root,
            &app,
            BUNDLE_ID,
        )
        .unwrap();
        assert_eq!(
            std::fs::read(app.join("Contents/MacOS/emblem")).unwrap(),
            b"fresh"
        );
    }
}
