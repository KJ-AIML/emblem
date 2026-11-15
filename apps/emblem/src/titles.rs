//! Page titles between WebKit and the engine (F-4, R1).
//!
//! A page can change its title as often as its event loop turns, and every change the web engine
//! reports reaches the engine as `WebEvent::Title`: a JSON round trip, a command, a history write
//! and a redraw each. Measured on a debug build with a page that sets `document.title` from a
//! `MessageChannel` loop, one background tab made the main thread work at 100 % of a core for
//! seconds (about 15,000 titles a second). A tight `while (true)` loop does not: WebKit reports
//! one change for the whole task. So the sink that WebKit's events go through (`gate`) lets at
//! most one title per tab through every `WINDOW`:
//!
//! - the first title, and any after a quiet `WINDOW`, goes at once (a normal page load sees no
//!   delay);
//! - a title that comes inside the window is held, and a newer one replaces it: the last one wins;
//! - a held title goes when its window ends (a thread asleep until then, or until a held title
//!   exists), and **before any other event**, so the order of what the engine hears is the order
//!   WebKit said it in (a title never arrives after the `Committed` of the next page).
//!
//! Everything is sent while holding one lock, so the flusher thread and the main thread cannot
//! reorder each other.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use emblem_engine::WebEvent;
use emblem_primitives::TabId;

/// At most one title per tab in this long.
pub const WINDOW: Duration = Duration::from_millis(100);

/// What `Titles::offer` decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// Send it now.
    Now(String),
    /// Held until the window ends. `newly`: nothing was held for the tab before, so a flush is due
    /// that nobody may be waiting for.
    Held { newly: bool },
}

#[derive(Debug, Default)]
struct Slot {
    /// When a title of this tab was last let through.
    last_sent: Option<Instant>,
    /// The newest title that came inside the window.
    held: Option<String>,
}

impl Slot {
    /// Has the window that began when a title was last let through ended at `now` (or has none
    /// been let through)?
    fn window_ended(&self, now: Instant) -> bool {
        self.last_sent
            .is_none_or(|last| now.saturating_duration_since(last) >= WINDOW)
    }
}

/// The map of tabs is pruned by `offer` once it holds more slots than this.
const PRUNE_AT: usize = 256;

/// The rule, with no clock and no thread: the caller says what time it is.
#[derive(Debug, Default)]
pub struct Titles {
    tabs: HashMap<TabId, Slot>,
}

impl Titles {
    /// `title` of `tab` came at `now`.
    pub fn offer(&mut self, now: Instant, tab: TabId, title: String) -> Offer {
        // Tab ids are never reused, so a map that only a flush prunes would keep a slot for every tab
        // that ever got a title: past `PRUNE_AT` slots, the ones that have nothing left to say go.
        // (A slot dropped here is a tab that behaves as new, which is what an ended window means.)
        if self.tabs.len() > PRUNE_AT {
            self.tabs
                .retain(|_, slot| slot.held.is_some() || !slot.window_ended(now));
        }
        let slot = self.tabs.entry(tab).or_default();
        let open = slot.window_ended(now);
        if open {
            // The newest goes; an older one that was held is stale.
            slot.held = None;
            slot.last_sent = Some(now);
            Offer::Now(title)
        } else {
            let newly = slot.held.is_none();
            slot.held = Some(title);
            Offer::Held { newly }
        }
    }

    /// The held titles whose window has ended at `now`, by tab; each tab's window starts again.
    /// A tab with nothing held and a window that has ended is forgotten (it behaves as new).
    pub fn due(&mut self, now: Instant) -> Vec<(TabId, String)> {
        let mut out = Vec::new();
        self.tabs.retain(|tab, slot| {
            if !slot.window_ended(now) {
                return true;
            }
            match slot.held.take() {
                Some(title) => {
                    slot.last_sent = Some(now);
                    out.push((*tab, title));
                    true
                }
                None => false,
            }
        });
        out.sort_by_key(|(tab, _)| *tab);
        out
    }

    /// Every held title, now (the caller is about to send another event, which must not pass
    /// them); each tab's window starts again.
    pub fn take_held(&mut self, now: Instant) -> Vec<(TabId, String)> {
        let mut out = Vec::new();
        for (tab, slot) in &mut self.tabs {
            if let Some(title) = slot.held.take() {
                slot.last_sent = Some(now);
                out.push((*tab, title));
            }
        }
        out.sort_by_key(|(tab, _)| *tab);
        out
    }

    /// When the first held title is due, if any is held.
    pub fn next_due(&self) -> Option<Instant> {
        self.tabs
            .values()
            .filter(|slot| slot.held.is_some())
            .filter_map(|slot| slot.last_sent.map(|last| last + WINDOW))
            .min()
    }
}

/// Where the events go on: the browser's queue, which only queues.
pub type Forward = Arc<dyn Fn(WebEvent) + Send + Sync>;

struct Shared {
    titles: Mutex<Titles>,
    wake: Condvar,
}

