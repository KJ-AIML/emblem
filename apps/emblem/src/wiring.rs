//! What joins the engine to the machine: the wall clock, the `Host` (the profile writer and the
//! replies), the `WebEngine` the engine talks to (WebKit, with the timers and the field focus
//! taken out), and the profile as it is loaded before the window opens.
//!
//! Nothing here touches GPUI: `app` turns what `AppWeb` collected into GPUI timers and focus.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use emblem_blueprint::Settings;
use emblem_domain::shield::Rule;
use emblem_domain::{History, SessionDoc};
use emblem_engine::{Capabilities, Effect, EngineError, Host, WebEngine, WebError};
use emblem_primitives::{Clock, Millis, ReplyId, SurfaceId, World};
use emblem_store::{Persisted, Record, Store, StoreError, Writer, WriterHandle};
use emblem_web_wk::WkEngine;
use futures::channel::mpsc::UnboundedSender;
use serde_json::Value;

/// The file in the profile folder that names the process holding the profile (its pid, in
/// decimal). Written once the store's lock is ours, removed on a clean quit; a second launch on
/// the same world reads it to bring the first one to the front.
pub const PID_FILE: &str = "emblem.pid";

/// The most replies kept for the script socket; the oldest goes first.
pub const MAX_REPLIES: usize = 256;

/// The longest a record waits in the writer, and the least time between two writes (ADR-001 F5:
/// one session write per second at most).
pub const WRITE_DEBOUNCE: Duration = Duration::from_secs(1);

/// One line on stderr. A failed write is ignored: there is nowhere else to report it.
pub fn log(message: &str) {
    let _ignored = writeln!(std::io::stderr(), "emblem: {message}");
}

/// The trampoline sink (`fn(&str)`, as `trampoline::set_sink` and `wk::set_sink` take).
pub fn log_panic(message: &str) {
    log(message);
}

// ---- the clock ------------------------------------------------------------------------------

/// The system's wall clock, in milliseconds since the Unix epoch. It can go backwards (see
/// `Millis`); a clock set before 1970 reads 0. The engine's layers below cannot read time, so
/// this lives in the app.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Millis {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Millis(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
    }
}

// ---- the host -------------------------------------------------------------------------------

/// The app side of the engine: records go to the profile writer, replies wait for the script
/// socket, which takes them out by id (`take_reply`). A reply can arrive before `execute` has returned
/// its `Pending` id (a timer of 0 ms, a page that answers at once), so it is kept until then.
pub struct AppHost {
    writer: Option<WriterHandle>,
    /// The answers, oldest first, at most `MAX_REPLIES`.
    replies: VecDeque<(ReplyId, Result<Value, EngineError>)>,
    pid_file: Option<PathBuf>,
    /// Told each time a reply lands, so the script socket's task wakes and answers it.
    notify: Option<UnboundedSender<()>>,
}

impl AppHost {
    pub fn new(writer: WriterHandle, pid_file: Option<PathBuf>) -> AppHost {
        AppHost {
            writer: Some(writer),
            replies: VecDeque::new(),
            pid_file,
            notify: None,
        }
    }

    /// From now on, each reply that lands also sends `()` on `notify`.
    pub fn notify_replies(&mut self, notify: UnboundedSender<()>) {
        self.notify = Some(notify);
    }

    /// The reply for `id`, taken out of the map.
    pub fn take_reply(&mut self, id: ReplyId) -> Option<Result<Value, EngineError>> {
        let at = self.replies.iter().position(|(r, _)| *r == id)?;
        self.replies.remove(at).map(|(_, v)| v)
    }

