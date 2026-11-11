//! The app's side of the updater (F15): what is on, what is running, the swap at launch, and the
//! network jobs that answer the engine's two effects. The rules are `emblem_domain::update` (pure),
//! the commands `emblem_engine::cmds::update`, the files and the swap `emblem_sys_mac`
//! (`staged`, `unpack`, `relaunch`), the network `emblem-net` (R2); this file joins them.
//!
//! **What is on (`plan`).** Updates are on only when all of these hold, and otherwise nothing runs:
//! no timer, no request, no thread (R6).
//! - the real world, an installed bundle (`world_args::is_installed_app`: a release build in an
//!   `.app` outside `target/`), and the blueprint's feed address and key both filled (they are
//!   the owner's, empty in this build: `emblem_blueprint::FEED_URL`, `UPDATE_KEY`); or
//! - a test world in a **debug build** that was given `--update-feed`, `--update-key` and
//!   `--update-build` (see `world_args`): a feed of its own on loopback, plain http allowed for that
//!   one host and port (`Purpose::UpdateTestLoopback`, which does not exist in a release build).
//!   A test world never reads the blueprint's feed, so a test never reaches the real network (R9).
//!   The real world has no override of any kind.
//!
//! **The swap at launch (`apply_at_launch`).** Before any window or profile, in the real world and
//! an installed bundle only, `emblem_sys_mac::relaunch::apply_staged` checks a staged update again
//! and exchanges it for the bundle; then the new app is opened with the old arguments and this
//! process exits. A test world, a debug build or an unbundled binary never gets here. It never
//! restarts a running session.
//!
//! **The network jobs (`Runtime`).** Both run on `emblem-net`'s pool (no thread of our own, none
//! kept between checks): the feed check fetches `appcast.json` and its signature (at most 64 KiB and
//! 1 KiB), and the stage fetches the archive's signature and then the archive itself, streamed to a
//! file in `Updates/<build>/` as it arrives and hashed (at most 64 MiB; never held whole), then
//! verifies and unpacks it once as a dry run (`Staging::finish`). Each answers the engine with a
//! `WebEvent`; none of them carries a word from the network except the signed feed's own text.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use emblem_domain::update::{
    ConfigError, MAX_ARCHIVE_BYTES, MAX_FEED_BYTES, MAX_SIG_BYTES, Offer, OsVersion, Running,
    UpdateConfig, UpdateFailure, build_of, read_info, to_hex,
};
use emblem_engine::WebEvent;
use emblem_net::{Fetcher, FileRequest, NetError, NetRequest, Purpose};
use emblem_primitives::{ReplyId, SiteUrl, World};
use emblem_sys_mac::relaunch::{self, Applied, Install, RealOps};
use emblem_sys_mac::staged::{self, Replace, Staging, System};

use crate::world_args::{UpdateInjection, is_installed_app};

/// The media types the feed's requests accept.
const FEED_TYPES: &[&str] = &["application/json", "text/plain", "application/octet-stream"];
/// The media types the archive's requests accept.
const ARCHIVE_TYPES: &[&str] = &["application/zip", "application/octet-stream"];

/// What the blueprint's constants and this run's world say about updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    /// The running app: its version and build, and the macOS.
    pub running: Running,
    /// `None`: updates are off in this run (see the module docs).
    pub config: Option<UpdateConfig>,
    /// Why updates are off although a feed and a key were given: they cannot be used. Logged at
    /// launch; never guessed at.
    pub problem: Option<ConfigError>,
}

/// What the bundle the app runs from says of itself: its version and its build number.
pub fn bundle_facts(bundle: &Path) -> Option<(String, u32)> {
    let bytes = std::fs::read(bundle.join("Contents").join("Info.plist")).ok()?;
    let info = read_info(&bytes)?;
    Some((info.short_version, build_of(&info.bundle_version)?))
}

