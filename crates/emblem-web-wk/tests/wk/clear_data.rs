//! `Effect::ClearData` (#8) on real stores: a page's cookie, local storage and cached file, each kind
//! cleared by itself, in every store named and in no other. Test worlds of their own, as the store
//! tests of `wk.rs`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use emblem_primitives::Millis;

use super::*;

pub(super) const TESTS: &[&str] = &[
    "clear_data_takes_one_kind_and_leaves_the_other",
    "clear_data_reaches_a_store_this_run_never_opened",
    "clear_data_takes_a_file_that_just_came",
    "clear_data_keeps_what_is_older_than_the_range",
    "clear_data_signs_out_of_a_servers_own_sign_in",
];

/// How many times `/clear/file` was sent: its text, so a page can tell a kept copy from a new one.
static SENT: AtomicU64 = AtomicU64::new(0);

/// Answers a request for `/clear/…` that came with the header `Cookie: cookie`. False: not one.
pub(super) fn answer(stream: &mut TcpStream, path: &str, cookie: Option<&str>) -> bool {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let (headers, body) = match path {
        "/clear/page" => ("Cache-Control: no-store\r\n".to_owned(), "ok".to_owned()),
        // A sign-in as a server makes one: the page's scripts can't see it.
        "/clear/sign-in" => (
            format!(
                "Cache-Control: no-store\r\n\
                 Set-Cookie: {query}=1; Path=/; Max-Age=86400; HttpOnly\r\n"
            ),
            "in".to_owned(),
        ),
        "/clear/who" => (
            "Cache-Control: no-store\r\n".to_owned(),
            cookie.unwrap_or("nobody").to_owned(),
        ),
        "/clear/file" => (
            "Cache-Control: max-age=86400\r\n".to_owned(),
            SENT.fetch_add(1, Ordering::Relaxed).to_string(),
        ),
        _ => return false,
    };
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         {headers}Connection: close\r\n\r\n{body}",
        body.len()
    );
    true
}

/// What the promise `js` gives in `tab`'s page, as text.
fn ask(h: &mut H, tab: TabId, js: &str) -> String {
    let start = format!(
        "window.said = undefined; (async () => ({js}))().then(\
         (v) => {{ window.said = 'ok ' + v; }}, (e) => {{ window.said = 'no ' + e; }}); ''"
    );
    if let Err(e) = h.eval(tab, &start) {
        return e;
    }
    for _ in 0..100 {
        match h.eval(tab, "String(window.said)") {
            Ok(v) if v == "undefined" => h.spin(50),
            Ok(v) => return v,
            Err(e) => return e,
        }
    }
    "no answer".to_owned()
}

fn fetch(h: &mut H, tab: TabId, path: &str) -> String {
    ask(h, tab, &format!("await (await fetch('{path}')).text()"))
}

/// Opens a page on `key`, signs in, and keeps a value, a database and a file.
fn fill(h: &mut H, tab: TabId, key: &StoreKey, private: bool) {
    h.open_on(tab, "/clear/page", private, key.clone());
    fetch(h, tab, "/clear/sign-in?sid");
    ask(
        h,
        tab,
        "(localStorage.k = 'v', await new Promise((ok, no) => { \
         const r = indexedDB.open('db'); r.onerror = no; r.onsuccess = () => { r.result.close(); ok(); }; }))",
    );
    fetch(h, tab, "/clear/file");
}

#[derive(Debug, Clone, PartialEq)]
struct Kept {
    /// The cookies the server gets.
    who: String,
    /// Local storage's value and how many databases there are.
    site: String,
    /// Which copy of the file the page gets.
    file: String,
}

fn kept(h: &mut H, tab: TabId) -> Kept {
    Kept {
        who: fetch(h, tab, "/clear/who"),
        site: ask(
            h,
            tab,
            "localStorage.k + ' ' + (await indexedDB.databases()).length",
        ),
        file: fetch(h, tab, "/clear/file"),
    }
}

/// Clears and waits for the one answer.
fn clear(
    h: &mut H,
    stores: &[StoreKey],
    (cookies, cache): (bool, bool),
    since: Millis,
) -> Option<Result<(), String>> {
    h.next_reply += 1;
    let reply = ReplyId(h.next_reply);
    h.apply(Effect::ClearData {
        stores: stores.to_vec(),
        cookies,
        cache,
        since,
        reply,
    })
    .ok()?;
    let is_it = |e: &WebEvent| matches!(e, WebEvent::DataCleared { reply: r, .. } if *r == reply);
    let first = h.wait(20_000, is_it);
    h.spin(300);
    match first {
        Some(WebEvent::DataCleared { value, .. }) if h.count(is_it) == 0 => Some(value),
        _ => None,
    }
}

