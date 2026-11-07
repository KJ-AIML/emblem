//! WindowServer tests: a real `WkEngine` on real `WKWebView`s, pages from a local HTTP server
//! (`127.0.0.1`, a thread in this process; no network).
//!
//! WebKit needs the main thread and its run loop, and libtest runs `#[test]`s on worker threads,
//! so this target has `harness = false` and its own `main`. It behaves like a set of
//! `#[ignore = "needs WindowServer"]` tests: `cargo test` lists them as ignored;
//! `cargo test -p emblem-web-wk --test wk -- --ignored` (or `--include-ignored`) runs them. A
//! further argument that is not a flag runs only the tests whose name contains it. It needs a
//! logged-in GUI session.
//!
//! Without libtest there is no `cfg(test)`, so the crate's deny lints (no `unwrap`, `expect`,
//! `panic`) apply here too: checks are recorded and the exit code says whether all passed.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use block2::RcBlock;
use emblem_domain::shield::{self, RuleSet};
use emblem_engine::{Effect, WebEngine, WebEvent};
use emblem_primitives::{ReplyId, SiteUrl, SurfaceId, TabId, World};
use emblem_web_wk::{WkEngine, config, wk};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSApplication,
    NSApplicationActivationPolicy, NSBackingStoreType, NSImageView, NSTextField, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSRunLoop, NSSize, NSString, NSURL,
};
use objc2_web_kit::{WKContentRuleListStore, WKWebView};

const TESTS: &[&str] = &[
    "ua_contains_safari_token",
    "isolated_eval_not_visible_to_page",
    "private_store_is_non_persistent",
    "rules_compile_once_then_cache_hit",
    "default_shield_rules_compile",
    "crash_then_reload_same_view",
    "every_load_ends",
    "same_document_and_empty_history_loads_end",
    "screenshot_refuses_symlink",
    "sleep_and_restore",
    "dialogs_answer_once",
    "restore_blank_tab_ends_load_and_uncovers",
    "restore_after_failed_first_load_ends",
    "screenshot_does_not_write_through_hard_link",
    "destroy_during_load_emits_nothing_after",
    "rules_prune_to_one_list",
    "icon_links_collected_not_for_private",
];

const WORLD: &str = "wk-test";
const T1: TabId = TabId(1);
const T2: TabId = TabId(2);
const T3: TabId = TabId(3);

// ---- the local page server ---------------------------------------------------------------------

/// Serves every path with a small page. `/slow/…` answers after 2.5 s. The page's own script
/// sets `window.x = 1` and writes `typeof window.x` (as the page sees it) into `data-x`.
fn serve() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || answer(stream));
        }
    });
    Ok(port)
}