fn locked(shared: &Shared) -> MutexGuard<'_, Titles> {
    shared.titles.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The sink for WebKit's events: titles through the rule above, everything else as it comes (after
/// any held title). Starts one thread, asleep unless a title is held; if it cannot be started the
/// titles are not held at all.
pub fn gate(send: Forward) -> Box<dyn Fn(WebEvent)> {
    let shared = Arc::new(Shared {
        titles: Mutex::new(Titles::default()),
        wake: Condvar::new(),
    });
    let flusher = {
        let (shared, send) = (Arc::clone(&shared), Arc::clone(&send));
        std::thread::Builder::new()
            .name("title-flush".to_owned())
            .spawn(move || flush_loop(&shared, &*send))
    };
    if flusher.is_err() {
        // Nothing would send a held title: let every one through, as before.
        return Box::new(move |e| send(e));
    }
    Box::new(move |e| {
        let mut titles = locked(&shared);
        let now = Instant::now();
        match e {
            WebEvent::Title { tab, title } => match titles.offer(now, tab, title) {
                Offer::Now(title) => send(WebEvent::Title { tab, title }),
                Offer::Held { newly: true } => shared.wake.notify_one(),
                Offer::Held { newly: false } => {}
            },
            other => {
                for (tab, title) in titles.take_held(now) {
                    send(WebEvent::Title { tab, title });
                }
                send(other);
            }
        }
    })
}