const DONE: Option<Result<(), String>> = Some(Ok(()));
const EVER: Millis = Millis(0);
const COOKIES: (bool, bool) = (true, false);
const CACHE: (bool, bool) = (false, true);

pub(super) fn run(name: &str, mtm: MainThreadMarker, port: u16, r: &mut Report) -> bool {
    let test = match name {
        "clear_data_takes_one_kind_and_leaves_the_other" => one_kind,
        "clear_data_reaches_a_store_this_run_never_opened" => never_opened,
        "clear_data_takes_a_file_that_just_came" => just_came,
        "clear_data_keeps_what_is_older_than_the_range" => range,
        "clear_data_signs_out_of_a_servers_own_sign_in" => basic_auth,
        _ => return false,
    };
    let name = s2_world_name();
    let (Some(h), Ok(world)) = (H::in_world(mtm, port, &name, r), World::parse(&name)) else {
        return true;
    };
    test(h, &name, mtm, r);
    let keys = [
        s2_key("personal", Some(2)),
        s2_key("personal", Some(3)),
        s2_key("p2", None),
    ];
    scrub_world(&world, &keys);
    true
}

fn one_kind(mut h: H, _: &str, _: MainThreadMarker, r: &mut Report) {
    let (world, space, empty, other) = (
        StoreKey::World,
        s2_key("personal", Some(2)),
        s2_key("personal", Some(3)),
        s2_key("p2", None),
    );
    fill(&mut h, T1, &world, false);
    fill(&mut h, T2, &space, false);
    fill(&mut h, T3, &other, false);
    fill(&mut h, T4, &world, true);
    let all = |h: &mut H| {
        let mut all = [T1, T2, T3, T4].map(|t| kept(h, t));
        // WebKit keeps no copy of a file for a private tab.
        all[3].file = String::new();
        all
    };
    let before = all(&mut h);
    r.check(
        "each page is signed in, keeps a value and a database, and has a copy of the file",
        before
            .iter()
            .all(|k| k.who == "ok sid=1" && k.site == "ok v 1")
            && all(&mut h) == before,
        format!("{before:?}"),
    );
    let held = h.engine.stores_held();
    // A space whose store nothing ever used is named too.
    let named = [world, space.clone(), empty];

    let done = clear(&mut h, &named, CACHE, EVER);
    let after = all(&mut h);
    let only_the_file = |n: usize| {
        after[n].file != before[n].file
            && (&after[n].who, &after[n].site) == (&before[n].who, &before[n].site)
    };
    r.check(
        "the cache: the file is fetched again, the sign-in and the site's data stay",
        done == DONE && only_the_file(0) && only_the_file(1),
        format!("{done:?} {after:?}"),
    );
    r.check(
        "a profile that was not named and a private tab keep theirs",
        after[2..] == before[2..],
        format!("{:?}", &after[2..]),
    );

    // The space's tab goes: its store has no view now.
    let _ = h.apply(Effect::DestroyView {
        tab: T2,
        snapshot: false,
    });
    let before = after;
    // The files are on disk by now (`just_came`): a clear that took the cache too would show.
    h.spin(2500);
    let done = clear(&mut h, &named, COOKIES, EVER);
    h.open_on(T2, "/clear/page", false, space);
    // Local storage as a page that was open sees it, and as it is after a reload.
    let open = kept(&mut h, T1);
    h.open_on(T1, "/clear/page", false, StoreKey::World);
    let after = all(&mut h);
    let only_the_site = |n: usize| {
        after[n].who == "ok nobody"
            && after[n].site == "ok undefined 0"
            && after[n].file == before[n].file
    };
    r.check(
        "cookies and site data: signed out and nothing kept, in a store with no view too; the file stays",
        done == DONE && only_the_site(0) && only_the_site(1),
        format!("{done:?} {after:?}"),
    );
    r.check(
        "a page that was open is signed out without a reload",
        open.who == "ok nobody" && open.site == "ok undefined 0",
        format!("{open:?}"),
    );
    r.check(
        "again nothing else is touched, and the engine holds no more stores than before",
        after[2..] == before[2..] && h.engine.stores_held() == held,
        format!("{:?}, stores {}", &after[2..], h.engine.stores_held()),
    );
}

