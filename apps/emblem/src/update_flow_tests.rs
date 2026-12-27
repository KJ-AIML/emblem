//! The updater end to end, below the window: the real engine with updates on, the app's own
//! `AppWeb` and network bridge, a local `TcpListener` standing in for the feed host (the debug-only
//! loopback seam: a release build has none), a throwaway signing key made in memory (R3), and a real
//! `ditto` zip. The test plays what `Browser::settle` does: hand each owed update request to the
//! bridge and each answer back to the engine.
//!
//! - `good_update_staged` (the plan's): check, offer, install, staged on disk, then the next launch's
//!   swap over a fake `.app` tree: the new bundle is in place, the old one kept.
//! - a bad update is refused at each stage and leaves nothing (`bad_update_rejected`'s archive half);
//! - the memory a 48 MiB download peaks at is measured, and bounded, here (R1: never held whole);
//! - R6: with no feed nothing is asked of the network.
//!
//! Every server is on 127.0.0.1 and every folder a temp dir: no real profile, no real network, no
//! real bundle (R9).

#![cfg(debug_assertions)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::platform::sys::relaunch::{self, Applied, Install, RealOps};
use crate::platform::sys::staged;
use emblem_domain::BrowserState;
use emblem_domain::update::{
    OsVersion, Running, UpdateConfig, UpdateFailure, UpdateRuntime, to_hex,
};
use emblem_engine::{Call, Engine, Outcome, Registry, WebEvent, cmds};
use emblem_primitives::World;
use emblem_testkit::{FakeClock, FakeHost, FakeWeb, TestSigner};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::net::NetBridge;
use crate::updater::{self, Runtime};
use crate::wiring::AppWeb;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const PLIST_ID: &str = "app.emblem.Emblem";

fn plist(short: &str, build: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n\
\t<key>CFBundleIdentifier</key>\n\t<string>{PLIST_ID}</string>\n\
\t<key>CFBundleExecutable</key>\n\t<string>emblem</string>\n\
\t<key>CFBundleShortVersionString</key>\n\t<string>{short}</string>\n\
\t<key>CFBundleVersion</key>\n\t<string>{build}</string>\n</dict>\n</plist>\n"
    )
}

/// A pseudo-random block that does not compress (a real Mach-O packs about 3 to 1; this is the worst
/// case for a download's size).
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

/// Makes `<dir>/Emblem.zip` with `ditto`, as the runbook does, of a bundle whose plist says
/// `version`/`build` and whose `blob` is `blob_bytes` of noise (0: none).
fn make_zip(dir: &Path, version: &str, build: &str, blob_bytes: usize) -> Res<PathBuf> {
    let app = dir.join("src").join("Emblem.app");
    std::fs::create_dir_all(app.join("Contents/MacOS"))?;
    std::fs::create_dir_all(app.join("Contents/Resources"))?;
    std::fs::write(app.join("Contents/Info.plist"), plist(version, build))?;
    let exe = app.join("Contents/MacOS/emblem");
    std::fs::write(&exe, b"#!/bin/sh\nexit 0\n")?;
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755))?;
    std::fs::write(app.join("Contents/Resources/Emblem.icns"), b"icns")?;
    if blob_bytes > 0 {
        // Written in pieces: the test does not hold the archive in memory either.
        let mut blob = std::fs::File::create(app.join("Contents/Resources/blob.bin"))?;
        let mut left = blob_bytes;
        let mut seed = 1_u64;
        while left > 0 {
            let n = left.min(1 << 20);
            blob.write_all(&noise(seed, n))?;
            seed = seed.wrapping_add(1);
            left -= n;
        }
    }
    // Signed ad hoc, as `cargo xtask bundle` does without an identity: the stager and the swap both
    // run the real `codesign --verify --deep --strict` on what they unpack.
    let signed = std::process::Command::new("/usr/bin/codesign")
        .args(["--force", "--deep", "--sign", "-"])
        .arg(&app)
        .output()?;
    if !signed.status.success() {
        return Err(format!("codesign: {}", String::from_utf8_lossy(&signed.stderr)).into());
    }
    let zip = dir.join("Emblem.zip");
    let status = std::process::Command::new("/usr/bin/ditto")
        .args([
            "-c",
            "-k",
            "--keepParent",
            "--norsrc",
            "--noextattr",
            "--noqtn",
            "--noacl",
        ])
        .arg(&app)
        .arg(&zip)
        .status()?;
    if !status.success() {
        return Err("ditto failed".into());
    }
    Ok(zip)
}

/// What the fixture server answers: path -> a file on disk (streamed) or bytes.
#[derive(Clone)]
enum Body {
    Bytes(Vec<u8>),
    File(PathBuf),
    /// A `302 Found` to this `Location`.
    Redirect(String),
}

struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// A server on a new loopback port.
    fn start(routes: Vec<(String, Body)>) -> Res<Server> {
        Server::start_on(TcpListener::bind("127.0.0.1:0")?, routes)
    }

    /// A server on `listener`.
    fn start_on(listener: TcpListener, routes: Vec<(String, Body)>) -> Res<Server> {
        let port = listener.local_addr()?.port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let (routes, log) = (routes.clone(), Arc::clone(&log));
                std::thread::spawn(move || serve(stream, &routes, &log));
            }
        });
        Ok(Server { port, seen })
    }

    fn requests(&self) -> Vec<String> {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

fn serve(mut stream: TcpStream, routes: &[(String, Body)], log: &Mutex<Vec<String>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
    if let Ok(mut log) = log.lock() {
        log.push(path.clone());
    }
    let Some((_, body)) = routes.iter().find(|(p, _)| *p == path) else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    match body {
        Body::Redirect(location) => {
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: {location}\r\nSet-Cookie: gh=secret\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                )
                .as_bytes(),
            );
        }
        Body::Bytes(bytes) => {
            let _ = stream.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    bytes.len()
                )
                .as_bytes(),
            );
            let _ = stream.write_all(bytes);
        }
        Body::File(file) => {
            let Ok(mut f) = std::fs::File::open(file) else {
                return;
            };
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            let _ = stream.write_all(
                format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {len}\r\n\r\n")
                    .as_bytes(),
            );
            // Streamed: the server does not hold the archive either.
            let _ = std::io::copy(&mut f, &mut stream);
        }
    }
}

/// A signed release served on loopback: the feed, its signature, the archive and its signature.
struct Release {
    signer: TestSigner,
    server: Server,
    _dir: tempfile::TempDir,
}

impl Release {
    /// Serves `zip` as build `build` (named `version`); `tweak` changes the feed before it is
    /// signed, `archive_signer` signs the archive with another key when given.
    fn serve(
        zip: &Path,
        version: &str,
        build: u64,
        tweak: impl FnOnce(&mut Value),
        archive_signer: Option<&TestSigner>,
        dir: tempfile::TempDir,
    ) -> Res<Release> {
        let signer = TestSigner::generate()?;
        // Streamed: hashed and signed from the file, never read whole.
        let mut hasher = Sha256::new();
        let mut file = std::fs::File::open(zip)?;
        let mut chunk = vec![0_u8; 64 * 1024];
        loop {
            let n = file.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            hasher.update(chunk.get(..n).unwrap_or_default());
        }
        let sha = to_hex(&hasher.finalize());
        let zip_sig = archive_signer
            .unwrap_or(&signer)
            .sign_reader(std::fs::File::open(zip)?)?;
        // The feed names the port it is served on, so bind first.
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let mut feed = json!({
            "version": version,
            "build": build,
            "url": format!("http://127.0.0.1:{port}/Emblem-{version}.zip"),
            "sha256": sha,
            "min_os": "14.0",
            "notes": "Fixes things.",
        });
        tweak(&mut feed);
        let feed_text = feed.to_string();
        let feed_sig = signer.sign(feed_text.as_bytes())?;
        let server = Server::start_on(
            listener,
            vec![
                (
                    "/appcast.json".to_owned(),
                    Body::Bytes(feed_text.into_bytes()),
                ),
                (
                    "/appcast.json.minisig".to_owned(),
                    Body::Bytes(feed_sig.into_bytes()),
                ),
                (
                    format!("/Emblem-{version}.zip"),
                    Body::File(zip.to_path_buf()),
                ),
                (
                    format!("/Emblem-{version}.zip.minisig"),
                    Body::Bytes(zip_sig.into_bytes()),
                ),
            ],
        )?;
        Ok(Release {
            signer,
            server,
            _dir: dir,
        })
    }