/// Decides what is on. `feed` and `key` are the blueprint's constants (a test passes its own);
/// `bundle` is what the installed app's `Info.plist` says (`None`: not an installed bundle);
/// `injected` is a test world's own feed (debug builds only: `world_args` refuses it elsewhere);
/// `os` is the running macOS; `fallback_version` the crate's version for an app with no bundle.
pub fn plan(
    world: &World,
    feed: &str,
    key: &str,
    bundle: Option<(String, u32)>,
    injected: Option<&UpdateInjection>,
    os: OsVersion,
    fallback_version: &str,
) -> Setup {
    let off = |running: Running| Setup {
        running,
        config: None,
        problem: None,
    };
    let made = |running: Running, config: Result<Option<UpdateConfig>, ConfigError>| match config {
        Ok(config) => Setup {
            running,
            config,
            problem: None,
        },
        Err(problem) => Setup {
            running,
            config: None,
            problem: Some(problem),
        },
    };
    if world.is_test() {
        // A test world has no feed but the one it was given, and it runs as the build it says.
        let Some(injection) = injected else {
            return off(Running {
                version: fallback_version.to_owned(),
                build: 0,
                os,
            });
        };
        let running = Running {
            version: injection.version.clone(),
            build: injection.build,
            os,
        };
        let config = UpdateConfig::new(&injection.feed, &injection.key, cfg!(debug_assertions));
        return made(running, config);
    }
    // The real world: the bundle's own version and build, and the blueprint's feed and key.
    let Some((version, build)) = bundle else {
        return off(Running {
            version: fallback_version.to_owned(),
            build: 0,
            os,
        });
    };
    made(
        Running { version, build, os },
        UpdateConfig::new(feed, key, false),
    )
}

/// The bundle the swap may replace, for this run: `Some(…/Emblem.app)` only for the real world and
/// an installed bundle (never a test world, a debug build or an unbundled binary: R9, and nothing
/// in a test may touch a real bundle).
pub fn swappable_bundle(world: &World, exe: Option<&Path>) -> Option<PathBuf> {
    if world.is_test() {
        return None;
    }
    let exe = exe?;
    if !is_installed_app(exe) {
        return None;
    }
    relaunch::bundle_path(exe)
}

/// What a launch did about a staged update, for the caller to log and act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// Nothing to do: the app starts.
    Start,
    /// A build was refused (and marked tried): the app starts as it is.
    Refused { build: u32, why: UpdateFailure },
    /// The new bundle is in place: open it (`target`) and exit.
    Installed { build: u32, target: PathBuf },
}

/// The swap at launch (see the module docs): only in the real world, from an installed bundle, with
/// the blueprint's feed and key filled in. `args` are the arguments to give the new app.
pub fn apply_at_launch(
    world: &World,
    exe: Option<&Path>,
    home: &Path,
    feed: &str,
    key: &str,
) -> Launch {
    let Some(target) = swappable_bundle(world, exe) else {
        return Launch::Start;
    };
    // No feed or no key, or ones that cannot be used: nothing is ever swapped in, and nothing is
    // read (R6).
    let Ok(Some(config)) = UpdateConfig::new(feed, key, false) else {
        return Launch::Start;
    };
    let Some((version, build)) = bundle_facts(&target) else {
        return Launch::Start;
    };
    let os = emblem_sys_mac::os::os_version().unwrap_or(OsVersion {
        major: 0,
        minor: 0,
        patch: 0,
    });
    let running = Running { version, build, os };
    let updates = staged::updates_dir(&emblem_store::profile_dir(home, world));
    let install = Install {
        target: &target,
        updates: &updates,
        trust: config.trust(),
        running: &running,
    };
    match relaunch::apply_staged(&install, &RealOps) {
        Applied::Nothing => Launch::Start,
        Applied::Refused { build, why } => Launch::Refused { build, why },
        Applied::Installed { build } => Launch::Installed { build, target },
    }
}

/// Opens the new bundle with `args` (the arguments this process was started with).
pub fn relaunch_into(target: &Path, args: &[OsString]) -> std::io::Result<()> {
    relaunch::relaunch(target, args)
}

// ---- the network jobs -------------------------------------------------------------------------

/// What the network jobs need: the config, the running app, and where staged builds go.
#[derive(Debug)]
pub struct Runtime {
    pub config: UpdateConfig,
    pub running: Running,
    /// `<profile>/Updates`.
    pub dir: PathBuf,
    /// A stage is running: another is refused (they would both write `Updates/<build>/`).
    staging: AtomicBool,
}

impl Runtime {
    pub fn new(config: UpdateConfig, running: Running, dir: PathBuf) -> Runtime {
        Runtime {
            config,
            running,
            dir,
            staging: AtomicBool::new(false),
        }
    }