fn answer(mut stream: TcpStream) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) if line == "\r\n" => break,
            Ok(_) => {}
        }
    }
    let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
    if path.starts_with("/slow") {
        std::thread::sleep(Duration::from_millis(2500));
    }
    let title = path.trim_start_matches('/').replace('/', "-");
    // `/icons…` declares two icons and a stylesheet (which the collector leaves out).
    let links = if path.starts_with("/icons") {
        "<link rel=\"icon\" href=\"/i.png\" sizes=\"32x32\" type=\"image/png\">\
         <link rel=\"apple-touch-icon\" href=\"touch.png\">\
         <link rel=\"stylesheet\" href=\"/s.css\">"
    } else {
        ""
    };
    let body = format!(
        "<!doctype html><html><head><title>{title}</title>{links}</head><body>\
         <p id=\"p\">hello {title}</p><div id=\"ad\">an ad</div>\
         <script>window.x = 1; document.body.setAttribute('data-x', typeof window.x);</script>\
         </body></html>"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

// ---- the harness -------------------------------------------------------------------------------

struct Report {
    passed: usize,
    failed: usize,
}

impl Report {
    fn check(&mut self, name: &str, ok: bool, detail: impl std::fmt::Display) {
        if ok {
            self.passed += 1;
            println!("  ok    {name}  ({detail})");
        } else {
            self.failed += 1;
            println!("  FAIL  {name}  ({detail})");
        }
    }
}

struct H {
    port: u16,
    engine: WkEngine,
    rx: Receiver<WebEvent>,
    seen: Vec<WebEvent>,
    window: Retained<NSWindow>,
    /// The profile folder; `H::new`'s temporary one goes with the harness.
    dir: std::path::PathBuf,
    _keep: Option<tempfile::TempDir>,
    next_reply: u64,
}

impl H {
    fn new(mtm: MainThreadMarker, port: u16, r: &mut Report) -> Option<H> {
        let dir = match tempfile::tempdir() {
            Ok(d) => d,
            Err(e) => {
                r.check("tempdir", false, e);
                return None;
            }
        };
        let path = dir.path().to_path_buf();
        H::at(mtm, port, path, Some(dir), r)
    }

    /// A harness on the profile folder `dir` (kept alive by `keep`, or by the caller).
    fn at(
        mtm: MainThreadMarker,
        port: u16,
        dir: std::path::PathBuf,
        keep: Option<tempfile::TempDir>,
        r: &mut Report,
    ) -> Option<H> {
        let world = World::parse(WORLD).ok()?;
        let (tx, rx) = channel();
        let sink = Box::new(move |e| {
            let _gone = tx.send(e);
        });
        let engine = match WkEngine::new(&world, dir.clone(), Some("26.1".to_owned()), sink) {
            Ok(e) => e,
            Err(e) => {
                r.check("WkEngine::new", false, e);
                return None;
            }
        };
        let rect = NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(800.0, 600.0));
        // SAFETY: NSWindow's designated initializer on the main thread; the window is not
        // released when closed (it is a Retained here).
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: the window is a Retained here, so AppKit must not release it on close.
        unsafe { window.setReleasedWhenClosed(false) };
        window.orderFront(None);
        Some(H {
            port,
            engine,
            rx,
            seen: Vec::new(),
            window,
            dir,
            _keep: keep,
            next_reply: 100,
        })
    }

    fn url(&self, path: &str) -> SiteUrl {
        // A malformed URL here is a bug in the test; about:blank keeps it from panicking.
        SiteUrl::parse(&format!("http://127.0.0.1:{}{path}", self.port))
            .or_else(|_| SiteUrl::parse("about:blank"))
            .unwrap_or_else(|_| std::process::exit(2))
    }

    fn apply(&mut self, e: Effect) -> Result<Option<SurfaceId>, String> {
        self.engine.apply(&e).map_err(|e| e.to_string())
    }

    /// Makes a view for `tab` on `path`, shows it in the window, and waits for its load.
    fn open(&mut self, tab: TabId, path: &str, private: bool) -> Option<SurfaceId> {
        let url = self.url(path);
        let surface = self
            .apply(Effect::CreateView {
                tab,
                url: Some(url),
                private,
            })
            .ok()??;
        self.show(surface);
        self.wait(5000, |e| *e == WebEvent::LoadFinished { tab })?;
        Some(surface)
    }

    fn show(&self, surface: SurfaceId) {
        if let (Some(view), Some(content)) =
            (self.engine.ns_view(surface), self.window.contentView())
        {
            view.setFrame(content.bounds());
            content.addSubview(&view);
        }
    }

    fn web(&self, tab: TabId) -> Option<Retained<WKWebView>> {
        let view: Retained<NSView> = self.engine.ns_view(self.engine.surface_of(tab)?)?;
        view.downcast::<WKWebView>().ok()
    }

    /// Runs the run loop for `ms`, collecting events.
    fn spin(&mut self, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            self.step();
        }
    }

    fn step(&mut self) {
        let date = NSDate::dateWithTimeIntervalSinceNow(0.02);
        // SAFETY: reading an immutable framework constant.
        let mode = unsafe { NSDefaultRunLoopMode };
        NSRunLoop::currentRunLoop().runMode_beforeDate(mode, &date);
        while let Ok(e) = self.rx.try_recv() {
            self.seen.push(e);
        }
    }

    /// Runs the run loop until an event that `want` accepts arrives (it is taken out of `seen`),
    /// or `ms` pass.
    fn wait(&mut self, ms: u64, want: impl Fn(&WebEvent) -> bool) -> Option<WebEvent> {
        let until = Instant::now() + Duration::from_millis(ms);
        loop {
            if let Some(at) = self.seen.iter().position(&want) {
                return Some(self.seen.remove(at));
            }
            if Instant::now() >= until {
                return None;
            }
            self.step();
        }
    }

    fn until(&mut self, ms: u64, done: impl Fn(&H) -> bool) -> bool {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            if done(self) {
                return true;
            }
            self.step();
        }
        done(self)
    }

    /// Runs `script` in the isolated world of `tab` and waits for the answer.
    fn eval(&mut self, tab: TabId, script: &str) -> Result<String, String> {
        self.next_reply += 1;
        let reply = ReplyId(self.next_reply);
        self.apply(Effect::Eval {
            tab,
            script: script.to_owned(),
            reply,
        })?;
        match self.wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
        ) {
            Some(WebEvent::EvalResult { value, .. }) => value,
            _ => Err("no EvalResult in 5 s".to_owned()),
        }
    }

    fn count(&self, want: impl Fn(&WebEvent) -> bool) -> usize {
        self.seen.iter().filter(|e| want(e)).count()
    }
}

impl Drop for H {
    fn drop(&mut self) {
        for tab in 1..=9 {
            let _ = self.engine.apply(&Effect::DestroyView {
                tab: TabId(tab),
                snapshot: false,
            });
        }
        self.window.close();
    }
}

// ---- the tests ---------------------------------------------------------------------------------

fn ua_contains_safari_token(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let opened = h.open(T1, "/ua", false);
    r.check("page loads", opened.is_some(), format!("{opened:?}"));
    let ua = h.eval(T1, "navigator.userAgent");
    r.check(
        "UA ends in the Safari application name",
        ua.as_ref()
            .is_ok_and(|ua| ua.ends_with("Version/26.1 Safari/605.1.15")),
        format!("{ua:?}"),
    );
    // emblem-net sends `user_agent::full`: it must be exactly what the page sends.
    let full = emblem_domain::user_agent::full(Some("26.1"));
    r.check(
        "the whole UA is user_agent::full (emblem-net sends the same)",
        ua.as_deref() == Ok(full.as_str()),
        format!("{ua:?} vs {full:?}"),
    );
}