    fn feed_url(&self) -> String {
        format!("http://127.0.0.1:{}/appcast.json", self.server.port)
    }
}

/// The engine, the app's own `AppWeb` and network bridge, and the places a test looks.
struct Rig {
    engine: Engine,
    web: AppWeb<FakeWeb>,
    host: FakeHost,
    net: NetBridge,
    events: Receiver<WebEvent>,
    /// The world's profile folder (a temp dir; `_keep` holds it when the rig made it).
    profile: PathBuf,
    _keep: Option<tempfile::TempDir>,
    config: UpdateConfig,
    running: Running,
}

impl Rig {
    /// A test world running build 1000 with the update feed `feed_url` and `key`: what
    /// `updater::plan` makes of `--update-feed` and `--update-key`.
    fn new(feed_url: &str, key: &str, auto_update: bool) -> Res<Rig> {
        let keep = tempfile::tempdir()?;
        let profile = keep.path().to_path_buf();
        Rig::in_profile(feed_url, key, auto_update, profile, Some(keep))
    }

    /// The same, staging under the profile folder `profile` (a temp dir the caller keeps).
    fn in_profile(
        feed_url: &str,
        key: &str,
        auto_update: bool,
        profile: PathBuf,
        keep: Option<tempfile::TempDir>,
    ) -> Res<Rig> {
        Rig::build(feed_url, key, auto_update, profile, keep, true)
    }

    /// The same, for a copy where `can_apply` says whether an update could ever be swapped in
    /// (`updater::can_apply_here`).
    fn where_apply_is(feed_url: &str, key: &str, auto_update: bool, can_apply: bool) -> Res<Rig> {
        let keep = tempfile::tempdir()?;
        let profile = keep.path().to_path_buf();
        Rig::build(feed_url, key, auto_update, profile, Some(keep), can_apply)
    }

    fn build(
        feed_url: &str,
        key: &str,
        auto_update: bool,
        profile: PathBuf,
        keep: Option<tempfile::TempDir>,
        can_apply: bool,
    ) -> Res<Rig> {
        let injection = crate::world_args::UpdateInjection {
            feed: feed_url.to_owned(),
            key: key.to_owned(),
            build: 1_000,
            version: "0.1.0".to_owned(),
        };
        let world = World::parse("t15")?;
        let setup = updater::plan(&updater::Inputs {
            world: &world,
            feed: "",
            key: "",
            bundle: None,
            injected: Some(&injection),
            os: OsVersion {
                major: 15,
                minor: 2,
                patch: 0,
            },
            fallback_version: "0.1.0",
            can_apply,
        });
        let config = setup.config.clone().ok_or("the feed was not accepted")?;
        let runtime = Arc::new(Runtime::new(
            config.clone(),
            setup.running.clone(),
            staged::updates_dir(&profile),
        ));
        let (tx, events) = channel();
        let net = NetBridge::spawn("Mozilla/5.0 test".to_owned(), move |e| {
            let _ = tx.send(e);
        })
        .with_updates(Some(runtime));
        let state = BrowserState {
            world_is_test: true,
            settings: emblem_blueprint::Settings {
                flags: emblem_blueprint::Flags {
                    auto_update,
                    ..emblem_blueprint::Flags::default()
                },
                ..emblem_blueprint::Settings::default()
            },
            update: UpdateRuntime {
                running: setup.running.clone(),
                config: setup.config,
                apply_here: setup.apply_here,
                ..UpdateRuntime::default()
            },
            ..BrowserState::default()
        };
        Ok(Rig {
            engine: Engine::new(
                Registry::build(cmds::all())?,
                state,
                Arc::new(FakeClock::new(1_000)),
            ),
            web: AppWeb::new(FakeWeb::new()),
            host: FakeHost::new(),
            net,
            events,
            profile,
            _keep: keep,
            config,
            running: setup.running,
        })
    }

    fn word(&self) -> &'static str {
        self.engine.snapshot().update.state.word()
    }

    /// `Browser::settle`: every update request the last call left goes to the bridge.
    fn settle(&mut self) {
        for request in self.web.take_owed().updates {
            self.net.update(request);
        }
    }

    /// Runs a UI command that is `Pending`, hands its requests to the bridge, and waits for the
    /// bridge's answer and gives it to the engine; the answer the host got.
    fn press(&mut self, id: &str) -> Res<Result<Value, emblem_engine::EngineError>> {
        let reply =
            match self
                .engine
                .execute(id, json!({}), Call::ui(), &mut self.web, &mut self.host)?
            {
                Outcome::Pending(reply) => reply,
                Outcome::Ready(v) => return Err(format!("{id}: Ready({v})").into()),
            };
        self.settle();
        self.pump()?;
        Ok(self
            .host
            .replies
            .iter()
            .find(|(r, _)| *r == reply)
            .map(|(_, v)| v.clone())
            .ok_or("no answer for the press")?)
    }

    /// Waits for the next bridge answer and gives it to the engine (and then lets what that asked
    /// for, such as an automatic download, go out, and waits for those answers too).
    fn pump(&mut self) -> Res<()> {
        let event = self.events.recv_timeout(Duration::from_secs(60))?;
        self.engine
            .on_web_event(event, &mut self.web, &mut self.host)?;
        self.settle();
        Ok(())
    }

    fn updates_dir(&self) -> PathBuf {
        staged::updates_dir(&self.profile)
    }
}

#[test]
fn good_update_staged() -> Res<()> {
    let work = tempfile::tempdir()?;
    let zip = make_zip(work.path(), "0.1.1", "0.1.1", 0)?;
    let release = Release::serve(&zip, "0.1.1", 1_001, |_| {}, None, work)?;
    let mut rig = Rig::new(&release.feed_url(), release.signer.public_key(), false)?;
    // Check: the signed feed is fetched (the feed and its signature, nothing else), and it is an
    // offer.
    let answer = rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
    assert_eq!(answer["state"], json!("offer"));
    assert_eq!(answer["version"], json!("0.1.1"));
    assert_eq!(
        release.server.requests(),
        ["/appcast.json", "/appcast.json.minisig"]
    );
    // Install: the archive and its signature are fetched, the archive lands on disk, and the build
    // is staged.
    let answer = rig.press("update.install")?.map_err(|e| e.to_string())?;
    assert_eq!(answer["state"], json!("staged"));
    assert_eq!(rig.word(), "staged");
    let dir = rig.updates_dir().join("1001");
    let mut names: Vec<String> = std::fs::read_dir(&dir)?
        .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect::<Result<_, _>>()?;
    names.sort();
    assert_eq!(
        names,
        [
            "Emblem.zip",
            "Emblem.zip.minisig",
            "appcast.json",
            "appcast.json.minisig"
        ]
    );
    assert_eq!(std::fs::metadata(&dir)?.permissions().mode() & 0o777, 0o700);
    // Everything it asked for was this host's own, on this one port, and nothing more.
    let seen = release.server.requests();
    assert_eq!(
        seen,
        [
            "/appcast.json",
            "/appcast.json.minisig",
            "/Emblem-0.1.1.zip.minisig",
            "/Emblem-0.1.1.zip"
        ]
    );
    // The next launch swaps it in: a fake `Emblem.app` of build 1000 in a folder we can write.
    let apps = tempfile::tempdir()?;
    let target = apps.path().join("Emblem.app");
    std::fs::create_dir_all(target.join("Contents/MacOS"))?;
    std::fs::write(target.join("Contents/Info.plist"), plist("0.1.0", "0.1.0"))?;
    std::fs::write(target.join("Contents/MacOS/emblem"), b"OLD")?;
    let install = Install {
        target: &target,
        updates: &rig.updates_dir(),
        trust: rig.config.trust(),
        running: &rig.running,
    };
    assert_eq!(
        relaunch::apply_staged(&install, &RealOps),
        Applied::Installed { build: 1_001 }
    );
    assert_eq!(
        std::fs::read(target.join("Contents/MacOS/emblem"))?,
        b"#!/bin/sh\nexit 0\n"
    );
    assert_eq!(
        std::fs::read(
            apps.path()
                .join("Emblem.app.previous/Contents/MacOS/emblem")
        )?,
        b"OLD"
    );
    assert!(!dir.exists());
    Ok(())
}