    /// The purpose every request is made under (R2): https and the feed's host. A test world in a
    /// debug build (`UpdateConfig::loopback_http`) gets the loopback seam instead: http, that one
    /// port. In a release build that arm does not exist, so the real purpose is always the one used.
    pub fn purpose(&self) -> Purpose {
        #[cfg(debug_assertions)]
        if self.config.loopback_http() {
            return Purpose::UpdateTestLoopback {
                port: self.config.feed().port_or_known_default().unwrap_or(0),
            };
        }
        Purpose::Update {
            feed_host: self.config.feed().host_str().unwrap_or_default().to_owned(),
        }
    }
}

/// How a network failure is told: one of the fixed reasons, never the error's own text.
pub fn failure_of(e: &NetError) -> UpdateFailure {
    match e {
        NetError::Denied => UpdateFailure::Denied,
        NetError::Timeout => UpdateFailure::Timeout,
        NetError::TooLarge => UpdateFailure::TooLarge,
        NetError::Disk(_) => UpdateFailure::Disk,
        NetError::Status(_) | NetError::TooManyRedirects | NetError::Failed(_) => {
            UpdateFailure::Offline
        }
    }
}

/// One small body (a feed or a signature) as text, at most `max` bytes.
fn get_text(
    fetcher: &Fetcher<'_>,
    rt: &Runtime,
    url: &SiteUrl,
    max: usize,
) -> Result<String, UpdateFailure> {
    let body = fetcher
        .get(&NetRequest {
            id: 0,
            purpose: rt.purpose(),
            url: url.clone(),
            max_bytes: max,
            accept: FEED_TYPES,
        })
        .map_err(|e| failure_of(&e))?;
    String::from_utf8(body).map_err(|_| UpdateFailure::Malformed)
}

/// The feed and its signature, as text: `Effect::UpdateFetchFeed`.
pub fn fetch_feed(
    fetcher: &Fetcher<'_>,
    rt: &Runtime,
    url: &SiteUrl,
    sig_url: &SiteUrl,
) -> Result<(String, String), UpdateFailure> {
    let feed = get_text(fetcher, rt, url, MAX_FEED_BYTES)?;
    let sig = get_text(fetcher, rt, sig_url, MAX_SIG_BYTES)?;
    Ok((feed, sig))
}

/// A claim on the one stage that may run at a time; released when dropped (a panic too).
struct StagingClaim<'a>(&'a AtomicBool);

impl<'a> StagingClaim<'a> {
    fn take(flag: &'a AtomicBool) -> Option<StagingClaim<'a>> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| StagingClaim(flag))
    }
}

impl Drop for StagingClaim<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Downloads, verifies and stages `offer`: `Effect::UpdateStage`. The archive is streamed to
/// `Updates/<build>/Emblem.zip` (never held whole), its SHA-256 compared with the signed feed's as
/// it lands, then `Staging::finish` verifies it again with its signature and unpacks it once as a
/// dry run. Any failure removes the folder. `auto`: no click asked (a tried build is left alone).
pub fn stage(
    fetcher: &Fetcher<'_>,
    rt: &Runtime,
    offer: &Offer,
    auto: bool,
) -> Result<u32, UpdateFailure> {
    let _claim = StagingClaim::take(&rt.staging).ok_or(UpdateFailure::Busy)?;
    let sig_url = offer.signature_url().ok_or(UpdateFailure::Malformed)?;
    let replace = if auto {
        Replace::Never
    } else {
        Replace::Always
    };
    let staging =
        Staging::create(&rt.dir, offer.build, replace).map_err(staged::StageError::failure)?;
    // The archive's signature first (a kilobyte), then the archive itself.
    let archive_sig = match get_text(fetcher, rt, &sig_url, MAX_SIG_BYTES) {
        Ok(sig) => sig,
        Err(why) => {
            staging.discard();
            return Err(why);
        }
    };
    let received = fetcher.get_to_file(&FileRequest {
        purpose: rt.purpose(),
        url: offer.url.clone(),
        dest: staging.archive_path(),
        max_bytes: MAX_ARCHIVE_BYTES,
        accept: ARCHIVE_TYPES,
    });
    let received = match received {
        Ok(received) => received,
        Err(e) => {
            staging.discard();
            return Err(failure_of(&e));
        }
    };
    // A fast refusal, from the hash taken as the bytes arrived (the verification below reads the
    // file again and checks it and the signature).
    if to_hex(&received.sha256) != offer.sha256 {
        staging.discard();
        return Err(UpdateFailure::BadHash);
    }
    staging
        .finish(
            offer,
            archive_sig.as_bytes(),
            &rt.config.trust(),
            &rt.running,
            &System,
        )
        .map_err(staged::StageError::failure)?;
    Ok(offer.build)
}

