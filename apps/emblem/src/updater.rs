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
//! **Where an update can never apply (`can_apply_here`).** Decided once, at launch: if the app's
//! folder cannot take a new folder, or the app itself is not this user's to move (it was put there
//! by another administrator, or by root: `relaunch::can_replace`), updates may still be checked and offered, but nothing is
//! downloaded (no auto-download), `update.install` is refused with a fixed sentence, Settings says
//! so in one plain line and shows no Install button, and the refusal is logged once at launch.
//!
//! **The swap at launch (`apply_at_launch`, `launch_update`).** Before any window or profile, in the
//! real world and an installed bundle only. First it takes the profile's store lock, the one
//! `open_profile` takes (`emblem_store::Store::open`): if another Emblem holds it, nothing is done
//! about updates (no swap, nothing marked) and `Launch::InUse` lets the caller bring the running one
//! to the front. The running Emblem holds that lock for its whole life, so the stager (which runs
//! inside that Emblem) cannot overlap a swap either. With the lock held, `relaunch::apply_staged`
//! checks a staged update again and exchanges it for the bundle; the lock is **released before**
//! the new app is opened with the old arguments (`open -n`, or the new executable directly if `open`
//! fails), because the new Emblem takes it first thing. This process exits, and a small command it
//! leaves behind opens the new app then, not before: opened over a running copy, the new app gets a
//! Dock icon of its own (#208, `relaunch::relaunch`). A test world, a
//! debug build or an unbundled binary never gets here. It never restarts a running session. A launch
//! with no staged build does nothing but list two folders, except when an interrupted swap left a
//! private folder beside the app: then it takes the lock, sweeps it and lets go
//! (`sweep_beside_the_app`; a held lock means nothing is swept that time).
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
use std::time::{Duration, Instant};

use crate::platform::sys::relaunch::{self, Applied, Install, RealOps};
use crate::platform::sys::staged::{self, Replace, Staging, System};
use emblem_domain::update::{
    ConfigError, MAX_ARCHIVE_BYTES, MAX_FEED_BYTES, MAX_SIG_BYTES, Offer, OsVersion, Running,
    UpdateConfig, UpdateFailure, build_of, read_info, to_hex,
};
use emblem_engine::WebEvent;
use emblem_net::{Fetcher, FileRequest, NetError, NetRequest, Purpose};
use emblem_primitives::{ReplyId, SiteUrl, World};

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
    /// An update could be swapped in here: the folder the app is in can be written and the app itself
    /// is the user's to move. `false` for a standard account in `/Applications`, an app another
    /// administrator put there, and a translocated copy: a check may still show that a
    /// newer version exists, but nothing is downloaded (`UpdateRuntime::apply_here`).
    pub apply_here: bool,
}

/// What the bundle the app runs from says of itself: its version and its build number.
pub fn bundle_facts(bundle: &Path) -> Option<(String, u32)> {
    let bytes = std::fs::read(bundle.join("Contents").join("Info.plist")).ok()?;
    let info = read_info(&bytes)?;
    Some((info.short_version, build_of(&info.bundle_version)?))
}

/// What `plan` decides from.
#[derive(Debug, Clone)]
pub struct Inputs<'a> {
    pub world: &'a World,
    /// The blueprint's feed address and key (a test passes its own).
    pub feed: &'a str,
    pub key: &'a str,
    /// What the installed app's `Info.plist` says (`None`: not an installed bundle).
    pub bundle: Option<(String, u32)>,
    /// A test world's own feed (debug builds only: `world_args` refuses it elsewhere).
    pub injected: Option<&'a UpdateInjection>,
    /// The running macOS.
    pub os: OsVersion,
    /// The crate's version, for an app with no bundle.
    pub fallback_version: &'a str,
    /// Can the app be replaced where it is (`relaunch::can_replace`: its folder and the app itself)?
    /// Decided at launch,
    /// from the system, by the caller.
    pub can_apply: bool,
}

/// Is `feed` plain `http` on a loopback host (a test's `TcpListener`)? Only such a feed uses the
/// debug-only loopback seam; an `https` one is an ordinary feed.
fn is_loopback_http(feed: &str) -> bool {
    SiteUrl::parse(feed).is_ok_and(|url| {
        url.scheme() == "http"
            && url
                .host_str()
                .is_some_and(|h| matches!(h, "127.0.0.1" | "localhost" | "[::1]" | "::1"))
    })
}