/// The archive half of the plan's `bad_update_rejected`: a bad hash, a signature that is not ours,
/// a bundle that is not the feed's entry, and an archive that is not safe, each refused after the
/// download and leaving nothing in `Updates/`; and the app keeps working (a new check works).
#[test]
fn bad_update_rejected() -> Res<()> {
    type Tweak = Box<dyn Fn(&mut Value)>;
    // (name, bundle build in the plist, feed tweak, archive signed by another key?, want)
    let rows: Vec<(&str, &str, Tweak, bool, UpdateFailure)> = vec![
        (
            "a bad hash",
            "0.1.1",
            Box::new(|f| f["sha256"] = json!("00".repeat(32))),
            false,
            UpdateFailure::BadHash,
        ),
        (
            "an archive signed by another key",
            "0.1.1",
            Box::new(|_| {}),
            true,
            UpdateFailure::BadSignature,
        ),
        (
            "a bundle that is not the feed's build",
            "0.1.9",
            Box::new(|_| {}),
            false,
            UpdateFailure::Mismatch,
        ),
    ];
    for (name, bundle_build, tweak, other_key, want) in rows {
        let work = tempfile::tempdir()?;
        let zip = make_zip(work.path(), "0.1.1", bundle_build, 0)?;
        let alien = TestSigner::generate()?;
        let release = Release::serve(
            &zip,
            "0.1.1",
            1_001,
            |f| tweak(f),
            other_key.then_some(&alien),
            work,
        )?;
        let mut rig = Rig::new(&release.feed_url(), release.signer.public_key(), false)?;
        rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
        let answer = rig.press("update.install")?;
        match answer {
            Err(e) => assert_eq!(e.message, want.sentence(), "{name}"),
            Ok(v) => return Err(format!("{name}: accepted {v}").into()),
        }
        assert_eq!(rig.word(), "failed", "{name}");
        assert!(
            !rig.updates_dir().join("1001").exists(),
            "{name}: a refused build was left staged"
        );
        // The app keeps working: another check is allowed.
        assert!(rig.press("update.checkNow")?.is_ok(), "{name}");
    }
    Ok(())
}

#[test]
fn a_feed_that_is_not_signed_by_our_key_is_never_an_offer_and_no_archive_is_asked_for() -> Res<()> {
    let work = tempfile::tempdir()?;
    let zip = make_zip(work.path(), "0.1.1", "0.1.1", 0)?;
    let release = Release::serve(&zip, "0.1.1", 1_001, |_| {}, None, work)?;
    // The app trusts another key.
    let other = TestSigner::generate()?;
    let mut rig = Rig::new(&release.feed_url(), other.public_key(), true)?;
    let answer = rig.press("update.checkNow")?;
    assert!(matches!(&answer, Err(e) if e.message == UpdateFailure::BadSignature.sentence()));
    assert_eq!(rig.word(), "failed");
    // Even with auto_update on, nothing else was requested.
    assert_eq!(
        release.server.requests(),
        ["/appcast.json", "/appcast.json.minisig"]
    );
    Ok(())
}

/// The SHA-256 of a file, streamed.
fn sha_of_file(path: &Path) -> Res<String> {
    let mut hasher = Sha256::new();
    let mut file = std::fs::File::open(path)?;
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hasher.update(chunk.get(..n).unwrap_or_default());
    }
    Ok(to_hex(&hasher.finalize()))
}

/// A release laid out the way GitHub Releases serves it (ADR-008), on loopback: the feed host is
/// `127.0.0.1` and `localhost` stands in for the CDN (`updater::TEST_ASSET_HOSTS`). The feed is at
/// `releases/latest/download/appcast.json`, which redirects to `releases/download/v<version>/…` on
/// the same host; the feed names the zip there, and each asset there redirects to the "CDN" with a
/// signed query. The feed is signed over `signed_zip`; the CDN serves `served_zip`.
fn github_release(
    signed_zip: &Path,
    served_zip: &Path,
    version: &str,
    build: u64,
) -> Res<(TestSigner, Server, String)> {
    let signer = TestSigner::generate()?;
    let zip_sig = signer.sign_reader(std::fs::File::open(signed_zip)?)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let tag = format!("/releases/download/v{version}");
    let zip_name = format!("Emblem-{version}.zip");
    let feed = json!({
        "version": version,
        "build": build,
        "url": format!("http://127.0.0.1:{port}{tag}/{zip_name}"),
        "sha256": sha_of_file(signed_zip)?,
        "min_os": "14.0",
    })
    .to_string();
    let feed_sig = signer.sign(feed.as_bytes())?;
    let cdn = |name: &str| format!("http://localhost:{port}/cdn/{name}?sig=abc&se=1");
    let mut routes = Vec::new();
    for name in ["appcast.json", "appcast.json.minisig"] {
        routes.push((
            format!("/releases/latest/download/{name}"),
            Body::Redirect(format!("{tag}/{name}")),
        ));
    }
    for name in [
        "appcast.json".to_owned(),
        "appcast.json.minisig".to_owned(),
        zip_name.clone(),
        format!("{zip_name}.minisig"),
    ] {
        routes.push((format!("{tag}/{name}"), Body::Redirect(cdn(&name))));
    }
    let cdn_path = |name: &str| format!("/cdn/{name}?sig=abc&se=1");
    routes.push((cdn_path("appcast.json"), Body::Bytes(feed.into_bytes())));
    routes.push((
        cdn_path("appcast.json.minisig"),
        Body::Bytes(feed_sig.into_bytes()),
    ));
    routes.push((cdn_path(&zip_name), Body::File(served_zip.to_path_buf())));
    routes.push((
        cdn_path(&format!("{zip_name}.minisig")),
        Body::Bytes(zip_sig.into_bytes()),
    ));
    let server = Server::start_on(listener, routes)?;
    let feed_url = format!("http://127.0.0.1:{port}/releases/latest/download/appcast.json");
    Ok((signer, server, feed_url))
}

/// ADR-008 through the real engine and the app's bridge: a GitHub-shaped release (every file one
/// or two redirects away, the last on the CDN's stand-in) is checked, offered, downloaded and
/// staged, and every file was verified as before (the feed's signature, the zip's SHA-256 in the
/// signed feed and its own signature).
#[test]
fn a_release_served_through_githubs_redirects_is_staged() -> Res<()> {
    let work = tempfile::tempdir()?;
    let zip = make_zip(work.path(), "0.1.1", "0.1.1", 0)?;
    let (signer, server, feed_url) = github_release(&zip, &zip, "0.1.1", 1_001)?;
    let mut rig = Rig::new(&feed_url, signer.public_key(), false)?;
    let answer = rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
    assert_eq!(answer["state"], json!("offer"), "{answer}");
    let answer = rig.press("update.install")?.map_err(|e| e.to_string())?;
    assert_eq!(answer["state"], json!("staged"), "{answer}");
    assert!(rig.updates_dir().join("1001/Emblem.zip").is_file());
    let seen = server.requests();
    assert_eq!(
        seen,
        [
            "/releases/latest/download/appcast.json",
            "/releases/download/v0.1.1/appcast.json",
            "/cdn/appcast.json?sig=abc&se=1",
            "/releases/latest/download/appcast.json.minisig",
            "/releases/download/v0.1.1/appcast.json.minisig",
            "/cdn/appcast.json.minisig?sig=abc&se=1",
            "/releases/download/v0.1.1/Emblem-0.1.1.zip.minisig",
            "/cdn/Emblem-0.1.1.zip.minisig?sig=abc&se=1",
            "/releases/download/v0.1.1/Emblem-0.1.1.zip",
            "/cdn/Emblem-0.1.1.zip?sig=abc&se=1",
        ]
    );
    Ok(())
}