/// The answer to an `Effect::UpdateFetchFeed`, as the event the engine takes.
pub fn feed_event(
    fetcher: &Fetcher<'_>,
    rt: &Runtime,
    reply: ReplyId,
    url: &SiteUrl,
    sig_url: &SiteUrl,
) -> WebEvent {
    match fetch_feed(fetcher, rt, url, sig_url) {
        Ok((feed, sig)) => WebEvent::UpdateFeed { reply, feed, sig },
        Err(why) => WebEvent::UpdateFailed { reply, why },
    }
}

/// The answer to an `Effect::UpdateStage`, as the event the engine takes.
pub fn stage_event(
    fetcher: &Fetcher<'_>,
    rt: &Runtime,
    reply: ReplyId,
    offer: &Offer,
    auto: bool,
) -> WebEvent {
    match stage(fetcher, rt, offer, auto) {
        Ok(build) => WebEvent::UpdateStaged { reply, build },
        Err(why) => WebEvent::UpdateFailed { reply, why },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_testkit::TestSigner;

    fn os() -> OsVersion {
        OsVersion {
            major: 15,
            minor: 2,
            patch: 0,
        }
    }

    fn real() -> World {
        World::Real
    }

    fn named(name: &str) -> World {
        World::parse(name).unwrap()
    }

    fn key() -> String {
        TestSigner::generate().unwrap().public_key().to_owned()
    }

    const FEED: &str = "https://updates.emblem.test/appcast.json";

    fn injection(feed: &str, key: &str) -> UpdateInjection {
        UpdateInjection {
            feed: feed.to_owned(),
            key: key.to_owned(),
            build: 7,
            version: "0.0.7".to_owned(),
        }
    }

    #[test]
    fn this_build_ships_with_updates_off() {
        // The blueprint's constants are empty, so even an installed bundle in the real world has
        // no config: nothing runs until the owner fills them (R6).
        let setup = plan(
            &real(),
            emblem_blueprint::FEED_URL,
            emblem_blueprint::UPDATE_KEY,
            Some(("0.1.0".to_owned(), 1_000)),
            None,
            os(),
            "0.1.0",
        );
        assert_eq!(setup.config, None);
        assert_eq!(setup.problem, None);
        assert_eq!(setup.running.build, 1_000);
        assert_eq!(setup.running.version, "0.1.0");
    }

    #[test]
    fn updates_are_on_only_for_an_installed_bundle_with_a_feed_and_a_key() {
        let key = key();
        let bundle = Some(("0.1.0".to_owned(), 1_000));
        // Both filled, installed: on.
        let on = plan(&real(), FEED, &key, bundle.clone(), None, os(), "0.1.0");
        assert_eq!(on.config.as_ref().map(|c| c.feed().as_str()), Some(FEED));
        // Either empty: off.
        for (feed, key) in [("", key.as_str()), (FEED, ""), ("", "")] {
            let off = plan(&real(), feed, key, bundle.clone(), None, os(), "0.1.0");
            assert_eq!(off.config, None, "{feed:?} {key:?}");
        }
        // Not a bundle: off, with build 0 (a development build has no build number).
        let dev = plan(&real(), FEED, &key, None, None, os(), "0.1.0");
        assert_eq!(dev.config, None);
        assert_eq!(dev.running.build, 0);
        // A feed or key that cannot be used is an error to log, never a guess.
        let bad_feed = plan(
            &real(),
            "http://x.test/a",
            &key,
            bundle.clone(),
            None,
            os(),
            "1",
        );
        assert_eq!(
            (bad_feed.config, bad_feed.problem),
            (None, Some(ConfigError::BadFeed))
        );
        let bad_key = plan(&real(), FEED, "not a key", bundle, None, os(), "1");
        assert_eq!(
            (bad_key.config, bad_key.problem),
            (None, Some(ConfigError::BadKey))
        );
    }

    #[test]
    fn a_test_world_never_reads_the_blueprints_feed() {
        let key = key();
        let bundle = Some(("0.1.0".to_owned(), 1_000));
        // R9: a test world with the real feed and key filled in still has none.
        let setup = plan(
            &named("t1"),
            FEED,
            &key,
            bundle.clone(),
            None,
            os(),
            "0.1.0",
        );
        assert_eq!(setup.config, None);
        // Its own, injected: loopback http is allowed for it in a debug build only.
        let injected = injection("http://127.0.0.1:8123/appcast.json", &key);
        let setup = plan(&named("t1"), "", "", bundle, Some(&injected), os(), "0.1.0");
        if cfg!(debug_assertions) {
            let config = setup.config.unwrap();
            assert!(config.loopback_http());
            assert_eq!(setup.running.build, 7);
            assert_eq!(setup.running.version, "0.0.7");
        } else {
            // A release build never opens the seam: the same injection leaves updates off.
            assert_eq!(
                (setup.config, setup.problem),
                (None, Some(ConfigError::BadFeed))
            );
        }
        // The same injection in the real world is ignored: the real world has no override.
        let ignored = plan(
            &real(),
            FEED,
            &key,
            Some(("0.1.0".to_owned(), 1_000)),
            Some(&injected),
            os(),
            "0.1.0",
        );
        assert_eq!(
            ignored.config.map(|c| c.feed().as_str().to_owned()),
            Some(FEED.to_owned())
        );
        assert_eq!(ignored.running.build, 1_000);
    }

    /// The swap runs only in the real world from an installed bundle: never in a test world, never
    /// from an unbundled binary, never from a debug build's `target/` (R9: nothing in a test may
    /// touch a real bundle).
    #[test]
    fn the_swap_does_not_run_in_a_test_world_or_from_an_unbundled_binary() {
        let installed = Path::new("/Applications/Emblem.app/Contents/MacOS/emblem");
        assert_eq!(
            swappable_bundle(&real(), Some(installed)),
            Some(PathBuf::from("/Applications/Emblem.app"))
        );
        // A test world, even from an installed bundle.
        assert_eq!(swappable_bundle(&named("t1"), Some(installed)), None);
        assert_eq!(swappable_bundle(&named("dev"), Some(installed)), None);
        // An unbundled binary, a bundle built into `target/`, an executable that is not known.
        for exe in [
            "/Users/me/src/emblem/target/debug/emblem",
            "/Users/me/src/emblem/target/release/emblem",
            "/usr/local/bin/emblem",
            "/Users/me/src/emblem/target/bench/Emblem.app/Contents/MacOS/emblem",
            "/tmp/Emblem.app/Contents/Resources/emblem",
        ] {
            assert_eq!(
                swappable_bundle(&real(), Some(Path::new(exe))),
                None,
                "{exe}"
            );
        }
        assert_eq!(swappable_bundle(&real(), None), None);
    }

    #[test]
    fn a_launch_with_no_feed_or_in_a_test_world_does_nothing_at_all() {
        let home = tempfile::tempdir().unwrap();
        let exe = Path::new("/Applications/Emblem.app/Contents/MacOS/emblem");
        let key = key();
        // A test world.
        assert_eq!(
            apply_at_launch(&named("t1"), Some(exe), home.path(), FEED, &key),
            Launch::Start
        );
        // The real world with the constants empty (this build): never swaps, never even looks.
        assert_eq!(
            apply_at_launch(&real(), Some(exe), home.path(), "", ""),
            Launch::Start
        );
        // Nothing was created under the home folder.
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_bundles_facts_come_from_its_plist() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Emblem.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            "<plist version=\"1.0\"><dict>\
             <key>CFBundleIdentifier</key><string>app.emblem.Emblem</string>\
             <key>CFBundleExecutable</key><string>emblem</string>\
             <key>CFBundleShortVersionString</key><string>0.1.0</string>\
             <key>CFBundleVersion</key><string>0.1.0</string></dict></plist>",
        )
        .unwrap();
        assert_eq!(bundle_facts(&app), Some(("0.1.0".to_owned(), 1_000)));
        assert_eq!(bundle_facts(&dir.path().join("Missing.app")), None);
    }

    #[test]
    fn network_errors_are_told_as_fixed_reasons() {
        for (error, want) in [
            (NetError::Denied, UpdateFailure::Denied),
            (NetError::Timeout, UpdateFailure::Timeout),
            (NetError::TooLarge, UpdateFailure::TooLarge),
            (NetError::Disk("x".to_owned()), UpdateFailure::Disk),
            (NetError::Status(500), UpdateFailure::Offline),
            (NetError::TooManyRedirects, UpdateFailure::Offline),
            (NetError::Failed("tls".to_owned()), UpdateFailure::Offline),
        ] {
            assert_eq!(failure_of(&error), want, "{error:?}");
        }
    }
}