fn isolated_eval_not_visible_to_page(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/iso", false);
    let page_saw = h.eval(T1, "document.body.getAttribute('data-x')");
    r.check(
        "the page's own script sees window.x (control)",
        page_saw.as_deref() == Ok("number"),
        format!("{page_saw:?}"),
    );
    let isolated = h.eval(T1, "typeof x");
    r.check(
        "the isolated world does not",
        isolated.as_deref() == Ok("undefined"),
        format!("{isolated:?}"),
    );
    let dom = h.eval(T1, "document.getElementById('p').textContent");
    r.check(
        "the isolated world reads the DOM",
        dom.as_deref() == Ok("hello iso"),
        format!("{dom:?}"),
    );
    let json = h.eval(T1, "[1, true, null, {a: 'b'}]");
    r.check(
        "non-string results are JSON text",
        json.as_deref() == Ok(r#"[1,true,null,{"a":"b"}]"#),
        format!("{json:?}"),
    );
    let thrown = h.eval(T1, "throw new Error('nope')");
    r.check(
        "a throw is Err with the message",
        thrown.as_ref().is_err_and(|e| e.contains("nope")),
        format!("{thrown:?}"),
    );
}

fn private_store_is_non_persistent(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/p", false);
    h.open(T2, "/p", true);
    h.open(T3, "/p", true);
    let stores: Vec<_> = [T1, T2, T3]
        .iter()
        .filter_map(|t| h.web(*t))
        // SAFETY: property reads of live views on the main thread.
        .map(|w| unsafe { w.configuration().websiteDataStore() })
        .collect();
    r.check("three views", stores.len() == 3, stores.len());
    if stores.len() != 3 {
        return;
    }
    // SAFETY: property reads of live stores on the main thread.
    let persistent: Vec<bool> = stores.iter().map(|s| unsafe { s.isPersistent() }).collect();
    r.check(
        "the world's store persists, private ones do not",
        persistent == [true, false, false],
        format!("{persistent:?}"),
    );
    r.check(
        "each private tab has its own store",
        !std::ptr::eq(&*stores[1], &*stores[2]),
        "",
    );
    // SAFETY: a property read of a live store.
    let id = unsafe { stores[0].identifier() }.map(|u| u.UUIDString().to_string().to_lowercase());
    let want = World::parse(WORLD)
        .ok()
        .and_then(|w| config::world_store_id(&w))
        .map(|b| config::uuid_text(&b));
    r.check(
        "the test world's store is its UUIDv5",
        id.is_some() && id == want,
        format!("{id:?}"),
    );
    let set = h.eval(T2, "document.cookie = 'k=v; path=/'; document.cookie");
    let other = h.eval(T3, "document.cookie");
    let world = h.eval(T1, "document.cookie");
    r.check(
        "a private tab's cookie stays in it",
        set.as_deref() == Ok("k=v") && other.as_deref() == Ok("") && world.as_deref() == Ok(""),
        format!("set {set:?}, other private {other:?}, world {world:?}"),
    );
}

fn hide_ad_rules() -> (String, [u8; 32]) {
    let json = r##"[{"trigger":{"url-filter":".*"},"action":{"type":"css-display-none","selector":"#ad"}}]"##.to_owned();
    let hash = shield::content_rules_hash(&json);
    (json, hash)
}

fn ad_display(h: &mut H, tab: TabId) -> Result<String, String> {
    h.eval(
        tab,
        "getComputedStyle(document.getElementById('ad')).display",
    )
}

fn rules_compile_once_then_cache_hit(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Ok(dir) = tempfile::tempdir() else { return };
    let profile = dir.path().to_path_buf();
    let Some(mut h) = H::at(mtm, port, profile.clone(), None, r) else {
        return;
    };
    let (json, hash) = hide_ad_rules();
    let id = shield::rule_list_id(&hash);
    h.open(T1, "/r", false);
    let before = ad_display(&mut h, T1);
    r.check(
        "no rules: the ad shows",
        before.as_deref() == Ok("block"),
        format!("{before:?}"),
    );
    let a = h.apply(Effect::InstallRules {
        json: json.clone(),
        hash,
    });
    let b = h.apply(Effect::InstallRules {
        json: json.clone(),
        hash,
    });
    r.check(
        "both installs answer Ok(None) at once",
        a == Ok(None) && b == Ok(None),
        format!("{a:?} {b:?}"),
    );
    let installed = h.until(15000, |h| {
        h.engine.rules_installed().as_deref() == Some(id.as_str())
    });
    r.check(
        "the list is installed",
        installed,
        format!(
            "{:?}, error {:?}",
            h.engine.rules_installed(),
            h.engine.rules_error()
        ),
    );
    r.check(
        "two installs, one compile",
        h.engine.rule_compiles() == 1,
        h.engine.rule_compiles(),
    );
    // Rules apply to what loads next (a page's styles are not redone), so the open page reloads.
    let _ = h.apply(Effect::Reload { tab: T1 });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let on_page = ad_display(&mut h, T1);
    r.check(
        "the existing view got it: the ad is hidden",
        on_page.as_deref() == Ok("none"),
        format!("{on_page:?}"),
    );
    h.open(T2, "/r2", false);
    let new_view = ad_display(&mut h, T2);
    r.check(
        "a new view gets it too",
        new_view.as_deref() == Ok("none"),
        format!("{new_view:?}"),
    );

    let removed = h.apply(Effect::RemoveRules);
    let _ = h.apply(Effect::Reload { tab: T1 });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let after = ad_display(&mut h, T1);
    r.check(
        "RemoveRules takes it off",
        removed == Ok(None)
            && h.engine.rules_installed().is_none()
            && after.as_deref() == Ok("block"),
        format!("{after:?}"),
    );
    let again = h.apply(Effect::InstallRules {
        json: json.clone(),
        hash,
    });
    let back = h.until(15000, |h| h.engine.rules_installed().is_some());
    r.check(
        "installing it again is a cache hit (no compile)",
        again == Ok(None) && back && h.engine.rule_compiles() == 1,
        format!("compiles {}", h.engine.rule_compiles()),
    );
    let empty = h.apply(Effect::InstallRules {
        json: "[]".to_owned(),
        hash: shield::content_rules_hash("[]"),
    });
    r.check(
        "[] is refused, never compiled",
        empty.is_err() && h.engine.rule_compiles() == 1,
        format!("{empty:?}"),
    );
    drop(h);

    // A new engine on the same profile finds the compiled list on disk.
    let (tx, _rx) = channel();
    let second = World::parse(WORLD).ok().and_then(|w| {
        let sink = Box::new(move |e| {
            let _gone = tx.send(e);
        });
        WkEngine::new(&w, profile.clone(), None, sink).ok()
    });
    let Some(mut second) = second else {
        r.check("second engine", false, "");
        return;
    };
    let installed = second.apply(&Effect::InstallRules { json, hash });
    let until = Instant::now() + Duration::from_secs(15);
    while second.rules_installed().is_none() && Instant::now() < until {
        let date = NSDate::dateWithTimeIntervalSinceNow(0.02);
        // SAFETY: reading an immutable framework constant.
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &date);
    }
    r.check(
        "a second engine on the profile: cache hit on disk",
        installed == Ok(None) && second.rules_installed().is_some() && second.rule_compiles() == 0,
        format!("compiles {}", second.rule_compiles()),
    );
    drop(second);
    drop(dir);
}