    /// Removes the pid file, then writes what is pending and stops the writer, which frees the
    /// profile's lock. The pid file goes first: once the lock is free another Emblem may take
    /// the world and write its own, which ours must not remove. Records that come after are
    /// dropped. Safe to call twice.
    pub fn shutdown(&mut self) {
        if let Some(file) = self.pid_file.take()
            && let Err(e) = std::fs::remove_file(&file)
        {
            log(&format!("{}: {e}", file.display()));
        }
        if let Some(writer) = self.writer.take()
            && let Err(e) = writer.shutdown()
        {
            log(&format!("the profile writer failed: {e}"));
        }
    }
}

impl Host for AppHost {
    fn persist(&mut self, p: Persisted<Record>) {
        if let Some(writer) = &self.writer {
            writer.submit(p);
        }
    }

    fn reply(&mut self, id: ReplyId, v: Result<Value, EngineError>) {
        if self.replies.len() >= MAX_REPLIES {
            self.replies.pop_front();
        }
        self.replies.push_back((id, v));
        if let Some(notify) = &self.notify {
            // Err only once the socket's task is gone, at shutdown.
            let _gone = notify.unbounded_send(());
        }
    }
}

// ---- the web engine -------------------------------------------------------------------------

/// What the app owes the engine after a call: the timers to start, whether the field asked
/// for the keyboard, and (test worlds) a window size.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Owed {
    pub timers: Vec<(u64, ReplyId)>,
    pub focus_field: bool,
    /// Test worlds: the window content size `window.resizeForTest` asked for, in points.
    pub resize: Option<(u32, u32)>,
}

/// The `WebEngine` the engine runs: `Effect::Timer` and `Effect::FocusField` are the app's (they
/// are kept for `app` to act on once `execute` returns), every other effect goes to the page
/// side, `P` (WebKit in the app).
pub struct AppWeb<P> {
    pub page: P,
    owed: Owed,
}

impl<P: WebEngine> AppWeb<P> {
    pub fn new(page: P) -> AppWeb<P> {
        AppWeb {
            page,
            owed: Owed::default(),
        }
    }

    /// What the last calls left for the app, taken out.
    pub fn take_owed(&mut self) -> Owed {
        std::mem::take(&mut self.owed)
    }
}

impl<P: WebEngine> WebEngine for AppWeb<P> {
    fn capabilities(&self) -> Capabilities {
        self.page.capabilities()
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        match e {
            Effect::Timer { after_ms, reply } => {
                self.owed.timers.push((*after_ms, *reply));
                Ok(None)
            }
            Effect::FocusField => {
                self.owed.focus_field = true;
                Ok(None)
            }
            Effect::ResizeWindowForTest { width, height } => {
                self.owed.resize = Some((*width, *height));
                Ok(None)
            }
            other => self.page.apply(other),
        }
    }
}

/// The web engine of the app.
pub type Web = AppWeb<WkEngine>;

// ---- the profile, before the window ----------------------------------------------------------

/// The profile as it was on disk at launch.
pub struct Profile {
    pub dir: PathBuf,
    /// Our pid file, when it could be written.
    pub pid_file: Option<PathBuf>,
    pub store: Store,
    pub settings: Settings,
    pub session: Option<SessionDoc>,
    pub history: History,
}

/// Why the profile could not be opened.
#[derive(Debug)]
pub enum OpenError {
    /// Another Emblem has this world's profile (in this folder) open.
    Locked(PathBuf),
    /// Anything else (the folder, the file).
    Failed(String),
}

/// The home folder (`$HOME`).
pub fn home() -> Result<PathBuf, OpenError> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| OpenError::Failed("HOME is not set".to_owned()))
}