/// ADR-008: following the redirect changes nothing about what is trusted. The CDN serves another
/// zip than the one the signed feed names (a real, well-formed one, of the same version): its
/// SHA-256 is not the feed's, so it is refused and nothing is left staged.
#[test]
fn a_zip_from_the_cdn_that_is_not_the_feeds_is_refused_after_the_redirect() -> Res<()> {
    let work = tempfile::tempdir()?;
    let signed = make_zip(work.path(), "0.1.1", "0.1.1", 0)?;
    let other_dir = tempfile::tempdir()?;
    let served = make_zip(other_dir.path(), "0.1.1", "0.1.1", 4_096)?;
    assert_ne!(sha_of_file(&signed)?, sha_of_file(&served)?);
    let (signer, server, feed_url) = github_release(&signed, &served, "0.1.1", 1_001)?;
    let mut rig = Rig::new(&feed_url, signer.public_key(), false)?;
    rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
    let answer = rig.press("update.install")?;
    match answer {
        Err(e) => assert_eq!(e.message, UpdateFailure::BadHash.sentence()),
        Ok(v) => return Err(format!("a zip that is not the feed's was accepted: {v}").into()),
    }
    assert!(!rig.updates_dir().join("1001").exists());
    // The download did go through the redirect: the refusal is the hash's, not the network's.
    assert!(
        server
            .requests()
            .iter()
            .any(|p| p == "/cdn/Emblem-0.1.1.zip?sig=abc&se=1")
    );
    Ok(())
}

#[test]
fn a_feed_on_another_host_is_refused_by_the_network_layer_before_any_connection() -> Res<()> {
    // The feed says the archive is somewhere else; `update::check` refuses it (WrongHost), and a
    // request for it would be refused by `emblem-net` (R2) anyway.
    let work = tempfile::tempdir()?;
    let zip = make_zip(work.path(), "0.1.1", "0.1.1", 0)?;
    let release = Release::serve(
        &zip,
        "0.1.1",
        1_001,
        |f| f["url"] = json!("http://localhost:9/Emblem.zip"),
        None,
        work,
    )?;
    let mut rig = Rig::new(&release.feed_url(), release.signer.public_key(), true)?;
    let answer = rig.press("update.checkNow")?;
    assert!(matches!(&answer, Err(e) if e.message == UpdateFailure::WrongHost.sentence()));
    assert_eq!(release.server.requests().len(), 2);
    Ok(())
}

#[test]
fn auto_update_downloads_and_stages_with_no_click() -> Res<()> {
    let work = tempfile::tempdir()?;
    let zip = make_zip(work.path(), "0.1.1", "0.1.1", 0)?;
    let release = Release::serve(&zip, "0.1.1", 1_001, |_| {}, None, work)?;
    let mut rig = Rig::new(&release.feed_url(), release.signer.public_key(), true)?;
    // Check now with the switch on: the offer is staged without an Install click.
    let answer = rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
    assert_eq!(answer["state"], json!("downloading"));
    rig.pump()?; // the automatic download's answer
    assert_eq!(rig.word(), "staged");
    assert!(rig.updates_dir().join("1001/Emblem.zip").is_file());
    Ok(())
}

/// Puts a folder's mode back when dropped, so a test that makes one read-only leaves it removable.
struct Restore(PathBuf);

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// The reviewer's N1, through the real decision: an installed app whose folder takes new folders but
/// whose bundle the person cannot write (another administrator put it in `/Applications`) cannot be
/// swapped, so the offer is shown and nothing is downloaded, with `auto_update` on or off, an install
/// is refused with the fixed sentence, and Settings says so and has no Install button. Before the
/// fix `can_apply_here` said yes and the person was offered an update that could never apply.
#[test]
fn a_bundle_the_person_cannot_write_gets_the_offer_but_no_download_and_no_install() -> Res<()> {
    let apps = tempfile::tempdir()?;
    let bundle = apps.path().join("Emblem.app");
    let exe = bundle.join("Contents/MacOS/emblem");
    std::fs::create_dir_all(exe.parent().ok_or("no parent")?)?;
    std::fs::set_permissions(&bundle, std::fs::Permissions::from_mode(0o555))?;
    let _restore = Restore(bundle);
    let can_apply = updater::can_apply_here(&World::Real, Some(&exe));
    assert!(!can_apply, "the decision says this copy can update itself");

    for auto_update in [true, false] {
        let work = tempfile::tempdir()?;
        let zip = make_zip(work.path(), "0.1.1", "0.1.1", 0)?;
        let release = Release::serve(&zip, "0.1.1", 1_001, |_| {}, None, work)?;
        let mut rig = Rig::where_apply_is(
            &release.feed_url(),
            release.signer.public_key(),
            auto_update,
            can_apply,
        )?;
        // The check works and the offer is there.
        let answer = rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
        assert_eq!(answer["state"], json!("offer"), "auto_update {auto_update}");
        assert_eq!(answer["canInstall"], json!(false));
        // Settings: the plain line, no Install button, Check now still works.
        let view = crate::ui::pages::settings::updates_view(&rig.engine.snapshot().update);
        assert_eq!(
            view.cannot_apply.as_deref(),
            Some(emblem_domain::update::NOT_WRITABLE_SENTENCE)
        );
        assert!(!view.install && view.can_check);
        // An install is refused with that sentence, and nothing but the feed was fetched.
        let refused = rig.engine.execute(
            "update.install",
            json!({}),
            Call::ui(),
            &mut rig.web,
            &mut rig.host,
        );
        assert!(
            matches!(&refused, Err(e) if e.message == UpdateFailure::NotWritable.sentence()),
            "{refused:?}"
        );
        assert_eq!(
            release.server.requests(),
            ["/appcast.json", "/appcast.json.minisig"],
            "auto_update {auto_update}: something beyond the feed was asked for"
        );
        assert!(!rig.updates_dir().join("1001").exists());
    }
    Ok(())
}

/// A stage that runs past its own budget stops, reports a timeout and leaves nothing: it does not
/// finish staging after the engine has given up on it.
#[test]
fn a_stage_past_its_budget_reports_a_timeout_and_leaves_nothing() -> Res<()> {
    let work = tempfile::tempdir()?;
    let zip = make_zip(work.path(), "0.1.1", "0.1.1", 0)?;
    let release = Release::serve(&zip, "0.1.1", 1_001, |_| {}, None, work)?;
    let mut rig = Rig::new(&release.feed_url(), release.signer.public_key(), false)?;
    rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
    let emblem_domain::update::UpdateState::Offer(offer) =
        rig.engine.snapshot().update.state.clone()
    else {
        return Err("no offer".into());
    };
    let runtime = Runtime::new(rig.config.clone(), rig.running.clone(), rig.updates_dir());
    let worker = emblem_net::NetWorker::spawn("ua".to_owned(), |_| {});
    let (tx, rx) = channel();
    worker.run(move |fetcher| {
        let _ = tx.send(updater::stage_within(
            fetcher,
            &runtime,
            &offer,
            false,
            Duration::ZERO,
        ));
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(60))?,
        Err(UpdateFailure::Timeout)
    );
    assert!(
        !rig.updates_dir().join("1001").exists(),
        "a half-done stage was left"
    );
    Ok(())
}