fn default_shield_rules_compile(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let set = match RuleSet::parse(shield::DEFAULT) {
        Ok(s) => s,
        Err(e) => {
            r.check("DEFAULT parses", false, format!("{e:?}"));
            return;
        }
    };
    let json = shield::to_content_rules(&set, &BTreeSet::from(["example.com".to_owned()]));
    let hash = shield::content_rules_hash(&json);
    let id = shield::rule_list_id(&hash);
    let started = Instant::now();
    let a = h.apply(Effect::InstallRules {
        json: json.clone(),
        hash,
    });
    let done = h.until(60000, |h| {
        h.engine.rules_installed().is_some() || h.engine.rules_error().is_some()
    });
    r.check(
        "the shipped Shield list (with a paused host) compiles in WebKit",
        a == Ok(None) && done && h.engine.rules_installed().as_deref() == Some(id.as_str()),
        format!(
            "{} rules JSON {} bytes, {:?}, error {:?}, {} ms",
            set.rules.len(),
            json.len(),
            h.engine.rules_installed(),
            h.engine.rules_error(),
            started.elapsed().as_millis()
        ),
    );
    r.check(
        "it was a real compile",
        h.engine.rule_compiles() == 1,
        h.engine.rule_compiles(),
    );
    let opened = h.open(T1, "/shield", false);
    r.check("a page loads under it", opened.is_some(), "");
}

fn crash_then_reload_same_view(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    r.check(
        "caps: kill_for_test in a test world",
        h.engine.capabilities().kill_for_test,
        format!("{:?}", h.engine.capabilities()),
    );
    let surface = h.open(T1, "/crash", false);
    h.seen.clear();
    let killed = h.apply(Effect::KillContentForTest { tab: T1 });
    let crashed = h.wait(5000, |e| *e == WebEvent::ContentCrashed { tab: T1 });
    r.check(
        "kill -> ContentCrashed",
        killed == Ok(None) && crashed.is_some(),
        format!("{killed:?}"),
    );
    h.spin(300);
    r.check(
        "no LoadFinished for the dead page",
        h.count(|e| matches!(e, WebEvent::LoadFinished { .. })) == 0,
        format!("{:?}", h.seen),
    );
    let reload = h.apply(Effect::Reload { tab: T1 });
    let finished = h.wait(8000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "Reload on the same view -> LoadFinished",
        reload == Ok(None) && finished.is_some(),
        format!("{reload:?}"),
    );
    r.check("the same surface", h.engine.surface_of(T1) == surface, "");
    let alive = h.eval(T1, "document.title");
    r.check(
        "the page is back",
        alive.as_deref() == Ok("crash"),
        format!("{alive:?}"),
    );

    // A crash in the middle of a load: the crash ends it, no LoadFinished follows.
    let slow = h.url("/slow/crash");
    let _ = h.apply(Effect::Navigate { tab: T1, url: slow });
    h.spin(300);
    h.seen.clear();
    let killed = h.apply(Effect::KillContentForTest { tab: T1 });
    let crashed = h.wait(5000, |e| *e == WebEvent::ContentCrashed { tab: T1 });
    h.spin(3000);
    r.check(
        "a crash during a load: ContentCrashed, then no LoadFinished",
        killed == Ok(None)
            && crashed.is_some()
            && h.count(|e| {
                matches!(
                    e,
                    WebEvent::LoadFinished { .. } | WebEvent::ContentCrashed { .. }
                )
            }) == 0,
        format!("{:?}", h.seen),
    );
    let reload = h.apply(Effect::Reload { tab: T1 });
    let finished = h.wait(8000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "and a Reload after it ends",
        reload == Ok(None) && finished.is_some(),
        format!("{:?}", h.seen),
    );
}