/// The flusher: asleep until a title is held, then until it is due; sends what is due.
fn flush_loop(shared: &Shared, send: &(dyn Fn(WebEvent) + Send + Sync)) {
    let mut titles = locked(shared);
    loop {
        titles = match titles.next_due() {
            None => shared
                .wake
                .wait(titles)
                .unwrap_or_else(PoisonError::into_inner),
            Some(at) => {
                let now = Instant::now();
                if now >= at {
                    for (tab, title) in titles.due(now) {
                        send(WebEvent::Title { tab, title });
                    }
                    titles
                } else {
                    shared
                        .wake
                        .wait_timeout(titles, at - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    const T1: TabId = TabId(1);
    const T2: TabId = TabId(2);

    fn title(tab: TabId, text: &str) -> WebEvent {
        WebEvent::Title {
            tab,
            title: text.to_owned(),
        }
    }

    /// The titles and other events that reached the far side, in order, as text.
    fn drain(rx: &Receiver<WebEvent>) -> Vec<String> {
        rx.try_iter()
            .map(|e| match e {
                WebEvent::Title { tab, title } => format!("title {} {title}", tab.0),
                WebEvent::LoadFinished { tab } => format!("loaded {}", tab.0),
                other => format!("{other:?}"),
            })
            .collect()
    }

    /// `got` and everything that reaches the far side until `last` is the last of it, waiting as
    /// long as it takes (up to 10 s: a loaded machine may run the flusher late, and that is no
    /// failure of the rule).
    fn collect_until(rx: &Receiver<WebEvent>, mut got: Vec<String>, last: &str) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        got.extend(drain(rx));
        while got.last().map(String::as_str) != Some(last) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            got.extend(drain(rx));
        }
        got
    }

    fn rig() -> (Box<dyn Fn(WebEvent)>, Receiver<WebEvent>) {
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let send: Forward = Arc::new(move |e| {
            if let Ok(tx) = tx.lock() {
                let _gone = tx.send(e);
            }
        });
        (gate(send), rx)
    }

    #[test]
    fn the_first_title_goes_at_once_and_one_inside_the_window_is_held() {
        let mut t = Titles::default();
        let t0 = Instant::now();
        assert_eq!(t.offer(t0, T1, "a".into()), Offer::Now("a".into()));
        assert_eq!(
            t.offer(t0 + Duration::from_millis(10), T1, "b".into()),
            Offer::Held { newly: true }
        );
        // A newer one replaces it: still one flush owed, none newly.
        assert_eq!(
            t.offer(t0 + Duration::from_millis(20), T1, "c".into()),
            Offer::Held { newly: false }
        );
        assert_eq!(t.next_due(), Some(t0 + WINDOW));
        // Not due before the window ends, due after: the last one wins.
        assert!(t.due(t0 + Duration::from_millis(99)).is_empty());
        assert_eq!(t.due(t0 + WINDOW), [(T1, "c".to_owned())]);
        assert_eq!(t.next_due(), None);
        // Another tab has a window of its own.
        assert_eq!(t.offer(t0, T2, "x".into()), Offer::Now("x".into()));
    }

    #[test]
    fn after_a_quiet_window_a_title_goes_at_once_and_idle_tabs_are_forgotten() {
        let mut t = Titles::default();
        let t0 = Instant::now();
        assert_eq!(t.offer(t0, T1, "a".into()), Offer::Now("a".into()));
        assert_eq!(t.offer(t0 + WINDOW, T1, "b".into()), Offer::Now("b".into()));
        // A held title that is overtaken by an open window is dropped, not sent late.
        assert_eq!(
            t.offer(t0 + WINDOW + Duration::from_millis(1), T1, "c".into()),
            Offer::Held { newly: true }
        );
        assert_eq!(
            t.offer(t0 + WINDOW * 3, T1, "d".into()),
            Offer::Now("d".into())
        );
        assert!(t.due(t0 + WINDOW * 4).is_empty());
        assert!(t.tabs.is_empty(), "an idle tab was kept: {:?}", t.tabs);
    }

    /// R-4: the map does not grow with the number of tabs that ever got a title: past `PRUNE_AT`
    /// slots, one whose window has ended and that holds nothing is dropped by `offer` itself, with
    /// no flush needed. A slot inside its window and one that holds a title are kept.
    #[test]
    fn the_tab_map_is_pruned_by_offer_when_it_passes_the_bound() {
        let mut t = Titles::default();
        let t0 = Instant::now();
        // 400 tabs, each titled once, a window apart from the next batch.
        for n in 0..400 {
            assert_eq!(t.offer(t0, TabId(n), "x".into()), Offer::Now("x".into()));
        }
        // One of them also holds a title (a second inside its window).
        assert_eq!(
            t.offer(t0 + Duration::from_millis(5), TabId(0), "held".into()),
            Offer::Held { newly: true }
        );
        // A window later a new tab is offered: the idle slots go, the held one and the new one stay.
        let later = t0 + WINDOW * 2;
        assert_eq!(
            t.offer(later, TabId(1_000), "y".into()),
            Offer::Now("y".into())
        );
        assert!(t.tabs.len() <= 2, "{} slots kept", t.tabs.len());
        assert!(t.tabs.contains_key(&TabId(0)) && t.tabs.contains_key(&TabId(1_000)));
        // Under the bound nothing is scanned or dropped: an idle slot stays until a flush or a prune.
        let mut small = Titles::default();
        small.offer(t0, TabId(1), "a".into());
        small.offer(later, TabId(2), "b".into());
        assert_eq!(small.tabs.len(), 2);
    }

    #[test]
    fn what_is_held_goes_before_any_other_event() {
        let (sink, rx) = rig();
        sink(title(T1, "first"));
        sink(title(T1, "second"));
        sink(title(T2, "other tab"));
        sink(WebEvent::LoadFinished { tab: T1 });
        let got = drain(&rx);
        // `second` was held (it came inside the window) and goes before the event that came after
        // it. Only the order is asserted, not the exact list: a machine that stalls the test for
        // more than a window between two calls lets `second` through at once, which is the same
        // order.
        let at = |what: &str| got.iter().position(|e| e == what);
        let (first, second, loaded) = (at("title 1 first"), at("title 1 second"), at("loaded 1"));
        assert!(
            first.is_some() && second.is_some() && loaded.is_some(),
            "{got:?}"
        );
        assert!(first < second && second < loaded, "{got:?}");
        assert!(at("title 2 other tab") < loaded, "{got:?}");
        assert_eq!(got.len(), 4, "{got:?}");
    }

    /// F-4: 10,000 titles in a burst reach the engine as a handful, the last one is the title the
    /// engine ends with, and it comes when the window ends with nothing else to push it.
    #[test]
    fn a_burst_of_ten_thousand_titles_reaches_the_engine_as_a_handful_and_the_last_wins() {
        let (sink, rx) = rig();
        let started = Instant::now();
        for n in 0..10_000 {
            sink(title(T1, &format!("title {n}")));
        }
        let burst = started.elapsed();
        // Held titles come on their own, within a window or two of the burst's end.
        let got = collect_until(&rx, Vec::new(), "title 1 title 9999");
        // A burst of 10,000 on this machine takes well under a window; if it ever took longer,
        // one more title per window is allowed.
        let allowed = 2 + usize::try_from(burst.as_millis() / WINDOW.as_millis()).unwrap_or(0);
        assert!(
            got.len() <= allowed,
            "{} titles reached the engine ({burst:?} burst): {got:?}",
            got.len()
        );
        assert_eq!(got.first().map(String::as_str), Some("title 1 title 0"));
        assert_eq!(got.last().map(String::as_str), Some("title 1 title 9999"));
    }

    /// A tab that goes on changing its title gets one title per window, not one per change.
    #[test]
    fn a_title_that_keeps_changing_gets_one_per_window() {
        let (sink, rx) = rig();
        let started = Instant::now();
        let mut n = 0;
        while started.elapsed() < WINDOW * 5 {
            sink(title(T1, &format!("t{n}")));
            n += 1;
            std::thread::sleep(Duration::from_micros(200));
        }
        // Titles came while the changes went on, not only at the end: the first at once and at
        // least one more from a window ending.
        let early = drain(&rx);
        let during = early.len();
        let got = collect_until(&rx, early, &format!("title 1 t{}", n - 1));
        let total = got.len();
        assert!(n > 20, "the loop barely ran: {n}");
        assert!(total <= 8, "{total} titles for {n} changes: {got:?}");
        assert!(
            during >= 2,
            "only {during} titles while the changes went on"
        );
        assert_eq!(
            got.last().map(String::as_str),
            Some(format!("title 1 t{}", n - 1).as_str())
        );
    }
}