#[test]
fn no_feed_means_no_requests_to_the_network() -> Res<()> {
    // The bridge with no updater configured answers an update request at once and opens no
    // connection; a server that counts connections stays at zero.
    let server = Server::start(Vec::new())?;
    let (tx, events) = channel();
    let mut net = NetBridge::spawn("ua".to_owned(), move |e| {
        let _ = tx.send(e);
    })
    .with_updates(None);
    net.update(crate::wiring::UpdateRequest::Feed {
        reply: emblem_primitives::ReplyId(5),
        url: emblem_primitives::SiteUrl::parse(&format!(
            "http://127.0.0.1:{}/appcast.json",
            server.port
        ))?,
        sig_url: emblem_primitives::SiteUrl::parse(&format!(
            "http://127.0.0.1:{}/appcast.json.minisig",
            server.port
        ))?,
    });
    assert_eq!(
        events.recv_timeout(Duration::from_secs(5))?,
        WebEvent::UpdateFailed {
            reply: emblem_primitives::ReplyId(5),
            why: UpdateFailure::Off
        }
    );
    assert!(server.requests().is_empty());
    // And a build with no feed in it (its own empty strings, never the blueprint's, which the owner
    // fills): no config, so `update.start` schedules nothing and a press is refused, so the bridge is
    // never asked (R6).
    let setup = updater::plan(&updater::Inputs {
        world: &World::Real,
        feed: "",
        key: "",
        bundle: Some(("0.1.0".to_owned(), 1_000)),
        injected: None,
        os: OsVersion {
            major: 15,
            minor: 2,
            patch: 0,
        },
        fallback_version: "0.1.0",
        can_apply: true,
    });
    assert!(setup.config.is_none());
    Ok(())
}

/// The memory of a download, measured (R1: the archive is never held whole in memory): a 48 MiB
/// archive of noise goes through check, download, verification, the dry-run unpack and staging while
/// this process's footprint is sampled every few milliseconds. Held whole it would add 48 MiB
/// at least (the hash, the signature and the unpack each read it again in 16 to 64 KiB pieces).
#[test]
fn a_big_download_never_holds_the_archive_in_memory() -> Res<()> {
    const MIB: u64 = 1024 * 1024;
    let work = tempfile::tempdir()?;
    let zip = make_zip(work.path(), "0.1.1", "0.1.1", 48 * 1024 * 1024)?;
    let size = std::fs::metadata(&zip)?.len();
    assert!(
        size > 47 * MIB,
        "{size} bytes: the archive must be big for this test"
    );
    let release = Release::serve(&zip, "0.1.1", 1_001, |_| {}, None, work)?;
    let mut rig = Rig::new(&release.feed_url(), release.signer.public_key(), false)?;
    rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
    let pid = i32::try_from(std::process::id())?;
    let baseline = crate::platform::sys::proc::footprint_bytes(pid)?;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let peak = Arc::new(std::sync::atomic::AtomicU64::new(baseline));
    let sampler = {
        let (stop, peak) = (Arc::clone(&stop), Arc::clone(&peak));
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok(now) = crate::platform::sys::proc::footprint_bytes(pid) {
                    peak.fetch_max(now, std::sync::atomic::Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        })
    };
    let started = std::time::Instant::now();
    let answer = rig.press("update.install")?;
    let took = started.elapsed();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    sampler.join().map_err(|_| "the sampler panicked")?;
    answer.map_err(|e| e.to_string())?;
    assert_eq!(rig.word(), "staged");
    let growth = peak
        .load(std::sync::atomic::Ordering::Relaxed)
        .saturating_sub(baseline);
    let kib = 1024;
    eprintln!(
        "memory: a {} MiB archive staged in {took:?}; the process footprint peaked {} KiB above its \
         start ({} KiB at start)",
        size / MIB,
        growth / kib,
        baseline / kib
    );
    assert!(
        growth < 24 * MIB,
        "the footprint grew {} MiB while staging a {} MiB archive",
        growth / MIB,
        size / MIB
    );
    // The swap of the same archive, measured the same way: the next launch verifies it again,
    // unpacks it next to a fake app and exchanges them (the unpacking is 48 MiB of files on disk;
    // none of it is held in memory).
    let apps = tempfile::tempdir()?;
    let target = apps.path().join("Emblem.app");
    std::fs::create_dir_all(target.join("Contents/MacOS"))?;
    std::fs::write(target.join("Contents/Info.plist"), plist("0.1.0", "0.1.0"))?;
    std::fs::write(target.join("Contents/MacOS/emblem"), b"OLD")?;
    let before = crate::platform::sys::proc::footprint_bytes(pid)?;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let peak = Arc::new(std::sync::atomic::AtomicU64::new(before));
    let sampler = {
        let (stop, peak) = (Arc::clone(&stop), Arc::clone(&peak));
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok(now) = crate::platform::sys::proc::footprint_bytes(pid) {
                    peak.fetch_max(now, std::sync::atomic::Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        })
    };
    let started = std::time::Instant::now();
    let install = Install {
        target: &target,
        updates: &rig.updates_dir(),
        trust: rig.config.trust(),
        running: &rig.running,
    };
    let applied = relaunch::apply_staged(&install, &RealOps);
    let took = started.elapsed();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    sampler.join().map_err(|_| "the sampler panicked")?;
    assert_eq!(applied, Applied::Installed { build: 1_001 });
    let growth = peak
        .load(std::sync::atomic::Ordering::Relaxed)
        .saturating_sub(before);
    eprintln!(
        "memory: the swap of that archive (verify, unpack 48 MiB, code signature, exchange) took \
         {took:?}; the process footprint peaked {} KiB above its start",
        growth / kib
    );
    assert!(
        growth < 24 * MIB,
        "the footprint grew {} MiB while swapping in a {} MiB archive",
        growth / MIB,
        size / MIB
    );
    Ok(())
}

/// Does `line` (one line of a tracked file) hold a line of a minisign secret key file, **anywhere in
/// it** (a key pasted into a string, after other text, in a JSON value)? Two shapes, by data: the
/// key line itself, which starts with the base64 of the algorithm ids of a secret key (`key_line_starts`:
/// an encrypted key and an unencrypted one), so a key pasted without its comment is found too; and
/// the comment line of a secret key file, which says "secret key" after its "untrusted comment" marker
/// (a signature's comment says "signature from ... secret key", which is public).
fn is_secret_key_line(line: &str) -> bool {
    key_line_starts()
        .iter()
        .any(|start| line.contains(start.as_str()))
        || line
            .split_once("untrusted comment:")
            .is_some_and(|(_, rest)| {
                rest.contains("secret key") && !rest.contains("signature from")
            })
}

/// The two key-line starts, each written in two halves so that this file does not hold what its own
/// scan looks for.
fn key_line_starts() -> [String; 2] {
    [["RWRT", "Y0Iy"].concat(), ["RWQA", "AEIy"].concat()]
}

/// The scan's matcher finds what it must and nothing that is public: a positive control (a fresh
/// throwaway key's file text, made in memory, never written or printed) and the public lines the repo
/// does hold.
#[test]
fn the_secret_key_scan_finds_a_key_by_its_comment_or_by_its_key_line() {
    let key_file = emblem_testkit::secret_key_file_text_for_scan_control().unwrap();
    let lines: Vec<&str> = key_file.lines().collect();
    assert!(
        is_secret_key_line(lines[0]),
        "the comment line is not found"
    );
    assert!(
        is_secret_key_line(lines[1]),
        "a key line pasted without its comment is not found"
    );
    // The encrypted form's key line (the algorithm ids of `minisign -G` with a password).
    let [encrypted, unencrypted] = key_line_starts();
    assert!(is_secret_key_line(&format!("{encrypted}aBcDeFg")));
    assert!(is_secret_key_line(&format!("{unencrypted}aBcDeFg")));
    // The reviewer's N5: a key pasted anywhere in a line is found, not only one that starts it.
    for pasted in [
        format!("const K: &str = \"{}\";", lines[1]),
        format!("key = {} # from the old laptop", lines[1]),
        format!("{{\"secret\": \"{}\\n{}\"}}", lines[0], lines[1]),
        format!("export KEY='{encrypted}aBcDeFg'"),
        format!("see {}", lines[0]),
    ] {
        assert!(is_secret_key_line(&pasted), "{pasted}");
    }
    // Public things are not secrets: a public key, a signature and its comment lines.
    for public in [
        "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3",
        "untrusted comment: minisign public key E7620F1842B4E81F",
        "untrusted comment: signature from minisign secret key",
        "untrusted comment: signature from rsign secret key",
        "RUQf6LRCGA9i559r3g7V1qNyJDApGip8MfqcadIgT9CuhV3EMhHoN1mGTkUidF/z7SrlQgXdy8ofjb7bNJJylDOocrCo8KLzZwo=",
        "",
    ] {
        assert!(!is_secret_key_line(public), "{public}");
    }
}