fn never_opened(mut h: H, name: &str, mtm: MainThreadMarker, r: &mut Report) {
    let space = s2_key("personal", Some(2));
    fill(&mut h, T1, &space, false);
    let before = kept(&mut h, T1);
    let port = h.port;
    drop(h);
    // The next launch: an engine that has made no view and no store but the world's.
    let Some(mut h) = H::in_world(mtm, port, name, r) else {
        return;
    };
    let unknown = h.engine.store_for(&space).is_none();
    let done = clear(&mut h, &[StoreKey::World, space.clone()], COOKIES, EVER);
    let held = h.engine.stores_held();
    h.open_on(T1, "/clear/page", false, space);
    let after = kept(&mut h, T1);
    r.check(
        "a signed-out space nobody opened in this run is signed out too, and its store let go",
        before.who == "ok sid=1"
            && unknown
            && done == DONE
            && held == 1
            && after.who == "ok nobody"
            && after.site == "ok undefined 0",
        format!("{before:?} {done:?} {after:?}, stores {held}"),
    );
}

/// WebKit writes a file to its disk cache about a second after it came, and one clear just before
/// leaves it there: with one pass the page got its old copy back.
fn just_came(mut h: H, _: &str, _: MainThreadMarker, r: &mut Report) {
    h.open_on(T1, "/clear/page", false, StoreKey::World);
    for gap in [0, 800, 900] {
        let first = fetch(&mut h, T1, "/clear/file");
        h.spin(gap);
        let done = clear(&mut h, &[StoreKey::World], CACHE, EVER);
        let then = fetch(&mut h, T1, "/clear/file");
        r.check(
            &format!("a file that came {gap} ms before the clear is not kept"),
            done == DONE && first != then,
            format!("{first} -> {then}"),
        );
        // The next one is new, and nothing waits to be written when it comes.
        h.spin(2500);
        clear(&mut h, &[StoreKey::World], CACHE, EVER);
    }
}

fn range(mut h: H, _: &str, _: MainThreadMarker, r: &mut Report) {
    h.open_on(T1, "/clear/page", false, StoreKey::World);
    fetch(&mut h, T1, "/clear/sign-in?old");
    h.spin(2500);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or_default();
    h.spin(1500);
    fetch(&mut h, T1, "/clear/sign-in?new");
    let before = fetch(&mut h, T1, "/clear/who");
    let done = clear(&mut h, &[StoreKey::World], COOKIES, Millis(now));
    let after = fetch(&mut h, T1, "/clear/who");
    r.check(
        "only the cookie set in the range goes",
        before.contains("old=1") && before.contains("new=1") && done == DONE && after == "ok old=1",
        format!("{before} -> {after}"),
    );
}

fn basic_auth(mut h: H, _: &str, _: MainThreadMarker, r: &mut Report) {
    let load = |h: &mut H, path: &str| {
        let url = h.url(path);
        let made = h.apply(Effect::CreateView {
            tab: T1,
            url: Some(url),
            private: false,
            share_store_with: None,
            store: StoreKey::World,
        });
        if let Ok(Some(surface)) = made {
            h.show(surface);
        }
        next_dialog(h, 3000).map(|(_, id, _, _)| id)
    };
    let asked = load(&mut h, "/auth");
    if let Some(id) = asked {
        let _ = h.apply(Effect::AnswerDialog {
            id,
            answer: DialogAnswer::Credentials {
                user: "ann".to_owned(),
                password: Secret::new("pw"),
            },
        });
        h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    }
    let again = load(&mut h, "/auth?2");
    let cache = clear(&mut h, &[StoreKey::World], CACHE, EVER);
    let after_cache = load(&mut h, "/auth?3");
    let cookies = clear(&mut h, &[StoreKey::World], COOKIES, EVER);
    let after_cookies = load(&mut h, "/auth?4");
    r.check(
        "a server's own sign-in is asked for again after the cookies went, not after the cache did",
        asked.is_some()
            && again.is_none()
            && cache == DONE
            && after_cache.is_none()
            && cookies == DONE
            && after_cookies.is_some(),
        format!("{asked:?} {again:?} {after_cache:?} {after_cookies:?}"),
    );
}