/// Decides what is on (see the module docs).
pub fn plan(i: &Inputs<'_>) -> Setup {
    let os = i.os;
    let off = |running: Running| Setup {
        running,
        config: None,
        problem: None,
        apply_here: i.can_apply,
    };
    let made = |running: Running, config: Result<Option<UpdateConfig>, ConfigError>| match config {
        Ok(config) => Setup {
            running,
            config,
            problem: None,
            apply_here: i.can_apply,
        },
        Err(problem) => Setup {
            running,
            config: None,
            problem: Some(problem),
            apply_here: i.can_apply,
        },
    };
    if i.world.is_test() {
        // A test world has no feed but the one it was given, and it runs as the build it says.
        let Some(injection) = i.injected else {
            return off(Running {
                version: i.fallback_version.to_owned(),
                build: 0,
                os,
            });
        };
        let running = Running {
            version: injection.version.clone(),
            build: injection.build,
            os,
        };
        // The loopback seam only for an http feed on loopback, and only in a debug build.
        let loopback = cfg!(debug_assertions) && is_loopback_http(&injection.feed);
        let config = UpdateConfig::new(&injection.feed, &injection.key, loopback);
        return made(running, config);
    }
    // The real world: the bundle's own version and build, and the blueprint's feed and key.
    let Some((version, build)) = i.bundle.clone() else {
        return off(Running {
            version: i.fallback_version.to_owned(),
            build: 0,
            os,
        });
    };
    made(
        Running { version, build, os },
        UpdateConfig::new(i.feed, i.key, false),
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

/// Can an update ever be swapped in where this app runs? For the real world and an installed bundle:
/// are the folder the bundle is in and the bundle itself the user's to change (`relaunch::can_replace`)? Everything else (a test world,
/// an unbundled binary) has no swap to decide for, and says yes.
pub fn can_apply_here(world: &World, exe: Option<&Path>) -> bool {
    swappable_bundle(world, exe).is_none_or(|bundle| relaunch::can_replace(&bundle))
}

/// What a launch did about a staged update, for the caller to log and act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// Nothing to do: the app starts.
    Start,
    /// A staged update exists but another Emblem has the profile's lock (it is running): nothing was
    /// done about updates (no swap, nothing marked), and the app starts as it always did, which
    /// brings the running one to the front.
    InUse,
    /// A build was refused (and marked tried): the app starts as it is.
    Refused { build: u32, why: UpdateFailure },
    /// The new bundle is in place and the lock released; `opened` says whether the new app was
    /// started (the caller exits either way).
    Installed {
        build: u32,
        target: PathBuf,
        opened: bool,
    },
}

/// The swap at launch with the blueprint's feed and key (`FEED_URL`, `UPDATE_KEY`): see
/// `launch_update`. `args` are the arguments to give the new app. With no feed or no key, or ones
/// that cannot be used, nothing is swapped in and nothing is read (R6).
pub fn apply_at_launch(
    world: &World,
    exe: Option<&Path>,
    home: &Path,
    feed: &str,
    key: &str,
    args: &[OsString],
) -> Launch {
    let Ok(Some(config)) = UpdateConfig::new(feed, key, false) else {
        return Launch::Start;
    };
    launch_update(world, exe, home, &config, &RealOps, &|target| {
        relaunch_into(target, args)
    })
}

/// Sweeps the private folders an interrupted swap left beside `target`, when there are any, under
/// the profile's lock (taken only then, so an ordinary launch does not open the store here). A lock
/// that is held means another Emblem is running, which may be mid-swap itself: nothing is swept, and
/// the launch goes on as it always did (`open_profile` finds the lock held too). Released at once.
fn sweep_beside_the_app(profile: &Path, target: &Path) {
    if !relaunch::has_leftovers_beside(target) {
        return;
    }
    if let Ok(lock) = emblem_store::Store::open(profile) {
        relaunch::sweep_leftovers_beside(target);
        drop(lock);
    }
}

/// The swap at launch (see the module docs): only in the real world, from an installed bundle, and
/// only when a build is staged (with none staged, only the sweep of `sweep_beside_the_app`).
/// **Under the profile's lock**, the very one `open_profile` takes (redb's file lock): a running Emblem holds it for its whole life, and so a swap can never happen
/// under a live session, and a stage that session is writing is never marked or removed by a second
/// process. When the lock is held `Launch::InUse` is returned and nothing at all is done about
/// updates. The lock is **released before** the new app is opened (`open`): a new process that found
/// it held would only bring this exiting one to the front and start nothing.
pub fn launch_update(
    world: &World,
    exe: Option<&Path>,
    home: &Path,
    config: &UpdateConfig,
    ops: &dyn relaunch::Ops,
    open: &dyn Fn(&Path) -> std::io::Result<()>,
) -> Launch {
    let Some(target) = swappable_bundle(world, exe) else {
        return Launch::Start;
    };
    let profile = emblem_store::profile_dir(home, world);
    let updates = staged::updates_dir(&profile);
    // Most launches have nothing staged: they look at two folder listings and go on. Nothing staged
    // is also the usual state after a swap that could not keep the old bundle (only the `.tried`
    // mark is left), which left a private folder beside the app: it is swept here, under the lock.
    if !relaunch::has_staged(&updates) {
        sweep_beside_the_app(&profile, &target);
        return Launch::Start;
    }
    let Some((version, build)) = bundle_facts(&target) else {
        return Launch::Start;
    };
    let os = crate::platform::sys::os::os_version().unwrap_or(OsVersion {
        major: 0,
        minor: 0,
        patch: 0,
    });
    let running = Running { version, build, os };
    let install = Install {
        target: &target,
        updates: &updates,
        trust: config.trust(),
        running: &running,
    };
    // The profile's lock, the one `open_profile` takes. Held: another Emblem is running, so nothing
    // at all is done about updates. A profile that cannot be opened is none of the updater's business.
    // Not covered (Task 15, documented, not fixed): this is the real world's lock only. An Emblem
    // the person started from the installed bundle in a test world (`--world NAME`) holds its own
    // world's lock, so this launch can swap the bundle under it (`docs/emblem/updates.md`: run a test
    // world from a copy of the app).
    let lock = match emblem_store::Store::open(&profile) {
        Ok(store) => store,
        Err(emblem_store::StoreError::Locked) => return Launch::InUse,
        Err(_) => return Launch::Start,
    };
    let applied = relaunch::apply_staged(&install, ops);
    // Released before anything is opened, and before the app goes on to take it itself.
    drop(lock);
    match applied {
        Applied::Nothing => Launch::Start,
        Applied::Refused { build, why } => Launch::Refused { build, why },
        Applied::Installed { build } => {
            let opened = open(&target).is_ok();
            Launch::Installed {
                build,
                target,
                opened,
            }
        }
    }
}

/// Opens the new bundle with `args` (the arguments this process was started with) once this process
/// has gone: the caller exits right after.
pub fn relaunch_into(target: &Path, args: &[OsString]) -> std::io::Result<()> {
    relaunch::relaunch(target, args)
}

/// How this copy of Emblem opens itself again (**Restart now**, `Browser::restart`): the bundle it runs
/// from and the arguments it was started with. The new process is the ordinary launch, so in the real
/// world it is the one that installs a staged update (`apply_at_launch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restart {
    bundle: PathBuf,
    args: Vec<OsString>,
}