/// A scan test for R3: no tracked file holds a minisign secret key (`is_secret_key_line`). The
/// signing tests make their keys in memory. Looks at the repository's tracked files (`git ls-files`):
/// it fails if they cannot be listed, so it cannot pass by looking at nothing.
#[test]
fn no_tracked_file_holds_a_secret_key() -> Res<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let listing = std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["ls-files", "-z"])
        .output()?;
    assert!(
        listing.status.success(),
        "`git ls-files` failed: this test needs the checkout"
    );
    let mut scanned = 0_u32;
    for name in listing.stdout.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let Ok(name) = std::str::from_utf8(name) else {
            continue;
        };
        let path = root.join(name);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        scanned += 1;
        for (n, line) in text.lines().enumerate() {
            assert!(
                !is_secret_key_line(line),
                "{name}:{} is a secret key marker",
                n + 1
            );
        }
    }
    assert!(scanned > 100, "only {scanned} files scanned");
    Ok(())
}

// ---- the swap at launch, with the profile's lock (the reviewer's I1) ---------------------------

/// A fake install in a temp home: the real world's profile folder with build 1001 staged by the real
/// engine and bridge, an old `Emblem.app` (build 1000, a script of a few bytes) in an `Applications`
/// folder, and what a launch needs to decide.
struct Launching {
    home: tempfile::TempDir,
    exe: PathBuf,
    target: PathBuf,
    profile: PathBuf,
    rig: Rig,
    _release: Release,
}

fn launching() -> Res<Launching> {
    let work = tempfile::tempdir()?;
    let zip = make_zip(work.path(), "0.1.1", "0.1.1", 0)?;
    let release = Release::serve(&zip, "0.1.1", 1_001, |_| {}, None, work)?;
    let home = tempfile::tempdir()?;
    let profile = emblem_store::profile_dir(home.path(), &World::Real);
    std::fs::create_dir_all(&profile)?;
    let mut rig = Rig::in_profile(
        &release.feed_url(),
        release.signer.public_key(),
        false,
        profile.clone(),
        None,
    )?;
    rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
    rig.press("update.install")?.map_err(|e| e.to_string())?;
    let target = home.path().join("Applications/Emblem.app");
    std::fs::create_dir_all(target.join("Contents/MacOS"))?;
    std::fs::write(target.join("Contents/Info.plist"), plist("0.1.0", "0.1.0"))?;
    let exe = target.join("Contents/MacOS/emblem");
    std::fs::write(&exe, b"OLD")?;
    Ok(Launching {
        home,
        exe,
        target,
        profile,
        rig,
        _release: release,
    })
}

impl Launching {
    fn launch(&self, open: &dyn Fn(&Path) -> std::io::Result<()>) -> updater::Launch {
        updater::launch_update(
            &World::Real,
            Some(&self.exe),
            self.home.path(),
            &self.rig.config,
            &RealOps,
            open,
        )
    }

    fn staged(&self) -> PathBuf {
        self.rig.updates_dir().join("1001")
    }

    fn old_is_intact(&self) -> bool {
        std::fs::read(&self.exe).is_ok_and(|b| b == b"OLD")
    }
}

/// A second Emblem (a login item racing a manual launch, `open -n`, a launch while the first is still
/// quitting) must not swap the bundle out from under a running session, nor mark or remove a stage
/// that session is still writing: while another Emblem holds the profile's lock the launch does
/// nothing about updates at all, so the person's new process brings the running one to the front as
/// it always did.
#[test]
fn a_launch_while_another_emblem_holds_the_profile_does_nothing_about_updates() -> Res<()> {
    let l = launching()?;
    // The running Emblem: it holds the store's lock for its whole life.
    let running = emblem_store::Store::open(&l.profile)?;
    let opened = std::cell::Cell::new(false);
    let got = l.launch(&|_| {
        opened.set(true);
        Ok(())
    });
    assert_eq!(got, updater::Launch::InUse);
    assert!(!opened.get(), "a new app was opened under a live session");
    assert!(
        l.old_is_intact(),
        "the bundle was swapped under a running Emblem"
    );
    // Nothing was marked, nothing removed, nothing made beside the app.
    assert!(
        l.staged().is_dir(),
        "the stage the running session may be writing was removed"
    );
    assert!(
        !l.staged().join("tried").exists(),
        "the running session's stage was marked tried"
    );
    assert!(!staged::tombstone_path(&l.rig.updates_dir(), 1_001).exists());
    let beside: Vec<_> = std::fs::read_dir(l.target.parent().ok_or("no parent")?)?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<Result<_, _>>()?;
    assert_eq!(beside, [std::ffi::OsString::from("Emblem.app")]);
    // Once that Emblem has quit, the next launch does swap (the control).
    drop(running);
    assert!(matches!(
        l.launch(&|_| Ok(())),
        updater::Launch::Installed { build: 1_001, .. }
    ));
    Ok(())
}

/// After a swap the lock is free when the new app is opened: a new process that found it held would
/// only bring the exiting one to the front and start nothing. The same after a refused build.
#[test]
fn after_a_swap_the_lock_is_free_when_open_is_spawned() -> Res<()> {
    let l = launching()?;
    let free_when_opened = std::cell::Cell::new(None::<bool>);
    let got = l.launch(&|target| {
        free_when_opened.set(Some(emblem_store::Store::open(&l.profile).is_ok()));
        assert_eq!(target, l.target);
        Ok(())
    });
    assert_eq!(
        got,
        updater::Launch::Installed {
            build: 1_001,
            target: l.target.clone(),
            opened: true
        }
    );
    assert_eq!(
        free_when_opened.get(),
        Some(true),
        "the lock was held when `open` was spawned"
    );
    assert_eq!(
        std::fs::read(l.target.join("Contents/MacOS/emblem"))?,
        b"#!/bin/sh\nexit 0\n"
    );
    // A build that is refused releases it too (the app then starts and takes it itself).
    let l = launching()?;
    let archive = l.staged().join("Emblem.zip");
    let mut bytes = std::fs::read(&archive)?;
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    std::fs::write(&archive, bytes)?;
    assert!(matches!(
        l.launch(&|_| Ok(())),
        updater::Launch::Refused {
            build: 1_001,
            why: UpdateFailure::BadHash
        }
    ));
    assert!(emblem_store::Store::open(&l.profile).is_ok());
    // A new app that cannot be opened is reported, not lost.
    let l = launching()?;
    let got = l.launch(&|_| Err(std::io::Error::other("no open")));
    assert!(matches!(
        got,
        updater::Launch::Installed { opened: false, .. }
    ));
    Ok(())
}

/// A launch with nothing staged and nothing left beside the app (nearly every launch) does not even
/// look at the lock.
#[test]
fn a_launch_with_nothing_staged_never_touches_the_lock() -> Res<()> {
    let l = launching()?;
    std::fs::remove_dir_all(l.staged())?;
    let running = emblem_store::Store::open(&l.profile)?;
    assert_eq!(l.launch(&|_| Ok(())), updater::Launch::Start);
    drop(running);
    // And a test world, or an unbundled binary, never gets as far as a lock either.
    let l = launching()?;
    let running = emblem_store::Store::open(&l.profile)?;
    let test_world = updater::launch_update(
        &World::parse("t1")?,
        Some(&l.exe),
        l.home.path(),
        &l.rig.config,
        &RealOps,
        &|_| Ok(()),
    );
    assert_eq!(test_world, updater::Launch::Start);
    drop(running);
    assert!(l.old_is_intact());
    Ok(())
}