/// Opens the world's profile under `home` and loads it. A part that cannot be read is logged and
/// starts empty (or at its defaults); nothing is overwritten until a change is written.
pub fn open_profile(home: &Path, world: &World, clock: &dyn Clock) -> Result<Profile, OpenError> {
    let dir = emblem_store::profile_dir(home, world);
    std::fs::create_dir_all(&dir)
        .map_err(|e| OpenError::Failed(format!("{}: {e}", dir.display())))?;
    let store = match Store::open(&dir) {
        Ok(store) => store,
        Err(StoreError::Locked) => return Err(OpenError::Locked(dir)),
        Err(e) => return Err(OpenError::Failed(format!("{}: {e}", dir.display()))),
    };
    let pid_file = write_pid_file(&dir, std::process::id())
        .map_err(|e| log(&format!("{PID_FILE}: {e}")))
        .ok();
    let settings = store.load_settings(clock).unwrap_or_else(|e| {
        log(&format!("settings: {e}; using the defaults"));
        Settings::default()
    });
    let session = store.load_session(clock).unwrap_or_else(|e| {
        log(&format!("session: {e}; starting with one blank tab"));
        None
    });
    let history = store.load_history(clock).unwrap_or_else(|e| {
        log(&format!("history: {e}; starting empty"));
        History::default()
    });
    Ok(Profile {
        dir,
        pid_file,
        store,
        settings,
        session,
        history,
    })
}

/// Writes `pid` to the pid file in `dir` (replacing a stale one) and returns its path.
pub fn write_pid_file(dir: &Path, pid: u32) -> std::io::Result<PathBuf> {
    let file = dir.join(PID_FILE);
    std::fs::write(&file, format!("{pid}\n"))?;
    Ok(file)
}

/// The pid the pid file in `dir` names, if it is there and reads as one.
pub fn read_pid_file(dir: &Path) -> Option<i32> {
    let text = std::fs::read_to_string(dir.join(PID_FILE)).ok()?;
    text.trim().parse::<i32>().ok().filter(|pid| *pid > 0)
}

/// The environment variable a test world reads extra Shield domains from (comma-separated):
/// `cargo xtask bench demo-local` blocks its fixture ad host with it. Only a test world reads it
/// (R9), and the engine ignores the rules outside a test world too.
pub const TEST_SHIELD_EXTRA: &str = "EMBLEM_TEST_SHIELD_EXTRA";

/// The block rules in `value` (`ads.localhost,tracker.test`): one per comma-separated domain that
/// the list format reads (`shield::parse`); the others are logged and dropped.
pub fn test_shield_extra(value: &str) -> Vec<Rule> {
    value
        .split(',')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .filter_map(|d| match emblem_domain::shield::parse(d) {
            Ok(rules) if rules.len() == 1 && matches!(rules[..], [Rule::Block { .. }]) => {
                rules.into_iter().next()
            }
            _ => {
                log(&format!(
                    "{TEST_SHIELD_EXTRA}: `{d}` is not a domain; skipped"
                ));
                None
            }
        })
        .collect()
}

/// The params of `session.restore`: the stored session, or one with no tabs.
pub fn restore_params(session: Option<&SessionDoc>) -> Value {
    let doc = session
        .and_then(|doc| serde_json::to_value(doc).ok())
        .unwrap_or_else(|| serde_json::json!({ "version": 1, "tabs": [] }));
    serde_json::json!({ "doc": doc })
}