fn every_load_ends(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/start", false);
    h.seen.clear();
    let slow = h.url("/slow/first");
    let fast = h.url("/fast/second");
    let a = h.apply(Effect::Navigate {
        tab: T1,
        url: slow.clone(),
    });
    h.spin(300);
    let b = h.apply(Effect::Navigate {
        tab: T1,
        url: fast.clone(),
    });
    let first = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    // Past the slow page's 2.5 s, so a late report of the first load would be seen.
    h.spin(3500);
    let extra = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "two loads, the first superseded: exactly one LoadFinished",
        a == Ok(None) && b == Ok(None) && first.is_some() && extra == 0,
        format!("first {first:?}, extra {extra}, events {:?}", h.seen),
    );
    let committed_slow = h.count(|e| matches!(e, WebEvent::Committed { url, .. } if *url == slow));
    let committed_fast = h.count(|e| matches!(e, WebEvent::Committed { url, .. } if *url == fast));
    r.check(
        "only the second load committed",
        committed_slow == 0 && committed_fast == 1,
        format!("slow {committed_slow}, fast {committed_fast}"),
    );
    let title = h.count(|e| matches!(e, WebEvent::Title { title, .. } if title == "fast-second"));
    r.check("its Title arrived", title == 1, title);
    let unreachable = SiteUrl::parse("http://127.0.0.1:9/nothing-listens");
    if let Ok(url) = unreachable {
        h.seen.clear();
        let _ = h.apply(Effect::Navigate { tab: T1, url });
        let failed = h.wait(10000, |e| *e == WebEvent::LoadFinished { tab: T1 });
        h.spin(1000);
        let more = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
        r.check(
            "a load that fails ends in exactly one LoadFinished",
            failed.is_some() && more == 0,
            format!("{more} more, {:?}", h.seen),
        );
    }
}

fn same_document_and_empty_history_loads_end(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/doc", false);
    h.seen.clear();
    let back = h.apply(Effect::Back { tab: T1 });
    h.step();
    r.check(
        "Back with nowhere to go: LoadFinished at once",
        back == Ok(None) && h.count(|e| *e == WebEvent::LoadFinished { tab: T1 }) == 1,
        format!("{:?}", h.seen),
    );
    let fwd = h.apply(Effect::Forward { tab: T1 });
    h.step();
    r.check(
        "Forward with nowhere to go: LoadFinished at once",
        fwd == Ok(None) && h.count(|e| *e == WebEvent::LoadFinished { tab: T1 }) == 2,
        format!("{:?}", h.seen),
    );
    h.seen.clear();
    let frag = h.url("/doc#below");
    let nav = h.apply(Effect::Navigate { tab: T1, url: frag });
    let done = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "a fragment Navigate ends in LoadFinished and commits nothing",
        nav == Ok(None)
            && done.is_some()
            && h.count(|e| matches!(e, WebEvent::Committed { .. })) == 0,
        format!("{done:?} {:?}", h.seen),
    );
    h.seen.clear();
    let _ = h.eval(T1, "history.pushState({}, '', '/doc/pushed'); 1");
    h.spin(300);
    r.check(
        "a page's pushState sends no Committed and no LoadFinished",
        h.count(|e| {
            matches!(
                e,
                WebEvent::Committed { .. } | WebEvent::LoadFinished { .. }
            )
        }) == 0,
        format!("{:?}", h.seen),
    );
    let none = h.apply(Effect::Navigate {
        tab: T9,
        url: h.url("/x"),
    });
    r.check(
        "a tab without a view is an error",
        none.is_err(),
        format!("{none:?}"),
    );
}

const T9: TabId = TabId(9);

fn screenshot_refuses_symlink(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/shot", false);
    let folder = h.dir.join("screenshots");
    let target = h.dir.join("target.txt");
    let made = std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(&target, b"keep"))
        .and_then(|()| std::os::unix::fs::symlink(&target, folder.join("x.png")));
    r.check("set up the link", made.is_ok(), format!("{made:?}"));
    let shot = |h: &mut H, name: &str, reply: u64| {
        let applied = h.apply(Effect::Screenshot {
            tab: T1,
            name: name.to_owned(),
            reply: ReplyId(reply),
        });
        let done = h.wait(
            8000,
            |e| matches!(e, WebEvent::ScreenshotDone { reply: r, .. } if *r == ReplyId(reply)),
        );
        (applied, done)
    };
    let (applied, done) = shot(&mut h, "x.png", 1);
    r.check(
        "a link in the way: ok:false",
        applied == Ok(None)
            && done
                == Some(WebEvent::ScreenshotDone {
                    reply: ReplyId(1),
                    ok: false,
                }),
        format!("{applied:?} {done:?}"),
    );
    let kept = std::fs::read(&target);
    r.check(
        "the link's target is untouched",
        kept.as_deref().ok() == Some(&b"keep"[..]),
        "",
    );
    let (applied, done) = shot(&mut h, "ok.png", 2);
    let png = std::fs::read(folder.join("ok.png")).unwrap_or_default();
    r.check(
        "a free name: ok:true and a PNG",
        applied == Ok(None)
            && done
                == Some(WebEvent::ScreenshotDone {
                    reply: ReplyId(2),
                    ok: true,
                })
            && png.starts_with(b"\x89PNG\r\n\x1a\n"),
        format!("{done:?}, {} bytes", png.len()),
    );
    let bad = h.apply(Effect::Screenshot {
        tab: T1,
        name: "../x.png".to_owned(),
        reply: ReplyId(3),
    });
    r.check("a path is refused", bad.is_err(), format!("{bad:?}"));
}