/// A private folder an interrupted swap left beside the app (the shape `make_temp_dir` makes),
/// with a half-unpacked bundle in it, and a folder that only looks like it.
fn leave_a_private_folder(target: &Path) -> Res<(PathBuf, PathBuf)> {
    let beside = target.parent().ok_or("no parent")?;
    let ours = beside.join(".emblem-update-1001-4242-1");
    std::fs::create_dir_all(ours.join("new/Emblem.app/Contents"))?;
    std::fs::write(ours.join("new/Emblem.app/Contents/partial"), b"half")?;
    let not_ours = beside.join(".emblem-update-notes");
    std::fs::create_dir(&not_ours)?;
    std::fs::write(not_ours.join("mine"), b"mine")?;
    Ok((ours, not_ours))
}

/// NET-7 (R-1 of the review of part B): the sweep happens on the launches the app really makes. After
/// a swap whose `keep_previous` failed the only thing left of the update is the private folder and
/// the `<build>.tried` mark (or nothing at all), and `has_staged` is false from then on: such a launch
/// returns before `apply_staged`, so the sweep has to be made here, under the lock, or the hidden copy
/// of a bundle stays until some later update is staged.
#[test]
fn a_launch_with_nothing_staged_sweeps_what_an_interrupted_swap_left_beside_the_app() -> Res<()> {
    // Nothing staged but a tombstone (what a failed swap leaves), and nothing at all.
    for tombstone in [true, false] {
        let l = launching()?;
        std::fs::remove_dir_all(l.staged())?;
        if tombstone {
            staged::write_tombstone(&l.rig.updates_dir(), 1_001).map_err(|e| format!("{e:?}"))?;
        }
        assert!(!relaunch::has_staged(&l.rig.updates_dir()));
        let (ours, not_ours) = leave_a_private_folder(&l.target)?;
        assert_eq!(l.launch(&|_| Ok(())), updater::Launch::Start);
        assert!(!ours.exists(), "tombstone {tombstone}: the leftover stayed");
        assert!(
            not_ours.join("mine").exists(),
            "tombstone {tombstone}: a folder that is not ours was removed"
        );
        assert!(l.old_is_intact());
    }

    // A running Emblem holds the lock: nothing is swept (it may be mid-swap itself), and the launch
    // goes on as it always did (`open_profile` finds the lock held and brings that Emblem forward).
    let l = launching()?;
    std::fs::remove_dir_all(l.staged())?;
    let (ours, _) = leave_a_private_folder(&l.target)?;
    let running = emblem_store::Store::open(&l.profile)?;
    assert_eq!(l.launch(&|_| Ok(())), updater::Launch::Start);
    assert!(ours.exists(), "swept under another Emblem's lock");
    drop(running);
    // The lock was free again, and the next launch sweeps.
    assert_eq!(l.launch(&|_| Ok(())), updater::Launch::Start);
    assert!(!ours.exists());

    // A launch that finds nothing of the kind opens no store (the control: the lock is not taken).
    let l = launching()?;
    std::fs::remove_dir_all(l.staged())?;
    let running = emblem_store::Store::open(&l.profile)?;
    assert_eq!(l.launch(&|_| Ok(())), updater::Launch::Start);
    drop(running);

    // A test world never sweeps beside the installed app.
    let l = launching()?;
    std::fs::remove_dir_all(l.staged())?;
    let (ours, _) = leave_a_private_folder(&l.target)?;
    let got = updater::launch_update(
        &World::parse("t1")?,
        Some(&l.exe),
        l.home.path(),
        &l.rig.config,
        &RealOps,
        &|_| Ok(()),
    );
    assert_eq!(got, updater::Launch::Start);
    assert!(ours.exists(), "a test world swept beside the installed app");
    Ok(())
}

// ---- a real bundle, end to end (ignored: needs `dist/Emblem.app` and a WindowServer session) ----

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `ditto` a bundle (a copy that keeps what `cargo xtask bundle` made).
fn copy_bundle(from: &Path, to: &Path) -> Res<()> {
    let status = std::process::Command::new("/usr/bin/ditto")
        .arg(from)
        .arg(to)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err("ditto failed".into())
    }
}

fn codesign_ad_hoc(app: &Path) -> Res<()> {
    let out = std::process::Command::new("/usr/bin/codesign")
        .args(["--force", "--deep", "--sign", "-"])
        .arg(app)
        .output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("codesign: {}", String::from_utf8_lossy(&out.stderr)).into())
    }
}

fn codesign_verifies(app: &Path) -> bool {
    std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(app)
        .status()
        .is_ok_and(|s| s.success())
}