/// Starts the writer over the profile's store.
pub fn spawn_writer(store: Store) -> WriterHandle {
    Writer::spawn(store, WRITE_DEBOUNCE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::TabId;

    #[test]
    fn system_clock_reads_the_wall_clock() {
        let before = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let now = SystemClock.now().0;
        let after = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis();
        assert!(u128::from(now) >= before && u128::from(now) <= after);
        // After 2020-01-01 and before 2100-01-01: milliseconds, not seconds or microseconds.
        assert!(now > 1_577_836_800_000 && now < 4_102_444_800_000, "{now}");
    }

    struct Page(Vec<Effect>);
    impl WebEngine for Page {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                content_rules: true,
                ..Capabilities::default()
            }
        }
        fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
            self.0.push(e.clone());
            Ok(Some(SurfaceId(7)))
        }
    }

    #[test]
    fn app_web_keeps_timers_and_focus_and_passes_the_rest() {
        let mut web = AppWeb::new(Page(Vec::new()));
        assert!(web.capabilities().content_rules);
        let timer = Effect::Timer {
            after_ms: 250,
            reply: ReplyId(3),
        };
        assert_eq!(web.apply(&timer), Ok(None));
        assert_eq!(web.apply(&Effect::FocusField), Ok(None));
        let resize = Effect::ResizeWindowForTest {
            width: 900,
            height: 600,
        };
        assert_eq!(web.apply(&resize), Ok(None));
        let reload = Effect::Reload { tab: TabId(1) };
        assert_eq!(web.apply(&reload), Ok(Some(SurfaceId(7))));
        assert_eq!(web.page.0, vec![reload]);
        assert_eq!(
            web.take_owed(),
            Owed {
                timers: vec![(250, ReplyId(3))],
                focus_field: true,
                resize: Some((900, 600)),
            }
        );
        assert_eq!(web.take_owed(), Owed::default());
    }

    #[test]
    fn the_pid_file_is_written_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_pid_file(dir.path()), None);
        let file = write_pid_file(dir.path(), 4242).unwrap();
        assert_eq!(file, dir.path().join(PID_FILE));
        assert_eq!(read_pid_file(dir.path()), Some(4242));
        // A stale file is replaced.
        write_pid_file(dir.path(), 77).unwrap();
        assert_eq!(read_pid_file(dir.path()), Some(77));
        // Not a pid: none.
        std::fs::write(&file, "garbage").unwrap();
        assert_eq!(read_pid_file(dir.path()), None);
        std::fs::write(&file, "0").unwrap();
        assert_eq!(read_pid_file(dir.path()), None);
    }

    #[test]
    fn the_host_keeps_the_last_replies_and_removes_its_pid_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let pid_file = write_pid_file(dir.path(), 1).unwrap();
        let mut host = AppHost::new(spawn_writer(store), Some(pid_file.clone()));
        for i in 0..300_u64 {
            host.reply(ReplyId(i), Ok(Value::Null));
        }
        assert_eq!(host.replies.len(), MAX_REPLIES);
        assert_eq!(
            host.replies.front().map(|(r, _)| *r),
            Some(ReplyId(300 - 256))
        );
        assert_eq!(host.replies.back().map(|(r, _)| *r), Some(ReplyId(299)));
        // Taken out by id, once; an evicted one is gone.
        assert_eq!(host.take_reply(ReplyId(299)), Some(Ok(Value::Null)));
        assert_eq!(host.take_reply(ReplyId(299)), None);
        assert_eq!(host.take_reply(ReplyId(0)), None);
        assert_eq!(host.replies.len(), MAX_REPLIES - 1);
        // Each reply that lands is told.
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        host.notify_replies(tx);
        host.reply(ReplyId(1000), Ok(Value::Bool(true)));
        assert_eq!(rx.try_recv().ok(), Some(()));
        assert!(rx.try_recv().is_err());
        host.shutdown();
        assert!(!pid_file.exists());
        host.shutdown();
    }

    #[test]
    fn test_shield_extra_keeps_the_domains_only() {
        let rules = test_shield_extra(" ads.localhost, ,##.ad, localhost,Tracker.Test ");
        assert_eq!(
            rules,
            [
                Rule::Block {
                    domain: "ads.localhost".to_owned()
                },
                Rule::Block {
                    domain: "tracker.test".to_owned()
                }
            ]
        );
        assert!(test_shield_extra("").is_empty());
    }

    #[test]
    fn no_session_restores_an_empty_document() {
        assert_eq!(
            restore_params(None),
            serde_json::json!({ "doc": { "version": 1, "tabs": [] } })
        );
        let doc = SessionDoc {
            version: 1,
            tabs: Vec::new(),
            selected: None,
        };
        assert_eq!(restore_params(Some(&doc))["doc"]["version"], 1);
    }
}