fn sleep_and_restore(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let first = h.open(T1, "/one", false);
    let _ = h.apply(Effect::Navigate {
        tab: T1,
        url: h.url("/two"),
    });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let slept = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: true,
    });
    let gone = first.is_some_and(|s| h.engine.ns_view(s).is_none());
    r.check(
        "DestroyView {snapshot} drops the view",
        slept == Ok(None) && gone,
        format!("{slept:?}"),
    );
    let pictured = h.until(5000, |h| h.engine.sleep_snapshot(T1).is_some());
    r.check("the sleep snapshot arrives", pictured, "");
    h.seen.clear();
    let restored = h.apply(Effect::RestoreView { tab: T1 });
    let new = restored.clone().ok().flatten();
    if let Some(s) = new {
        h.show(s);
    }
    r.check(
        "RestoreView answers a new surface",
        new.is_some() && new != first,
        format!("{restored:?} vs {first:?}"),
    );
    let loaded = h.wait(8000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    h.spin(500);
    let more = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
    let href = h.eval(T1, "location.pathname");
    r.check(
        "the restored page loads where it was, one LoadFinished",
        loaded.is_some() && more == 0 && href.as_deref() == Ok("/two"),
        format!("{href:?} {:?}", h.seen),
    );
    r.check("the cover is gone after the load", !has_cover(&h, T1), "");
    // SAFETY: a property read of a live view on the main thread.
    let can_back = h.web(T1).is_some_and(|w| unsafe { w.canGoBack() });
    r.check("with its history", can_back, "");
    r.check(
        "the snapshot is forgotten once woken",
        h.engine.sleep_snapshot(T1).is_none(),
        "",
    );
    let _ = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: true,
    });
    let forgot = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    let nothing = h.apply(Effect::RestoreView { tab: T1 });
    r.check(
        "DestroyView without snapshot forgets: RestoreView is Err",
        forgot == Ok(None) && nothing.is_err(),
        format!("{nothing:?}"),
    );
    let missing = h.apply(Effect::DestroyView {
        tab: T9,
        snapshot: false,
    });
    r.check("DestroyView of no view is Ok", missing == Ok(None), "");
}

/// Is a restore cover (an `NSImageView`) over `tab`'s page?
fn has_cover(h: &H, tab: TabId) -> bool {
    h.web(tab).is_some_and(|w| {
        w.subviews()
            .iter()
            .any(|v| v.downcast_ref::<NSImageView>().is_some())
    })
}

/// Puts `tab` to sleep (waiting for its picture, so a restore has a cover to show), restores it,
/// and reports the restore's load: one `LoadFinished`, no cover left.
fn sleep_and_wake(h: &mut H, r: &mut Report, what: &str) {
    let slept = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: true,
    });
    let pictured = h.until(5000, |h| h.engine.sleep_snapshot(T1).is_some());
    h.seen.clear();
    let restored = h.apply(Effect::RestoreView { tab: T1 });
    if let Ok(Some(s)) = restored {
        h.show(s);
    }
    let covered_at_first = has_cover(h, T1);
    let ended = h.wait(3000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    h.spin(1000);
    let more = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        &format!("{what}: RestoreView ends its load once"),
        slept == Ok(None) && matches!(restored, Ok(Some(_))) && ended.is_some() && more == 0,
        format!("{restored:?}, picture {pictured}, {:?}", h.seen),
    );
    r.check(
        &format!("{what}: no cover left"),
        !has_cover(h, T1),
        format!("cover right after RestoreView: {covered_at_first}"),
    );
}

fn restore_blank_tab_ends_load_and_uncovers(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let surface = h.apply(Effect::CreateView {
        tab: T1,
        url: None,
        private: false,
    });
    if let Ok(Some(s)) = surface {
        h.show(s);
    }
    h.spin(300);
    sleep_and_wake(&mut h, r, "a blank tab");
}

fn restore_after_failed_first_load_ends(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let url = SiteUrl::parse("http://127.0.0.1:9/nothing-listens").ok();
    let surface = h.apply(Effect::CreateView {
        tab: T1,
        url,
        private: false,
    });
    if let Ok(Some(s)) = surface {
        h.show(s);
    }
    let failed = h.wait(10000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "the first load fails and ends",
        failed.is_some(),
        format!("{surface:?}"),
    );
    sleep_and_wake(&mut h, r, "after a failed first load");
}

fn screenshot_does_not_write_through_hard_link(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/hard", false);
    let folder = h.dir.join("screenshots");
    let outside = h.dir.join("outside.txt");
    let made = std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(&outside, b"keep"))
        .and_then(|()| std::fs::hard_link(&outside, folder.join("x.png")));
    r.check("set up the hard link", made.is_ok(), format!("{made:?}"));
    let applied = h.apply(Effect::Screenshot {
        tab: T1,
        name: "x.png".to_owned(),
        reply: ReplyId(7),
    });
    let done = h.wait(
        8000,
        |e| matches!(e, WebEvent::ScreenshotDone { reply, .. } if *reply == ReplyId(7)),
    );
    let png = std::fs::read(folder.join("x.png")).unwrap_or_default();
    r.check(
        "the screenshot succeeds with a PNG at x.png",
        applied == Ok(None)
            && done
                == Some(WebEvent::ScreenshotDone {
                    reply: ReplyId(7),
                    ok: true,
                })
            && png.starts_with(b"\x89PNG\r\n\x1a\n"),
        format!("{done:?}, {} bytes", png.len()),
    );
    let kept = std::fs::read(&outside);
    r.check(
        "the file outside is unchanged",
        kept.as_deref().ok() == Some(&b"keep"[..]),
        format!("{kept:?}"),
    );
}