impl Restart {
    /// `None` for anything but an installed app: a build in `target/`, an unbundled binary, and
    /// Windows, which has no updater yet (#26).
    pub fn of(exe: Option<&Path>, args: Vec<OsString>) -> Option<Restart> {
        let bundle = exe
            .filter(|e| is_installed_app(e))
            .and_then(relaunch::bundle_path)?;
        Some(Restart { bundle, args })
    }

    /// Leaves the command that opens the app once this process has gone. The caller quits then, and
    /// must not when this failed.
    pub fn start(&self) -> std::io::Result<()> {
        relaunch::reopen_after_exit(&self.bundle, &self.args)
    }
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

    /// The purpose every request is made under (R2): https and the feed's host, redirects to the
    /// blueprint's asset hosts (GitHub's CDN, ADR-008). A test world in a
    /// debug build (`UpdateConfig::loopback_http`) gets the loopback seam instead: http, that one
    /// port. In a release build that arm does not exist, so the real purpose is always the one used.
    pub fn purpose(&self) -> Purpose {
        #[cfg(debug_assertions)]
        if self.config.loopback_http() {
            return Purpose::UpdateTestLoopback {
                port: self.config.feed().port_or_known_default().unwrap_or(0),
                asset_hosts: TEST_ASSET_HOSTS,
            };
        }
        Purpose::Update {
            feed_host: self.config.feed().host_str().unwrap_or_default().to_owned(),
            asset_hosts: emblem_blueprint::UPDATE_ASSET_HOSTS,
        }
    }
}