/// A COPY of the real `dist/Emblem.app` (never the real one, never in place) is the app that is
/// running (build 1000, in a temp `Applications` folder); another copy with a bumped plist
/// (99.0.0), signed ad hoc, zipped with the runbook's `ditto` command, is the update. The update is
/// found, downloaded, verified and staged by the real engine and bridge against a local feed, the
/// next launch's swap puts it in place (real `codesign --verify`, real `renamex_np`), and the new
/// bundle is then started in a test world and asked `window.probe` over its script socket.
///
/// Run with `cargo test -p emblem --bin emblem -- --ignored a_real_bundle_copy` after
/// `cargo xtask bundle`. It opens a window of the test world `t15e2e` for a moment, and removes that
/// world's folder and WebKit store when it ends.
#[test]
#[ignore = "needs dist/Emblem.app and a WindowServer session: starts a real app window (test world t15e2e)"]
fn a_real_bundle_copy_updates_end_to_end() -> Res<()> {
    // The bundle's own version, whatever release this is, and one that is always newer.
    let ours = format!("<string>{}</string>", env!("CARGO_PKG_VERSION"));
    let newer_version = "<string>99.0.0</string>";
    let dist = repo_root().join("dist/Emblem.app");
    assert!(
        dist.is_dir(),
        "no dist/Emblem.app: run `cargo xtask bundle` first"
    );
    let work = tempfile::tempdir()?;
    // The running app: a copy of the real bundle in an `Applications` folder of our own.
    let apps = work.path().join("Applications");
    std::fs::create_dir(&apps)?;
    let target = apps.join("Emblem.app");
    copy_bundle(&dist, &target)?;
    let old_binary = std::fs::read(target.join("Contents/MacOS/emblem"))?;
    // The update: another copy, plist bumped to 99.0.0, signed ad hoc, zipped as the runbook says.
    let src = work.path().join("src");
    std::fs::create_dir(&src)?;
    let newer = src.join("Emblem.app");
    copy_bundle(&dist, &newer)?;
    let plist_path = newer.join("Contents/Info.plist");
    let text = std::fs::read_to_string(&plist_path)?;
    assert_eq!(
        text.matches(ours.as_str()).count(),
        2,
        "the plist's two versions"
    );
    std::fs::write(&plist_path, text.replace(ours.as_str(), newer_version))?;
    codesign_ad_hoc(&newer)?;
    assert!(codesign_verifies(&newer));
    let zip = work.path().join("Emblem.zip");
    let status = std::process::Command::new("/usr/bin/ditto")
        .args([
            "-c",
            "-k",
            "--keepParent",
            "--norsrc",
            "--noextattr",
            "--noqtn",
            "--noacl",
        ])
        .arg(&newer)
        .arg(&zip)
        .status()?;
    assert!(status.success());
    let zip_bytes = std::fs::metadata(&zip)?.len();
    // Serve it, find it, stage it.
    let release = Release::serve(&zip, "99.0.0", 99_000_000, |_| {}, None, work)?;
    let mut rig = Rig::new(&release.feed_url(), release.signer.public_key(), false)?;
    let answer = rig.press("update.checkNow")?.map_err(|e| e.to_string())?;
    assert_eq!(answer["state"], json!("offer"));
    let answer = rig.press("update.install")?.map_err(|e| e.to_string())?;
    assert_eq!(answer["state"], json!("staged"));
    eprintln!(
        "staged a real bundle's archive of {} MiB",
        zip_bytes / (1024 * 1024)
    );
    // The next launch: the swap, with the real operations.
    let install = Install {
        target: &target,
        updates: &rig.updates_dir(),
        trust: rig.config.trust(),
        running: &rig.running,
    };
    assert_eq!(
        relaunch::apply_staged(&install, &RealOps),
        Applied::Installed { build: 99_000_000 }
    );
    let plist_now = std::fs::read_to_string(target.join("Contents/Info.plist"))?;
    assert!(plist_now.contains(newer_version), "the app is the new one");
    assert!(
        codesign_verifies(&target),
        "the installed bundle's signature verifies"
    );
    let previous = apps.join("Emblem.app.previous");
    assert_eq!(
        std::fs::read(previous.join("Contents/MacOS/emblem"))?,
        old_binary,
        "the old bundle is kept, byte for byte"
    );
    assert!(std::fs::read_to_string(previous.join("Contents/Info.plist"))?.contains(ours.as_str()));
    // The new bundle starts: a test world, its script socket, `window.probe`.
    let world = World::parse("t15e2e")?;
    let home = PathBuf::from(std::env::var("HOME")?);
    let profile = emblem_store::profile_dir(&home, &world);
    let socket = emblem_store::script_socket_path(&profile, &world, &std::env::temp_dir())
        .ok_or("no socket path")?;
    let mut child = std::process::Command::new(target.join("Contents/MacOS/emblem"))
        .args(["--world", "t15e2e"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let probed = (|| -> Res<Value> {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut conn = loop {
            if let Ok(c) = std::os::unix::net::UnixStream::connect(&socket) {
                break c;
            }
            if std::time::Instant::now() > deadline {
                return Err("the new app never opened its socket".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        conn.set_read_timeout(Some(Duration::from_secs(20)))?;
        conn.write_all(b"{\"id\":1,\"cmd\":\"window.probe\",\"params\":{}}\n")?;
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(conn), &mut line)?;
        Ok(serde_json::from_str(&line)?)
    })();
    let _ = child.kill();
    let _ = child.wait();
    // Remove this test's own world folder and its WebKit store, by exact path.
    let _ = std::fs::remove_dir_all(&profile);
    if let Some(id) = emblem_web_wk::config::world_store_id(&world) {
        let store = home
            .join("Library/WebKit/app.emblem.Emblem/WebsiteDataStore")
            .join(emblem_web_wk::config::uuid_text(&id));
        let _ = std::fs::remove_dir_all(store);
    }
    let _ = std::fs::remove_file(&socket);
    let probed = probed?;
    assert!(probed.get("ok").is_some(), "{probed}");
    eprintln!("the swapped-in bundle answered window.probe: {probed}");
    Ok(())
}

/// A release build has no way in for the test feed (R2, decision 8): the bundle's own binary, given
/// `--update-feed` in a test world, refuses to start (exit status 2) instead of opening the seam.
#[test]
#[ignore = "needs dist/Emblem.app built from this commit (`cargo xtask bundle`)"]
fn a_release_build_refuses_the_test_feed_flags() -> Res<()> {
    let binary = repo_root().join("dist/Emblem.app/Contents/MacOS/emblem");
    let bytes = std::fs::read(&binary)
        .map_err(|e| format!("no dist/Emblem.app: run `cargo xtask bundle` first ({e})"))?;
    // An older binary does not know the flag and would just start (and open a window): never run it.
    assert!(
        bytes.windows(14).any(|w| w == b"--update-build"),
        "dist/Emblem.app is older than the updater: run `cargo xtask bundle` first"
    );
    let out = std::process::Command::new(&binary)
        .args([
            "--world",
            "t15flags",
            "--update-feed",
            "http://127.0.0.1:1/appcast.json",
            "--update-key",
            "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3",
            "--update-build",
            "1",
        ])
        .stdin(std::process::Stdio::null())
        .output()?;
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("not in this build"), "{said}");
    // And it started nothing: no profile was made for that world.
    let home = PathBuf::from(std::env::var("HOME")?);
    let profile = emblem_store::profile_dir(&home, &World::parse("t15flags")?);
    assert!(!profile.exists(), "a refused start made a profile");
    Ok(())
}

/// What `cargo xtask bundle` makes has only regular files and folders (no link, device, socket or
/// fifo: the extractor refuses those), no setuid, setgid or sticky bit and nothing world-writable,
/// and an `Info.plist` the updater's scanner reads: the bundle `dist/Emblem.app` when it exists.
#[test]
#[ignore = "needs dist/Emblem.app (run `cargo xtask bundle`)"]
fn the_bundle_xtask_makes_has_nothing_the_extractor_refuses() -> Res<()> {
    let dist = repo_root().join("dist/Emblem.app");
    assert!(
        dist.is_dir(),
        "no dist/Emblem.app: run `cargo xtask bundle` first"
    );
    fn walk(dir: &Path, seen: &mut Vec<String>) -> Res<()> {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let meta = std::fs::symlink_metadata(&path)?;
            let mode = meta.permissions().mode();
            let kind = meta.file_type();
            if !(kind.is_file() || kind.is_dir()) {
                return Err(format!("{}: not a file or folder", path.display()).into());
            }
            if mode & 0o7000 != 0 || mode & 0o002 != 0 {
                return Err(format!("{}: mode {mode:o}", path.display()).into());
            }
            seen.push(path.display().to_string());
            if kind.is_dir() {
                walk(&path, seen)?;
            }
        }
        Ok(())
    }
    let mut seen = Vec::new();
    walk(&dist, &mut seen)?;
    assert!(seen.len() >= 5, "{seen:?}");
    let plist = std::fs::read(dist.join("Contents/Info.plist"))?;
    let info = emblem_domain::update::read_info(&plist).ok_or("Info.plist is not read")?;
    assert_eq!(info.identifier, "app.emblem.Emblem");
    assert_eq!(info.executable, "emblem");
    assert!(emblem_domain::update::build_of(&info.bundle_version).is_some());
    Ok(())
}

/// A COPY of the real `dist/Emblem.app`, zipped as the runbook says, unpacks with our reader, passes
/// the shape checks and the real `codesign --verify --deep --strict` (so extraction keeps the
/// signature valid and the executable bit), byte for byte.
#[test]
#[ignore = "needs dist/Emblem.app (run `cargo xtask bundle`)"]
fn the_runbooks_zip_of_the_real_bundle_unpacks_and_still_verifies() -> Res<()> {
    let dist = repo_root().join("dist/Emblem.app");
    assert!(
        dist.is_dir(),
        "no dist/Emblem.app: run `cargo xtask bundle` first"
    );
    let work = tempfile::tempdir()?;
    let copy = work.path().join("src").join("Emblem.app");
    std::fs::create_dir_all(copy.parent().ok_or("no parent")?)?;
    copy_bundle(&dist, &copy)?;
    let zip = work.path().join("Emblem.zip");
    let status = std::process::Command::new("/usr/bin/ditto")
        .args([
            "-c",
            "-k",
            "--keepParent",
            "--norsrc",
            "--noextattr",
            "--noqtn",
            "--noacl",
        ])
        .arg(&copy)
        .arg(&zip)
        .status()?;
    assert!(status.success());
    let app = crate::platform::sys::unpack::unpack(&zip, &work.path().join("out"))
        .map_err(|e| e.to_string())?;
    let plist = std::fs::read(dist.join("Contents/Info.plist"))?;
    let info = emblem_domain::update::read_info(&plist).ok_or("no plist")?;
    let build = emblem_domain::update::build_of(&info.bundle_version).ok_or("no build")?;
    let offer = emblem_domain::update::Offer {
        version: info.short_version.clone(),
        build,
        url: emblem_primitives::SiteUrl::parse("https://updates.emblem.test/Emblem.zip")?,
        sha256: "0".repeat(64),
        min_os: "14".to_owned(),
        notes: String::new(),
        signed: emblem_domain::update::SignedFeed {
            feed: String::new(),
            sig: String::new(),
        },
    };
    crate::platform::sys::unpack::check_extracted(&app, &offer, build - 1)
        .map_err(|e| format!("{e:?}"))?;
    assert!(
        codesign_verifies(&app),
        "the unpacked copy's signature must verify"
    );
    assert_eq!(
        std::fs::read(app.join("Contents/MacOS/emblem"))?,
        std::fs::read(dist.join("Contents/MacOS/emblem"))?
    );
    Ok(())
}