fn destroy_during_load_emits_nothing_after(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/before", false);
    let _ = h.apply(Effect::Navigate {
        tab: T1,
        url: h.url("/slow/destroyed"),
    });
    h.spin(300);
    h.seen.clear();
    let destroyed = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    // Past the slow page's 2.5 s.
    h.spin(3500);
    r.check(
        "DestroyView during a load: no event for the tab after it",
        destroyed == Ok(None) && h.seen.is_empty(),
        format!("{:?}", h.seen),
    );
}

/// The Shield lists in the rule store of `profile`, sorted.
fn stored_lists(profile: &std::path::Path) -> Option<Vec<String>> {
    let mtm = MainThreadMarker::new()?;
    let dir = profile.join(emblem_web_wk::RULE_STORE);
    let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(dir.to_str()?), true);
    // SAFETY: a class method with a live file URL, on the main thread.
    let store = unsafe { WKContentRuleListStore::storeWithURL(Some(&url), mtm) }?;
    let found: Rc<RefCell<Option<Vec<String>>>> = Rc::default();
    let into = found.clone();
    let block = RcBlock::new(move |ids: *mut NSArray<NSString>| {
        wk::guard(|| {
            // SAFETY: WebKit passes a valid array or nil, alive for the call.
            let ids = unsafe { ids.as_ref() };
            let mut list: Vec<String> = ids
                .map(|ids| ids.iter().map(|i| i.to_string()).collect())
                .unwrap_or_default();
            list.retain(|i| i.starts_with("emblem-shield-"));
            list.sort();
            *into.borrow_mut() = Some(list);
        })
    });
    // SAFETY: a live store and handler on the main thread; WebKit copies the handler.
    unsafe { store.getAvailableContentRuleListIdentifiers(Some(&block)) };
    let until = Instant::now() + Duration::from_secs(5);
    while found.borrow().is_none() && Instant::now() < until {
        let date = NSDate::dateWithTimeIntervalSinceNow(0.02);
        // SAFETY: reading an immutable framework constant.
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &date);
    }
    found.borrow_mut().take()
}

fn rules_prune_to_one_list(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let profile = h.dir.clone();
    let (json_a, hash_a) = hide_ad_rules();
    let json_b = r##"[{"trigger":{"url-filter":".*"},"action":{"type":"css-display-none","selector":"#p"}}]"##.to_owned();
    let hash_b = shield::content_rules_hash(&json_b);
    let (id_a, id_b) = (shield::rule_list_id(&hash_a), shield::rule_list_id(&hash_b));
    let _ = h.apply(Effect::InstallRules {
        json: json_a,
        hash: hash_a,
    });
    let a = h.until(15000, |h| {
        h.engine.rules_installed().as_deref() == Some(id_a.as_str())
    });
    let after_a = stored_lists(&profile);
    r.check(
        "after the first install the store holds it",
        a && after_a.as_deref() == Some(&[id_a.clone()][..]),
        format!("{after_a:?}"),
    );
    let _ = h.apply(Effect::InstallRules {
        json: json_b,
        hash: hash_b,
    });
    let b = h.until(15000, |h| {
        h.engine.rules_installed().as_deref() == Some(id_b.as_str())
    });
    let mut after_b = None;
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        after_b = stored_lists(&profile);
        if after_b.as_deref() == Some(&[id_b.clone()][..]) {
            break;
        }
        h.spin(100);
    }
    r.check(
        "a second, different install leaves only that list stored",
        b && after_b.as_deref() == Some(&[id_b.clone()][..]),
        format!("{after_b:?}, compiles {}", h.engine.rule_compiles()),
    );
}

/// Every text of the text fields under `view`.
fn texts(view: &NSView, out: &mut Vec<String>) {
    if let Some(field) = view.downcast_ref::<NSTextField>() {
        out.push(field.stringValue().to_string());
    }
    for sub in view.subviews() {
        texts(&sub, out);
    }
}

fn dialogs_answer_once(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/dlg", false);
    let cases = [
        (
            "alert('hi'); 'after'",
            NSAlertFirstButtonReturn,
            "after",
            "hi",
        ),
        (
            "confirm('sure?')",
            NSAlertFirstButtonReturn,
            "true",
            "sure?",
        ),
        (
            "confirm('sure?')",
            NSAlertSecondButtonReturn,
            "false",
            "sure?",
        ),
        (
            "prompt('name?', 'abc')",
            NSAlertFirstButtonReturn,
            "abc",
            "name?",
        ),
        (
            "prompt('name?', 'abc')",
            NSAlertSecondButtonReturn,
            "null",
            "name?",
        ),
    ];
    for (n, (script, button, want, message)) in cases.into_iter().enumerate() {
        let reply = ReplyId(500 + u64::try_from(n).unwrap_or(0));
        let applied = h.apply(Effect::Eval {
            tab: T1,
            script: script.to_owned(),
            reply,
        });
        let shown = h.until(3000, |h| h.window.attachedSheet().is_some());
        let mut seen = Vec::new();
        if let Some(sheet) = h.window.attachedSheet() {
            if let Some(content) = sheet.contentView() {
                texts(&content, &mut seen);
            }
            h.window.endSheet_returnCode(&sheet, button);
        }
        let answer = h.wait(
            3000,
            |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
        );
        let named = seen.iter().any(|t| t == "127.0.0.1 says") && seen.iter().any(|t| t == message);
        r.check(
            &format!("{script}: a sheet naming the site, answered once"),
            applied == Ok(None)
                && shown
                && named
                && answer
                    == Some(WebEvent::EvalResult {
                        reply,
                        value: Ok(want.to_owned()),
                    }),
            format!("{answer:?}, texts {seen:?}"),
        );
    }
}