/// The loopback seam's stand-in for GitHub's download CDN: a test world's feed on `127.0.0.1` may
/// be redirected to `localhost` on the same port, by the same rule as the real purpose's redirect
/// to `emblem_blueprint::UPDATE_ASSET_HOSTS` (ADR-008). Debug builds only, like the seam.
#[cfg(debug_assertions)]
pub const TEST_ASSET_HOSTS: &[&str] = &["localhost"];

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

/// How long a stage may run in all (the signature, the download, then the checks): past it the job
/// stops after the download, reports a timeout and leaves nothing. It covers the download's own limit
/// (`emblem_net::FILE_TIMEOUT`, 10 minutes) with room to spare, and the engine waits clearly longer
/// (`INSTALL_TIMEOUT_MS`, 20 minutes), so the engine never reports a failure for a stage that then
/// finishes: what is left to run after the download (verify, a dry-run unpack, `codesign`) is bounded
/// by the disk, and the engine's margin is for that.
pub const STAGE_BUDGET: Duration = Duration::from_secs(15 * 60);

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
    stage_within(fetcher, rt, offer, auto, STAGE_BUDGET)
}

/// `stage` with `budget` for the whole job (see `STAGE_BUDGET`).
pub fn stage_within(
    fetcher: &Fetcher<'_>,
    rt: &Runtime,
    offer: &Offer,
    auto: bool,
    budget: Duration,
) -> Result<u32, UpdateFailure> {
    let deadline = Instant::now() + budget;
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
    if Instant::now() > deadline {
        staging.discard();
        return Err(UpdateFailure::Timeout);
    }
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

    /// `plan` for a test, with the macOS and the writable folder given, and the rest named.
    fn plan_for(
        world: &World,
        feed: &str,
        key: &str,
        bundle: Option<(String, u32)>,
        injected: Option<&UpdateInjection>,
    ) -> Setup {
        plan(&Inputs {
            world,
            feed,
            key,
            bundle,
            injected,
            os: os(),
            fallback_version: "0.1.0",
            can_apply: true,
        })
    }

    /// Updates are off when there is no feed or no key: the off path is tested with its own empty
    /// strings, never the blueprint's (which the owner fills).
    #[test]
    fn empty_constants_mean_updates_are_off() {
        let setup = plan_for(&real(), "", "", Some(("0.1.0".to_owned(), 1_000)), None);
        assert_eq!(setup.config, None);
        assert_eq!(setup.problem, None);
        assert_eq!(setup.running.build, 1_000);
        assert_eq!(setup.running.version, "0.1.0");
    }

    /// The guard on what the owner fills in (the reviewer's I6): the blueprint's two constants are
    /// either both empty (updates off: this build) or both usable, never half-done and never a typo.
    /// A filled but unusable constant (a mistyped key, `http://`, a query string, only one of the two)
    /// would ship a build that can never update itself: every copy would need a reinstall by hand.
    /// Run this (`cargo test -p emblem`) after filling them, before building the release.
    #[test]
    fn the_blueprints_constants_are_both_empty_or_both_usable() {
        let (feed, key) = (emblem_blueprint::FEED_URL, emblem_blueprint::UPDATE_KEY);
        let made = UpdateConfig::new(feed, key, false);
        if feed.trim().is_empty() && key.trim().is_empty() {
            assert_eq!(made, Ok(None), "both empty is updates off");
            return;
        }
        assert!(
            !feed.trim().is_empty() && !key.trim().is_empty(),
            "FEED_URL and UPDATE_KEY are filled together or not at all"
        );
        let config = made
            .unwrap_or_else(|e| panic!("the blueprint's feed and key are not usable: {e}"))
            .expect("both are filled, so there is a config");
        assert_eq!(config.feed().scheme(), "https", "the feed must be https");
        assert!(config.signature_url().is_some());
        assert!(!config.loopback_http());
    }

    #[test]
    fn updates_are_on_only_for_an_installed_bundle_with_a_feed_and_a_key() {
        let key = key();
        let bundle = Some(("0.1.0".to_owned(), 1_000));
        // Both filled, installed: on.
        let on = plan_for(&real(), FEED, &key, bundle.clone(), None);
        assert_eq!(on.config.as_ref().map(|c| c.feed().as_str()), Some(FEED));
        // Either empty: off.
        for (feed, key) in [("", key.as_str()), (FEED, ""), ("", "")] {
            let off = plan_for(&real(), feed, key, bundle.clone(), None);
            assert_eq!(off.config, None, "{feed:?} {key:?}");
        }
        // Not a bundle: off, with build 0 (a development build has no build number).
        let dev = plan_for(&real(), FEED, &key, None, None);
        assert_eq!(dev.config, None);
        assert_eq!(dev.running.build, 0);
        // A feed or key that cannot be used is an error to log, never a guess.
        let bad_feed = plan_for(&real(), "http://x.test/a", &key, bundle.clone(), None);
        assert_eq!(
            (bad_feed.config, bad_feed.problem),
            (None, Some(ConfigError::BadFeed))
        );
        let bad_key = plan_for(&real(), FEED, "not a key", bundle, None);
        assert_eq!(
            (bad_key.config, bad_key.problem),
            (None, Some(ConfigError::BadKey))
        );
    }

    /// The reviewer's I2: where the app's folder cannot be written an update could never be swapped in,
    /// so the plan keeps the config (a check may still show that a newer version exists) and says it
    /// cannot apply here; the engine then refuses Install and never downloads.
    #[test]
    fn an_app_in_a_folder_it_cannot_write_cannot_apply_an_update() {
        let key = key();
        let bundle = Some(("0.1.0".to_owned(), 1_000));
        let ask = |can_apply| {
            plan(&Inputs {
                world: &real(),
                feed: FEED,
                key: &key,
                bundle: bundle.clone(),
                injected: None,
                os: os(),
                fallback_version: "0.1.0",
                can_apply,
            })
        };
        let writable = ask(true);
        assert!(writable.config.is_some() && writable.apply_here);
        let locked = ask(false);
        assert!(locked.config.is_some(), "a check may still happen");
        assert!(!locked.apply_here);
        // And with updates off it says the same (it changes nothing there).
        let off = plan(&Inputs {
            world: &real(),
            feed: "",
            key: "",
            bundle,
            injected: None,
            os: os(),
            fallback_version: "0.1.0",
            can_apply: false,
        });
        assert!(off.config.is_none() && !off.apply_here);
    }

    #[test]
    fn a_test_world_never_reads_the_blueprints_feed() {
        let key = key();
        let bundle = Some(("0.1.0".to_owned(), 1_000));
        // R9: a test world with the real feed and key filled in still has none.
        let setup = plan_for(&named("t1"), FEED, &key, bundle.clone(), None);
        assert_eq!(setup.config, None);
        // Its own, injected: loopback http is allowed for it in a debug build only.
        let injected = injection("http://127.0.0.1:8123/appcast.json", &key);
        let setup = plan_for(&named("t1"), "", "", bundle, Some(&injected));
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
        let ignored = plan_for(
            &real(),
            FEED,
            &key,
            Some(("0.1.0".to_owned(), 1_000)),
            Some(&injected),
        );
        assert_eq!(
            ignored.config.map(|c| c.feed().as_str().to_owned()),
            Some(FEED.to_owned())
        );
        assert_eq!(ignored.running.build, 1_000);
    }

    /// The reviewer's minor 8: the loopback seam is for an `http` feed on loopback only. An injected
    /// `https` feed is an ordinary one: no seam, and the purpose is the real https-only `Update`.
    #[test]
    fn an_injected_https_feed_does_not_open_the_loopback_seam() {
        let key = key();
        for (feed, seam) in [
            ("http://127.0.0.1:8123/appcast.json", true),
            ("http://localhost:8123/appcast.json", true),
            ("https://updates.emblem.test/appcast.json", false),
            ("https://127.0.0.1:8123/appcast.json", false),
        ] {
            let injected = injection(feed, &key);
            let setup = plan_for(&named("t1"), "", "", None, Some(&injected));
            let Some(config) = setup.config else {
                // A release build has no seam: the http ones are refused, the https ones are fine.
                assert!(!cfg!(debug_assertions) && seam, "{feed}");
                continue;
            };
            assert_eq!(
                config.loopback_http(),
                seam && cfg!(debug_assertions),
                "{feed}"
            );
            let rt = Runtime::new(config, setup.running, PathBuf::from("/nonexistent"));
            let uses_seam = !matches!(rt.purpose(), Purpose::Update { .. });
            assert_eq!(uses_seam, seam && cfg!(debug_assertions), "{feed}");
        }
    }

    /// The swap runs only in the real world from an installed bundle: never in a test world, never
    /// from an unbundled binary, never from a debug build's `target/` (R9: nothing in a test may
    /// touch a real bundle). macOS `.app` bundle layout only (Windows updater lands in P7 W6).
    #[test]
    #[cfg(target_os = "macos")]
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
    #[cfg(unix)]
    fn whether_an_update_can_apply_is_decided_by_the_apps_folder() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("Applications");
        let exe = apps.join("Emblem.app/Contents/MacOS/emblem");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert!(can_apply_here(&real(), Some(&exe)));
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o555)).unwrap();
        let locked = can_apply_here(&real(), Some(&exe));
        // A test world and an unbundled binary have no swap to decide for.
        let test_world = can_apply_here(&named("t1"), Some(&exe));
        let unbundled = can_apply_here(&real(), Some(Path::new("/x/target/debug/emblem")));
        std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            !locked,
            "a folder the person cannot write cannot take an update"
        );
        assert!(test_world && unbundled);
        // The reviewer's N1: a folder that takes new folders but a bundle that is not the person's to
        // write (another administrator put it there) cannot be swapped either.
        let bundle = apps.join("Emblem.app");
        std::fs::set_permissions(&bundle, std::fs::Permissions::from_mode(0o555)).unwrap();
        let unwritable_bundle = can_apply_here(&real(), Some(&exe));
        std::fs::set_permissions(&bundle, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            !unwritable_bundle,
            "a bundle the person cannot write cannot be swapped, whatever its folder allows"
        );
        assert!(can_apply_here(&real(), Some(&exe)));
    }

    #[test]
    fn a_launch_with_no_feed_or_in_a_test_world_does_nothing_at_all() {
        let home = tempfile::tempdir().unwrap();
        let exe = Path::new("/Applications/Emblem.app/Contents/MacOS/emblem");
        let key = key();
        // A test world.
        assert_eq!(
            apply_at_launch(&named("t1"), Some(exe), home.path(), FEED, &key, &[]),
            Launch::Start
        );
        // The real world with no feed or no key (this build ships both empty): never swaps, never
        // even looks.
        assert_eq!(
            apply_at_launch(&real(), Some(exe), home.path(), "", "", &[]),
            Launch::Start
        );
        assert_eq!(
            apply_at_launch(&real(), Some(exe), home.path(), FEED, "", &[]),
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

    /// The engine's wait for an install must outlast anything the job can still be doing, or the
    /// engine reports "Couldn't download" and the job then stages the update after all (the next
    /// launch would install what the person was told had failed): the job's own budget is under the
    /// download's limit plus a margin, and the engine's timer is a clear margin over the job's.
    #[test]
    fn the_engine_waits_longer_than_the_job_can_run() {
        let engine = Duration::from_millis(emblem_engine::cmds::INSTALL_TIMEOUT_MS);
        assert!(
            STAGE_BUDGET > emblem_net::FILE_TIMEOUT,
            "the budget must cover the download"
        );
        assert!(
            engine >= STAGE_BUDGET + Duration::from_secs(5 * 60),
            "the engine waits {engine:?} for a job that may run {STAGE_BUDGET:?}"
        );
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

    /// Restart now (#213): only an installed app can open itself again, with the arguments it had, and a
    /// test world's copy opens the same copy (R9: nothing here names the real app).
    #[test]
    fn only_an_installed_app_can_open_itself_again() {
        let args = || vec![OsString::from("--world"), OsString::from("t1")];
        let of = |exe: &str| Restart::of(Some(Path::new(exe)), args());
        assert_eq!(Restart::of(None, args()), None);
        for exe in [
            "/w/target/debug/emblem",
            "/w/target/bundle/Emblem.app/Contents/MacOS/emblem",
            "/usr/local/bin/emblem",
        ] {
            assert_eq!(of(exe), None, "{exe}");
        }
        // The bundle the platform names: `/x/Emblem.app` on the Mac, none on Windows, which has no
        // updater yet (#26).
        let app = "/x/Emblem.app/Contents/MacOS/emblem";
        assert_eq!(
            of(app),
            relaunch::bundle_path(Path::new(app)).map(|bundle| Restart {
                bundle,
                args: args(),
            })
        );
    }
}