fn icon_links_collected_not_for_private(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/icons/page", false);
    let got = h.wait(
        5000,
        |e| matches!(e, WebEvent::IconLinks { tab, .. } if *tab == T1),
    );
    let (page, hrefs): (Option<String>, Vec<String>) = match &got {
        Some(WebEvent::IconLinks { page, links, .. }) => (
            Some(page.as_str().to_owned()),
            links.iter().map(|l| l.href.as_str().to_owned()).collect(),
        ),
        _ => (None, Vec::new()),
    };
    r.check(
        "the report names the page it read",
        page.as_deref() == Some(h.url("/icons/page").as_str()),
        format!("{page:?}"),
    );
    let want = [h.url("/i.png"), h.url("/icons/touch.png")]
        .map(|u| u.as_str().to_owned())
        .to_vec();
    r.check(
        "after the load, the page's icon links (resolved), not its stylesheet",
        hrefs == want,
        format!("{got:?}"),
    );
    // A private tab's page is never asked.
    h.open(T2, "/icons/private", true);
    h.spin(1000);
    let private = h.count(|e| matches!(e, WebEvent::IconLinks { tab, .. } if *tab == T2));
    r.check("no IconLinks for a private tab", private == 0, private);
}

fn run(name: &str, mtm: MainThreadMarker, port: u16, r: &mut Report) {
    match name {
        "ua_contains_safari_token" => ua_contains_safari_token(mtm, port, r),
        "isolated_eval_not_visible_to_page" => isolated_eval_not_visible_to_page(mtm, port, r),
        "private_store_is_non_persistent" => private_store_is_non_persistent(mtm, port, r),
        "rules_compile_once_then_cache_hit" => rules_compile_once_then_cache_hit(mtm, port, r),
        "default_shield_rules_compile" => default_shield_rules_compile(mtm, port, r),
        "crash_then_reload_same_view" => crash_then_reload_same_view(mtm, port, r),
        "every_load_ends" => every_load_ends(mtm, port, r),
        "same_document_and_empty_history_loads_end" => {
            same_document_and_empty_history_loads_end(mtm, port, r)
        }
        "screenshot_refuses_symlink" => screenshot_refuses_symlink(mtm, port, r),
        "sleep_and_restore" => sleep_and_restore(mtm, port, r),
        "dialogs_answer_once" => dialogs_answer_once(mtm, port, r),
        "restore_blank_tab_ends_load_and_uncovers" => {
            restore_blank_tab_ends_load_and_uncovers(mtm, port, r)
        }
        "restore_after_failed_first_load_ends" => {
            restore_after_failed_first_load_ends(mtm, port, r)
        }
        "screenshot_does_not_write_through_hard_link" => {
            screenshot_does_not_write_through_hard_link(mtm, port, r)
        }
        "destroy_during_load_emits_nothing_after" => {
            destroy_during_load_emits_nothing_after(mtm, port, r)
        }
        "rules_prune_to_one_list" => rules_prune_to_one_list(mtm, port, r),
        "icon_links_collected_not_for_private" => {
            icon_links_collected_not_for_private(mtm, port, r)
        }
        _ => r.check(name, false, "unknown test"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let filter: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let chosen: Vec<&str> = TESTS
        .iter()
        .copied()
        .filter(|t| filter.is_empty() || filter.iter().any(|f| t.contains(f.as_str())))
        .collect();
    if args.iter().any(|a| a == "--list") {
        for t in &chosen {
            println!("{t}: test");
        }
        return;
    }
    if !args
        .iter()
        .any(|a| a == "--ignored" || a == "--include-ignored")
    {
        println!("\nrunning {} tests", chosen.len());
        for t in &chosen {
            println!("test {t} ... ignored, needs WindowServer");
        }
        println!(
            "\ntest result: ok. 0 passed; 0 failed; {} ignored; 0 measured; 0 filtered out\n",
            chosen.len()
        );
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        println!("not on the main thread");
        std::process::exit(1);
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let port = match serve() {
        Ok(p) => p,
        Err(e) => {
            println!("cannot start the page server: {e}");
            std::process::exit(1);
        }
    };
    println!(
        "\nrunning {} tests (WindowServer, pages on 127.0.0.1:{port})",
        chosen.len()
    );
    let mut failed_tests = 0;
    let mut total = Report {
        passed: 0,
        failed: 0,
    };
    for t in &chosen {
        println!("test {t}");
        let mut r = Report {
            passed: 0,
            failed: 0,
        };
        let started = Instant::now();
        run(t, mtm, port, &mut r);
        let ok = r.failed == 0 && r.passed > 0;
        println!(
            "test {t} ... {} ({} checks, {} ms)",
            if ok { "ok" } else { "FAILED" },
            r.passed + r.failed,
            started.elapsed().as_millis()
        );
        failed_tests += usize::from(!ok);
        total.passed += r.passed;
        total.failed += r.failed;
    }
    let ok = failed_tests == 0;
    println!(
        "\ntest result: {}. {} passed; {} failed; {} checks passed; {} checks failed\n",
        if ok { "ok" } else { "FAILED" },
        chosen.len() - failed_tests,
        failed_tests,
        total.passed,
        total.failed
    );
    std::process::exit(i32::from(!ok));
}
