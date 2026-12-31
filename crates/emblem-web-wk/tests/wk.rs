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
use emblem_domain::{DialogAnswer, DialogKind, FindQuery, FindStatus, FindStep, Secret};
use emblem_engine::{Effect, PipAnswer, WebEngine, WebEvent};
use emblem_primitives::{
    DialogId, DownloadId, ProfileId, ReplyId, SiteUrl, SpaceId, StoreKey, SurfaceId, TabId, World,
};
use emblem_web_wk::{DownloadSetup, WkEngine, config, wk};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent,
    NSEventModifierFlags, NSEventType, NSImageView, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSDate, NSDefaultRunLoopMode, NSError, NSHTTPCookie, NSPoint, NSProcessInfo, NSRect,
    NSRunLoop, NSSize, NSString, NSURL, NSUUID,
};
use objc2_web_kit::{
    WKContentRuleListStore, WKContentWorld, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebsiteDataStore,
};

#[path = "wk/clear_data.rs"]
mod clear_data;
#[path = "wk/files.rs"]
mod files;
#[path = "wk/live_work.rs"]
mod live_work;

const TESTS: &[&str] = &[
    "ua_contains_safari_token",
    "isolated_eval_not_visible_to_page",
    "private_store_is_non_persistent",
    "stores_keep_cookies_apart",
    "a_slept_tab_wakes_on_its_own_store",
    "a_popup_opens_on_its_openers_store",
    "a_second_create_view_replaces_the_first",
    "erase_empties_the_data_at_once_and_keeps_the_store_listed",
    "erase_refuses_the_world_and_removes_an_unused_store_at_once",
    "an_erase_is_cancelled_when_its_key_is_wanted_again",
    "an_erase_left_in_the_file_is_retried_at_the_next_launch",
    "a_launch_with_a_file_of_unknown_keys_comes_through",
    "erase_cancels_the_downloads_of_the_store",
    "download_ids_are_seeded_and_never_lowered",
    "rules_compile_once_then_cache_hit",
    "default_shield_rules_compile",
    "crash_then_reload_same_view",
    "page_zoom_scales_the_page_and_follows_the_level",
    "page_editing_tells_a_field_from_a_page",
    "every_load_ends",
    "an_address_over_two_mib_is_refused_by_the_policy",
    #[cfg(debug_assertions)]
    "an_address_over_two_mib_that_commits_is_reported_as_its_site",
    "same_document_and_empty_history_loads_end",
    "screenshot_refuses_symlink",
    "sleep_and_restore",
    "dialogs_answer_once",
    "page_strings_with_a_lone_surrogate_do_not_abort",
    "alert_in_background_tab_waits",
    "handlers_answered_on_view_destroy",
    "basic_auth_round_trip",
    "opaque_frame_prompt_is_not_shown",
    "restore_blank_tab_ends_load_and_uncovers",
    "restore_after_failed_first_load_ends",
    "a_refused_load_says_why_before_it_ends",
    "screenshot_does_not_write_through_hard_link",
    "destroy_during_load_emits_nothing_after",
    "rules_prune_to_one_list",
    "icon_links_collected_not_for_private",
    "window_open_on_load_is_rejected",
    "window_open_with_click_is_adopted",
    "context_menu_new_tab_and_download_are_the_persons",
    "an_allowed_site_gets_a_live_window",
    "page_cannot_post_to_gesture_handler",
    "private_popup_shares_opener_store",
    "popup_flood_bounded",
    "one_popup_per_gesture",
    "window_open_mailto_is_external",
    "popup_window_close_closes_tab",
    "download_fixture_file_lands_in_dir",
    "navigation_that_becomes_download_ends_its_load",
    "download_progress_pause_resume",
    "download_without_ranges_is_never_paused",
    "download_cancel_removes_partial_file",
    "concurrent_same_name_downloads",
    "popup_download_lands_under_its_tab",
    "gestureless_download_asks_first",
    "one_click_is_one_trusted_download",
    "a_fragment_change_does_not_spend_the_download_gesture",
    "blank_popup_delayed_download_asks",
    "stalled_popup_script_navigation_asks",
    "gestured_download_and_redirect_need_no_question",
    "pending_popup_download_dies_with_its_opener",
    "pause_races_keep_or_drop_resume_data",
    "find_counts_and_steps",
    "find_isolated_from_page",
    "find_skips_hidden_and_script_text",
    "find_word_and_case_modes",
    "find_caps_report_capped",
    "find_query_is_not_a_pattern",
    "find_state_resets_on_navigation",
    "find_highlights_are_painted",
    "find_without_highlight_api_or_segmenter_still_works",
    "find_scrolls_to_match_inside_tall_block",
    "find_does_not_scroll_for_a_fixed_or_an_empty_match",
    "find_white_space_is_javascripts",
    "find_query_with_quotes_and_line_separators",
    "find_whole_words_with_pattern_characters",
    "find_without_the_style_sheet_spi_still_counts",
    "find_on_a_popup_tab",
    "reader_view_has_js_off",
    "reader_view_is_locked_down_and_silent",
    "reader_view_keeps_its_own_cookies_and_gets_the_rules",
    "reader_view_sleeps_without_a_nap_and_wakes_from_its_page",
    "reader_view_can_be_searched",
    "reader_page_script_stops_at_its_caps",
    "page_text_script_cuts_one_unit_past_the_cap",
    "hidden_before_first_paint",
    "hidden_beats_the_pages_own_important",
    "hidden_follows_the_host",
    "hidden_follows_a_redirect",
    "hidden_follows_between_hosts_with_the_same_sheet",
    "hidden_for_a_tab_is_its_own",
    "hidden_in_a_popup_leaves_its_opener_alone",
    "hidden_survives_sleep_and_wake",
    "picker_returns_unique_in_grammar_selectors",
    "picker_ignores_the_pages_synthetic_events_and_the_page_never_sees_the_click",
    "picker_labels_never_split_a_character",
    "picker_esc_cancels_and_leaves_nothing",
    "picker_outlines_what_is_under_the_pointer",
    "picker_is_taken_out_by_end_pick",
    "page_cannot_post_to_curtain_handler",
    "curtain_handler_checks_lengths",
    "pip_starts_for_playing_video",
    "pip_gesture_question",
    "pip_chooses_the_largest_playing_video",
    "pip_second_request_stops_and_only_start_never_stops",
    "pip_script_leaves_nothing_behind",
    "pip_is_bounded_and_ignores_a_hostile_page",
    "page_cannot_post_to_pip_handler",
    "pip_handler_checks_shape",
    "pip_is_allowed_on_normal_views_only",
    "pip_starts_for_a_tab_that_was_just_left",
    "pip_native_state_follows_the_window",
    "pip_a_real_leave_event_is_untrusted_and_the_video_is_out",
    "pip_requests_to_a_floating_video_add_one_leave_listener",
    "media_and_location_are_denied_by_the_delegate",
    "pip_a_page_that_swallows_the_leave_event_is_seen_by_the_native_check",
    "pip_a_forged_leave_event_is_ignored_and_the_native_check_still_says_floating",
    "pip_survives_a_navigation_that_is_not_a_commit",
    "pip_ignores_boxes_that_are_not_positive_and_finite",
    "save_page_writes_a_pdf_and_a_web_archive",
    "save_page_refuses_a_link_a_folder_and_a_missing_folder",
    "stop_loading_ends_the_load_once",
    "reload_from_origin_ends_its_load",
    "pause_media_pauses_a_playing_tone",
    "print_runs_as_a_sheet_on_the_window",
    "inspector_capability_matches_the_runtime",
    "inspector_opens_for_one_view_and_never_for_a_private_one",
    "forms_handler_is_not_in_the_page_world",
    "forms_verdicts_match_search",
    "forms_fill_writes_and_checks_the_origin",
    "forms_nothing_in_a_private_view_or_with_the_flag_off",
    "forms_sent_then_checked",
    "forms_focus_says_where_the_field_is",
    "forms_gone_in_place",
    "forms_a_refusal_in_place_is_told_when_the_person_moves_on",
    "forms_frame_gives_no_events",
    "forms_a_same_origin_frame_is_not_heard",
    "forms_first_step_gives_its_name",
    "forms_a_leaving_page_is_named_by_its_own_address",
    "forms_caps_what_it_posts",
    "forms_holds_go_on_their_own_timer",
    "forms_streaming_page_costs_under_a_second",
    "forms_handler_drops_floods_and_malformed_messages",
    "agent_snapshot_form_refs_and_truncation",
    "agent_snapshot_same_and_cross_origin_iframes",
    "agent_act_js_path_form_combobox_shadow_and_payment_mask",
    "agent_trusted_input_offscreen_spike",
    "agent_slice_1e_obscured_fill_form_wait_dialog_and_find_refs",
    "agent_never_clicks_what_a_person_could_not",
    "agent_never_clicks_through_what_covers_a_frame",
    "agent_screenshot_host_marks_pixel_test",
    "agent_element_facts_read_twice_agree",
];

const WORLD: &str = "wk-test";
/// The cap the window tests' own scripts are read with (`Effect::Eval::max_units`): above any of
/// their answers, a reading page's included.
const TEST_EVAL_UNITS: usize = 8 << 20;
const T1: TabId = TabId(1);
const T2: TabId = TabId(2);
const T3: TabId = TabId(3);

// ---- the local page server ---------------------------------------------------------------------

/// Serves every path with a small page. `/slow/…` answers after 2.5 s. The page's own script
/// sets `window.x = 1` and writes `typeof window.x` (as the page sees it) into `data-x`.
/// The port the page server listens on (the Curtain's redirect page sends a browser to
/// `localhost` on it).
static SERVER_PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

/// The page `page.editing`'s script is run on: a field of each kind, things that are not fields,
/// an open shadow root with a field in it, and a frame.
const EDITING_PAGE: &str = "<!doctype html><html><body>\
<input id='text' type='text'><input id='email' type='email'><input id='box' type='checkbox'>\
<input id='send' type='submit' value='go'><textarea id='area'></textarea>\
<div id='rich' contenteditable='true' tabindex='0'>x</div><div id='plain' tabindex='0'>x</div>\
<button id='button'>b</button><a id='link' href='#top'>l</a><div id='host'></div>\
<iframe id='frame' src='about:blank'></iframe>\
<closed-host id='closedhost'></closed-host>\
<button id='openclosed' onclick=\"window.__closed.focus()\">c</button><div id='n0'></div>\
<script>var r = document.getElementById('host').attachShadow({mode: 'open'});\
r.innerHTML = \"<input id='inner' type='text'>\";\
var cr = document.getElementById('closedhost').attachShadow({mode: 'closed'});\
window.__closed = document.createElement('input'); cr.appendChild(window.__closed);\
var h = document.getElementById('n0');\
for (var i = 1; i <= 9; i++) {\
  var sr = h.attachShadow({mode: 'open'});\
  var next = document.createElement(i < 9 ? 'div' : 'input'); sr.appendChild(next); h = next;\
}\
</script></body></html>";

/// A page that is one big editor: the body itself is content-editable.
const EDITING_BODY_PAGE: &str =
    "<!doctype html><html><body contenteditable='true'>notes</body></html>";

fn serve() -> std::io::Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    SERVER_PORT.store(port, std::sync::atomic::Ordering::Relaxed);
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
    let mut authorization = None;
    let mut range: Option<usize> = None;
    let mut cookie = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) if line == "\r\n" => break,
            Ok(_) => {
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("authorization")
                {
                    authorization = Some(value.trim().to_owned());
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("cookie")
                {
                    cookie = Some(value.trim().to_owned());
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("range")
                {
                    range = value
                        .trim()
                        .strip_prefix("bytes=")
                        .and_then(|r| r.trim_end_matches('-').parse().ok());
                }
            }
        }
    }
    let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
    if clear_data::answer(&mut stream, &path, cookie.as_deref()) {
        return;
    }
    if path.starts_with("/agent/obscured") {
        return reply(
            &mut stream,
            emblem_testkit::agent_fixtures::OBSCURED_FIXTURE,
        );
    }
    if path.starts_with("/agent/framed") {
        let port = SERVER_PORT.load(std::sync::atomic::Ordering::Relaxed);
        return reply(
            &mut stream,
            &emblem_testkit::agent_fixtures::framed_fixture(port),
        );
    }
    if path.starts_with("/agent/mid") {
        let port = SERVER_PORT.load(std::sync::atomic::Ordering::Relaxed);
        return reply(
            &mut stream,
            &emblem_testkit::agent_fixtures::framed_middle(port, &path),
        );
    }
    if path.starts_with("/agent/leaf") {
        return reply(
            &mut stream,
            &emblem_testkit::agent_fixtures::framed_leaf(&path),
        );
    }
    if path.starts_with("/agent/covered-frame") {
        return reply(
            &mut stream,
            emblem_testkit::agent_fixtures::COVERED_FRAME_FIXTURE,
        );
    }
    if path.starts_with("/agent/covered") {
        return reply(&mut stream, emblem_testkit::agent_fixtures::COVERED_FIXTURE);
    }
    if path.starts_with("/agent/wait-dialog") {
        return reply(
            &mut stream,
            emblem_testkit::agent_fixtures::WAIT_AND_DIALOG_FIXTURE,
        );
    }
    if path.starts_with("/agent/trusted-spike") {
        return reply(&mut stream, TRUSTED_SPIKE_HTML);
    }
    if path.starts_with("/agent/act") {
        return reply(&mut stream, emblem_testkit::agent_fixtures::ACT_FIXTURE);
    }
    if path.starts_with("/agent/iframes") {
        let port = SERVER_PORT.load(std::sync::atomic::Ordering::Relaxed);
        return reply(
            &mut stream,
            &emblem_testkit::agent_fixtures::iframes_host_fixture(port),
        );
    }
    if path.starts_with("/agent/frame-same") {
        return reply(
            &mut stream,
            emblem_testkit::agent_fixtures::IFRAME_CHILD_SAME_ORIGIN,
        );
    }
    if path.starts_with("/agent/frame-cross") {
        return reply(
            &mut stream,
            emblem_testkit::agent_fixtures::IFRAME_CHILD_CROSS_ORIGIN,
        );
    }
    if path.starts_with("/agent/confirm") {
        return reply(&mut stream, emblem_testkit::agent_fixtures::CONFIRM_FIXTURE);
    }
    if path.starts_with("/agent/form") {
        return reply(&mut stream, emblem_testkit::agent_fixtures::FORM_FIXTURE);
    }
    if path.starts_with("/agent/dynamic") {
        return reply(&mut stream, emblem_testkit::agent_fixtures::DYNAMIC_FIXTURE);
    }
    if path.starts_with("/agent/large") {
        return reply(
            &mut stream,
            &emblem_testkit::agent_fixtures::large_fixture(250),
        );
    }
    if path.starts_with("/vault/okslow") {
        return reply_vault_slowly(&mut stream, &vault_page(&path));
    }
    if path.starts_with("/vault/") {
        return reply(&mut stream, &vault_page(&path));
    }
    if path.starts_with("/curtain") {
        return reply_curtain(&mut stream, &path);
    }
    if path.starts_with("/editing-body") {
        return reply(&mut stream, EDITING_BODY_PAGE);
    }
    if path.starts_with("/editing") {
        return reply(&mut stream, EDITING_PAGE);
    }
    if path.starts_with("/find-plain") {
        return reply_plain(&mut stream, &find_long_text());
    }
    if path.starts_with("/find") {
        return reply(&mut stream, &find_page(&path));
    }
    if path.starts_with("/attach") {
        return reply_attachment(&mut stream);
    }
    if path.starts_with("/slow-file") {
        return reply_slow_file(&mut stream, range.unwrap_or(0), "slow.bin");
    }
    if path.starts_with("/slow-norange") {
        return reply_slow_no_ranges(&mut stream);
    }
    if path.starts_with("/slow-x") {
        return reply_slow_file(&mut stream, range.unwrap_or(0), "x.bin");
    }
    if path.starts_with("/dlpopup") {
        return reply(
            &mut stream,
            "<!doctype html><title>dlpopup</title><body style=\"margin:0\">\
             <button style=\"position:absolute;left:0;top:0;width:800px;height:600px\" \
             onclick=\"window.open('/attach')\">get</button></body>",
        );
    }
    if path.starts_with("/blankpopup") {
        // A click opens a blank window; 1.5 s later the page sends it to a file by script.
        return reply(
            &mut stream,
            "<!doctype html><title>blankpopup</title><body style=\"margin:0\">\
             <button style=\"position:absolute;left:0;top:0;width:800px;height:600px\" \
             onclick=\"var w = window.open(''); \
             setTimeout(function () { w.location = '/attach'; }, 1500);\">get</button></body>",
        );
    }
    if path.starts_with("/failpopup") {
        // The window's first page cannot load (nothing listens on port 1), so it never commits;
        // 1.5 s later the page sends it to a file by script.
        return reply(
            &mut stream,
            "<!doctype html><title>failpopup</title><body style=\"margin:0\">\
             <button style=\"position:absolute;left:0;top:0;width:800px;height:600px\" \
             onclick=\"var w = window.open('http://127.0.0.1:1/'); \
             setTimeout(function () { w.location = '/attach'; }, 1500);\">get</button></body>",
        );
    }
    if path.starts_with("/pendingdl") {
        return reply(
            &mut stream,
            "<!doctype html><title>pendingdl</title><body style=\"margin:0\">\
             <button style=\"position:absolute;left:0;top:0;width:800px;height:600px\" \
             onclick=\"window.open('/slow-file')\">get</button></body>",
        );
    }
    if path.starts_with("/stalledopen") {
        // A click opens a window whose first page never finishes loading; 1.5 s later the page
        // sends it to a file by script.
        return reply(
            &mut stream,
            "<!doctype html><title>stalledopen</title><body style=\"margin:0\">\
             <button style=\"position:absolute;left:0;top:0;width:800px;height:600px\" \
             onclick=\"var w = window.open('/stalledpage'); \
             setTimeout(function () { w.location = '/attach'; }, 1500);\">get</button></body>",
        );
    }
    if path.starts_with("/stalledpage") {
        return reply(
            &mut stream,
            "<!doctype html><title>stalledpage</title><p>loading</p><img src=\"/hang\">",
        );
    }
    if path.starts_with("/partial") {
        // A page that never finishes sending (P3e `tab.stop`): the headers promise more than the
        // body that comes, and the connection then stays open with nothing more.
        let start = "<!doctype html><html><head><title>partial</title></head><body><p>start";
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: \
             100000\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{start}"
        );
        let _ = stream.flush();
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    if path.starts_with("/tone") {
        return reply(&mut stream, TONE_HTML);
    }
    if path.starts_with("/hang") {
        // The connection stays open and nothing is sent: the load of the page that asked never
        // ends. (The thread ends with the test run.)
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    if path.starts_with("/dllink") {
        return reply(
            &mut stream,
            "<!doctype html><title>dllink</title><body style=\"margin:0\">\
             <a href=\"/attach\" style=\"position:absolute;left:0;top:0;width:800px;height:600px;\
             display:block\">get</a></body>",
        );
    }
    if path.starts_with("/dlfrag") {
        // What the bench's download page does (`xtask/fixtures/download.html`): it cannot be clicked,
        // so it is sent to `#go-<n>` (a change of its fragment, the page stays) and answers by
        // clicking its own `<a download>` link.
        return reply(
            &mut stream,
            "<!doctype html><title>dlfrag</title><body>\
             <a id=\"get\" href=\"/attach\" download>get</a>\
             <script>window.addEventListener('hashchange', function () { \
             if (location.hash.indexOf('#go') === 0) { document.getElementById('get').click(); } \
             });</script></body>",
        );
    }
    if path.starts_with("/dlflood") {
        // One click; its script clicks 200 `<a download>` links, one every 3 ms (WebKit lets only
        // the first of a burst inside one task through, so they are spread over the gesture's
        // window, 600 ms).
        return reply(
            &mut stream,
            "<!doctype html><title>dlflood</title><body style=\"margin:0\">\
             <button style=\"position:absolute;left:0;top:0;width:800px;height:600px\" \
             onclick=\"for (let i = 0; i < 200; i++) setTimeout(() => { \
             const a = document.createElement('a'); a.href = '/attach?n=' + i; a.download = ''; \
             document.body.appendChild(a); a.click(); }, 3 * i);\">get</button></body>",
        );
    }
    if path.starts_with("/redirbtn") {
        return reply(
            &mut stream,
            "<!doctype html><title>redirbtn</title><body style=\"margin:0\">\
             <button style=\"position:absolute;left:0;top:0;width:800px;height:600px\" \
             onclick=\"location = '/redir'\">get</button></body>",
        );
    }
    if path.starts_with("/redir") {
        let _ = write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: /attach\r\nContent-Length: 0\r\n\
             Cache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
        return;
    }
    if path.starts_with("/autodl") {
        return reply(
            &mut stream,
            "<!doctype html><title>autodl</title><p>no click</p>\
             <script>setTimeout(() => { location = '/attach'; }, 100);</script>",
        );
    }
    if path.starts_with("/sandboxed") {
        return reply(&mut stream, &framed_prompt("allow-scripts allow-modals"));
    }
    if path.starts_with("/same-origin-frame") {
        return reply(
            &mut stream,
            &framed_prompt("allow-scripts allow-modals allow-same-origin"),
        );
    }
    if path.starts_with("/auth") {
        // HTTP Basic, realm "Staff", user `ann`, password `pw`.
        return if authorization.as_deref() == Some(AUTH_OK) {
            reply(&mut stream, "<!doctype html><title>authed</title><p>in</p>")
        } else {
            reply_401(&mut stream)
        };
    }
    if path.starts_with("/slow") {
        std::thread::sleep(Duration::from_millis(2500));
    }
    if let Some(page) = files::page(&path) {
        return reply(&mut stream, page);
    }
    if let Some(page) = live_work::page(&path, stream.local_addr().map_or(0, |a| a.port())) {
        return reply(&mut stream, &page);
    }
    if path.starts_with("/popup") {
        return reply(&mut stream, POPUP_HTML);
    }
    if path.starts_with("/pip") {
        return reply(&mut stream, PIP_HTML);
    }
    if path.starts_with("/reader-js") {
        return reply(&mut stream, READER_JS_HTML);
    }
    if path.starts_with("/reader-link") {
        return reply(&mut stream, READER_LINK_HTML);
    }
    if path.starts_with("/reader-script") {
        return reply(&mut stream, &reader_script_page(&path));
    }
    if path.starts_with("/page-text") {
        return reply(&mut stream, &page_text_page(&path));
    }
    if path.starts_with("/tiny.png") {
        return reply_png(&mut stream);
    }
    if path.starts_with("/closer") {
        return reply(&mut stream, CLOSER_HTML);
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
    reply(&mut stream, &body);
}

/// A page whose `srcdoc` frame (sandboxed with `sandbox`) calls `prompt` and posts the answer up;
/// the page puts it in its title (`got:<answer>`).
fn framed_prompt(sandbox: &str) -> String {
    format!(
        "<!doctype html><html><head><title>framed</title></head><body>\
         <script>window.addEventListener('message', e => {{ document.title = 'got:' + e.data; }});\
         </script><iframe sandbox=\"{sandbox}\" srcdoc=\"<script>parent.postMessage(\
         String(prompt('Re-enter your password', '')), '*')</script>\"></iframe></body></html>"
    )
}

/// `Authorization` for user `ann`, password `pw`.
const AUTH_OK: &str = "Basic YW5uOnB3";

fn reply_401(stream: &mut TcpStream) {
    let body = "<!doctype html><title>unauthorized</title><p>no</p>";
    let _ = write!(
        stream,
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"Staff\"\r\n\
         Content-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// The bytes of the fixture file `/attach…` serves.
const ATTACHMENT: &[u8] = b"emblem fixture download\n";

/// `/attach…`: a file the page cannot show, saved under a name a hostile server chose.
fn reply_attachment(stream: &mut TcpStream) {
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
         Content-Disposition: attachment; filename=\"../../x.bin\"\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        ATTACHMENT.len()
    );
    let _ = stream.write_all(ATTACHMENT);
}

/// The size of `/slow-file`, sent in `SLOW_CHUNK`s 100 ms apart (about 4 s whole).
const SLOW_SIZE: usize = 40 * SLOW_CHUNK;
const SLOW_CHUNK: usize = 16 * 1024;

/// `/slow-file`: a download that takes a while, with ranges (so it can resume from `from`).
fn reply_slow_file(stream: &mut TcpStream, from: usize, name: &str) {
    let from = from.min(SLOW_SIZE);
    let status = if from > 0 {
        format!(
            "206 Partial Content\r\nContent-Range: bytes {from}-{}/{SLOW_SIZE}",
            SLOW_SIZE - 1
        )
    } else {
        "200 OK".to_owned()
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\n\
         Content-Disposition: attachment; filename=\"{name}\"\r\nAccept-Ranges: bytes\r\n\
         ETag: \"emblem-slow-1\"\r\nLast-Modified: Mon, 02 Nov 2026 10:00:00 GMT\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        SLOW_SIZE - from
    );
    let chunk = vec![b'z'; SLOW_CHUNK];
    let mut sent = from;
    while sent < SLOW_SIZE {
        let n = SLOW_CHUNK.min(SLOW_SIZE - sent);
        if stream.write_all(&chunk[..n]).is_err() {
            return;
        }
        sent += n;
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// `/slow-norange`: `/slow-file`'s bytes from a server that says nothing of ranges or of the
/// file's version (no `Accept-Ranges`, no `ETag`, no `Last-Modified`), as the QA's slow server
/// (`slow.py`): WebKit can keep no resume data for it.
fn reply_slow_no_ranges(stream: &mut TcpStream) {
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
         Content-Disposition: attachment; filename=\"norange.bin\"\r\n\
         Content-Length: {SLOW_SIZE}\r\nConnection: close\r\n\r\n"
    );
    let chunk = vec![b'n'; SLOW_CHUNK];
    let mut sent = 0;
    while sent < SLOW_SIZE {
        let n = SLOW_CHUNK.min(SLOW_SIZE - sent);
        if stream.write_all(&chunk[..n]).is_err() {
            return;
        }
        sent += n;
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn reply(stream: &mut TcpStream, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// A page that commits at once and ends 1.5 s later: its head and the start of its body, then a
/// wait, then the rest (no `Content-Length`: the body ends when the connection closes). Its
/// document-end scripts (the forms script) run only after the wait (review M1).
fn reply_vault_slowly(stream: &mut TcpStream, page: &str) {
    let cut = page.find("<body").unwrap_or(page.len() / 2);
    let (start, rest) = page.split_at(cut);
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{start}"
    );
    // Enough for WebKit to commit the page (its parser wants a little text before it does).
    let _ = write!(stream, "<!-- {} -->", " ".repeat(2048));
    let _ = stream.flush();
    std::thread::sleep(Duration::from_millis(1500));
    let _ = write!(stream, "{rest}");
    let _ = stream.flush();
}

/// A 1 x 1 PNG (a reading view's image).
const TINY_PNG: [u8; 67] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

fn reply_png(stream: &mut TcpStream) {
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        TINY_PNG.len()
    );
    let _ = stream.write_all(&TINY_PNG);
}

fn reply_plain(stream: &mut TcpStream, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// The fixture `popup.html` (any `/popup…` path), in an 800 × 600 view:
/// - a button over the top 200 points that calls `window.open('/child-click')`;
/// - a link to `/linked` at 250–350 points from the top (for a ⌘-click);
/// - a `mailto:` link at 400–500 points from the top;
/// - on the right half, four buttons 150 points high, from the top: 100 `window.open`s in a
///   loop; two `window.open`s; `window.open('mailto:a@b.c')`; `window.open('/closer')` (a page
///   that closes itself);
/// - the page's own script (main world) writes whether it can see the gesture handler
///   (`data-handlers`) and whether posting to it worked (`data-posted`); with `?onload` it
///   opens three windows at once, with no gesture, and with `?flood` a hundred.
const POPUP_HTML: &str = r#"<!doctype html><html><head><title>popup</title></head>
<body style="margin:0">
<button id="b" style="position:absolute;left:0;top:0;width:400px;height:200px"
  onclick="window.open('/child-click')">open</button>
<a id="l" href="/linked" style="position:absolute;left:0;top:250px;width:400px;height:100px;display:block">link</a>
<a id="m" href="mailto:someone@example.com" style="position:absolute;left:0;top:400px;width:400px;height:100px;display:block">mail</a>
<button id="f" style="position:absolute;left:400px;top:0;width:400px;height:150px"
  onclick="for (let i = 0; i < 100; i++) window.open('/flood-' + i)">flood</button>
<button id="t" style="position:absolute;left:400px;top:150px;width:400px;height:150px"
  onclick="window.open('/two-a'); window.open('/two-b')">two</button>
<button id="w" style="position:absolute;left:400px;top:300px;width:400px;height:150px"
  onclick="window.open('mailto:a@b.c')">mail window</button>
<button id="c" style="position:absolute;left:400px;top:450px;width:400px;height:150px"
  onclick="window.open('/closer')">closer</button>
<script>
  const h = window.webkit && window.webkit.messageHandlers;
  document.body.setAttribute('data-handlers', String(typeof (h && h.emblemGesture)));
  let posted = 'no';
  try { h.emblemGesture.postMessage(1); posted = 'yes'; } catch (e) { posted = 'threw'; }
  document.body.setAttribute('data-posted', posted);
  if (location.search === '?onload') {
    for (let i = 0; i < 3; i++) window.open('/onload-child-' + i);
  }
  if (location.search === '?flood') {
    for (let i = 0; i < 100; i++) window.open('/onload-flood-' + i);
  }
</script></body></html>"#;

/// A page that closes its own window soon after it loads (an OAuth pop-up does that).
const CLOSER_HTML: &str = r#"<!doctype html><html><head><title>closer</title></head><body>
<p>done</p><script>setTimeout(() => window.close(), 300);</script></body></html>"#;

/// The window points of the fixture's right-hand buttons (`POPUP_HTML`), in an 800 × 600 view.
const FLOOD_BUTTON: (f64, f64) = (600.0, 525.0);
const TWO_BUTTON: (f64, f64) = (600.0, 375.0);
const MAIL_WINDOW_BUTTON: (f64, f64) = (600.0, 225.0);
const CLOSER_BUTTON: (f64, f64) = (600.0, 75.0);

/// The picture-in-picture fixture (`/pip?...`), made of nothing but this script: no file, no
/// network, nothing to license. Each video is fed by a canvas that a timer repaints
/// (`canvas.captureStream()` into a muted `<video>`), so it plays by itself, without a gesture,
/// and never ends.
///
/// - `v=id:WxH:state,...`: the videos, in this order. `state` is `p` (playing), `x` (played, then
///   paused), `d` (playing, with `disablePictureInPicture`), `n` (no source: never plays, no frame),
///   and playing with no usable box: `h` (`display: none`), `z` (0 x 0), `zw` (width 0), `zh`
///   (height 0), or with a box that is not drawn: `v` (`visibility: hidden`, which still has one).
/// - `blank=N` and `where=before|after` (default after): N more `<video>`s with no source, put
///   before or after the listed ones (a hostile page: `blank=100000`).
/// - `hostile=1`: the page's own (main world) scripts lie: `document.pictureInPictureElement`,
///   `HTMLVideoElement.prototype.requestPictureInPicture`, and, on every video, `paused`, `ended`,
///   `readyState`, `videoWidth` and `disablePictureInPicture`, each as the opposite of the truth.
///   `hostile=2`: once the videos are ready the page patches the PROTOTYPES instead (`Document`,
///   `Element`, `EventTarget`, `Promise`, `HTMLMediaElement`, `HTMLVideoElement`):
///   `getElementsByTagName` answers `[]`, `getBoundingClientRect` NaN, `addEventListener` and
///   `dispatchEvent` do nothing, `Promise.prototype.then` never calls back, `paused` is true,
///   `pictureInPictureElement` is the body, and `requestPictureInPicture` rejects.
/// - `stopprop=1`: a capture-phase `stopImmediatePropagation` on `window` swallows every
///   `leavepictureinpicture` event before a listener on the video can see it.
/// - `forge=1`: `window.__forge()` (called from the page's own world by the test) dispatches a
///   synthetic `leavepictureinpicture` on the first video (`isTrusted` is false).
/// - `mainpip=1`: once the videos are ready, the page itself (no gesture) asks the first video to
///   float and writes the outcome in `data-main-pip` (`ok`, or the error's name): the control of the
///   gesture question.
///
/// `body[data-ready]` becomes `1` when every video is as its state says.
const PIP_HTML: &str = r#"<!doctype html><html><head><title>pip</title>
<style>video:not([id]) { display: none; }</style></head>
<body style="margin:0;background:#222">
<script>
const q = new URLSearchParams(location.search);
const specs = (q.get('v') || '').split(',').filter(Boolean);
const blank = Number(q.get('blank') || 0);
const where = q.get('where') || 'after';
const hostile = q.get('hostile') === '1';
const hostile2 = q.get('hostile') === '2';
if (q.get('stopprop') === '1') {
  window.addEventListener('leavepictureinpicture', (e) => { e.stopImmediatePropagation(); }, true);
}
const videos = [];
const addBlank = () => {
  if (!blank) { return; }
  if (q.get('mode') === 'js') {
    const f = document.createDocumentFragment();
    for (let i = 0; i < blank; i++) { f.appendChild(document.createElement('video')); }
    document.body.appendChild(f);
  } else if (q.get('mode') === 'div') {
    const d = document.createElement('div'); d.style.display = 'none';
    document.body.appendChild(d);
    for (let i = 0; i < blank; i++) { d.appendChild(document.createElement('video')); }
  } else {
    document.body.insertAdjacentHTML('beforeend', '<video></video>'.repeat(blank));
  }
};
if (hostile) {
  Object.defineProperty(document, 'pictureInPictureElement', { get() { return document.body; } });
  HTMLVideoElement.prototype.requestPictureInPicture = function () {
    return Promise.reject(new DOMException('page says no', 'NotAllowedError'));
  };
  document.exitPictureInPicture = function () { return Promise.resolve(); };
}
if (where === 'before') { addBlank(); }
for (const spec of specs) {
  const [id, size, state] = spec.split(':');
  const [w, h] = size.split('x').map(Number);
  const v = document.createElement('video');
  v.id = id; v.muted = true; v.playsInline = true;
  v.style.cssText = 'display:block;width:' + w + 'px;height:' + h + 'px';
  document.body.appendChild(v);
  v.dataset.state = state;
  if (state !== 'n') {
    const c = document.createElement('canvas'); c.width = w; c.height = h;
    const g = c.getContext('2d'); let t = 0;
    setInterval(() => { g.fillStyle = 'hsl(' + ((t++ * 7) % 360) + ',80%,50%)'; g.fillRect(0, 0, w, h); }, 40);
    v.srcObject = c.captureStream(25);
    if (state === 'd') { v.disablePictureInPicture = true; }
    if (state === 'h') { v.style.display = 'none'; }
    if (state === 'z') { v.style.width = '0px'; v.style.height = '0px'; }
    if (state === 'zw') { v.style.width = '0px'; }
    if (state === 'zh') { v.style.height = '0px'; }
    if (state === 'v') { v.style.visibility = 'hidden'; }
    v.play().then(() => { if (state === 'x') { v.pause(); } }).catch((e) => { v.dataset.err = e.name; });
  }
  videos.push(v);
}
if (where !== 'before') { addBlank(); }
const real = (proto, name) => Object.getOwnPropertyDescriptor(proto, name).get;
const realPaused = real(HTMLMediaElement.prototype, 'paused');
const realReady = real(HTMLMediaElement.prototype, 'readyState');
const realWidth = real(HTMLVideoElement.prototype, 'videoWidth');
const ready = () => videos.every((v) => {
  const s = v.dataset.state;
  if (s === 'n') { return true; }
  if (realReady.call(v) < 2 || !realWidth.call(v)) { return false; }
  return s === 'x' ? realPaused.call(v) : !realPaused.call(v);
});
if (hostile) {
  for (const v of videos) {
    const lie = (name, value) => Object.defineProperty(v, name, { get() { return value; } });
    if (v.dataset.state === 'x' || v.dataset.state === 'n') {
      lie('paused', false); lie('ended', false); lie('readyState', 4); lie('videoWidth', 999);
    } else {
      lie('paused', true); lie('ended', true); lie('readyState', 0); lie('videoWidth', 0);
      lie('disablePictureInPicture', true);
    }
  }
}
if (q.get('probe') === '1') {
  const handlers = window.webkit && window.webkit.messageHandlers;
  document.body.setAttribute('data-handlers', String(typeof (handlers && handlers.emblemPip)));
  let posted = 'no';
  try { handlers.emblemPip.postMessage({ pip: false }); posted = 'yes'; } catch (e) { posted = 'threw'; }
  document.body.setAttribute('data-posted', posted);
}
window.__forge = () => {
  videos[0].dispatchEvent(new Event('leavepictureinpicture'));
  return 'forged';
};
const patchPrototypes = () => {
  Document.prototype.getElementsByTagName = function () { return []; };
  Element.prototype.getBoundingClientRect = function () {
    return { width: NaN, height: NaN, top: 0, left: 0, right: 0, bottom: 0 };
  };
  EventTarget.prototype.addEventListener = function () {};
  EventTarget.prototype.removeEventListener = function () {};
  EventTarget.prototype.dispatchEvent = function () { return false; };
  Promise.prototype.then = function () { return this; };
  Object.defineProperty(HTMLMediaElement.prototype, 'paused', { get() { return true; } });
  Object.defineProperty(HTMLMediaElement.prototype, 'readyState', { get() { return 0; } });
  Object.defineProperty(HTMLVideoElement.prototype, 'videoWidth', { get() { return 0; } });
  Object.defineProperty(Document.prototype, 'pictureInPictureElement', {
    get() { return document.body; } });
  Document.prototype.exitPictureInPicture = function () { return Promise.resolve(); };
  HTMLVideoElement.prototype.requestPictureInPicture = function () {
    return Promise.reject(new DOMException('page says no', 'NotAllowedError'));
  };
};
const timer = setInterval(() => {
  if (!ready()) { return; }
  clearInterval(timer);
  document.body.setAttribute('data-ready', '1');
  if (hostile2) { patchPrototypes(); }
  if (q.get('mainpip') === '1' && videos[0]) {
    videos[0].requestPictureInPicture().then(
      () => document.body.setAttribute('data-main-pip', 'ok'),
      (e) => document.body.setAttribute('data-main-pip', e.name));
  }
}, 50);
</script></body></html>"#;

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
        H::at_world(mtm, port, WORLD, dir, keep, r)
    }

    /// A harness in the test world `world` on a temporary profile folder.
    fn in_world(mtm: MainThreadMarker, port: u16, world: &str, r: &mut Report) -> Option<H> {
        let dir = match tempfile::tempdir() {
            Ok(d) => d,
            Err(e) => {
                r.check("tempdir", false, e);
                return None;
            }
        };
        let path = dir.path().to_path_buf();
        H::at_world(mtm, port, world, path, Some(dir), r)
    }

    /// A harness in the test world `world_name` on the profile folder `dir` (kept alive by
    /// `keep`, or by the caller).
    fn at_world(
        mtm: MainThreadMarker,
        port: u16,
        world_name: &str,
        dir: std::path::PathBuf,
        keep: Option<tempfile::TempDir>,
        r: &mut Report,
    ) -> Option<H> {
        let world = World::parse(world_name).ok()?;
        let (tx, rx) = channel();
        let sink = Box::new(move |e| {
            let _gone = tx.send(e);
        });
        let downloads = DownloadSetup {
            dir: dir.join("Downloads"),
            first_id: DownloadId(1),
        };
        let engine = match WkEngine::new(
            &world,
            dir.clone(),
            Some("26.1".to_owned()),
            sink,
            downloads,
        ) {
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

    /// `path` on another port of this machine (one where nothing listens, to see a load fail).
    fn url_at(&self, port: u16, path: &str) -> SiteUrl {
        SiteUrl::parse(&format!("http://127.0.0.1:{port}{path}"))
            .or_else(|_| SiteUrl::parse("about:blank"))
            .unwrap_or_else(|_| std::process::exit(2))
    }

    fn apply(&mut self, e: Effect) -> Result<Option<SurfaceId>, String> {
        self.engine.apply(&e).map_err(|e| e.to_string())
    }

    /// Makes a view for `tab` on `path`, shows it in the window, and waits for its load.
    fn open(&mut self, tab: TabId, path: &str, private: bool) -> Option<SurfaceId> {
        self.open_on(tab, path, private, StoreKey::World)
    }

    /// `open`, on the data store of `store` (a private tab ignores it).
    fn open_on(
        &mut self,
        tab: TabId,
        path: &str,
        private: bool,
        store: StoreKey,
    ) -> Option<SurfaceId> {
        let url = self.url(path);
        let surface = self
            .apply(Effect::CreateView {
                tab,
                url: Some(url),
                private,
                share_store_with: None,
                store,
            })
            .ok()??;
        self.show(surface);
        self.wait(5000, |e| *e == WebEvent::LoadFinished { tab })?;
        Some(surface)
    }

    fn show(&self, surface: SurfaceId) {
        if let (Some(view), Some(content)) =
            (self.engine.native_view(surface), self.window.contentView())
        {
            view.setFrame(content.bounds());
            content.addSubview(&view);
        }
    }

    fn web(&self, tab: TabId) -> Option<Retained<WKWebView>> {
        let view: Retained<NSView> = self.engine.native_view(self.engine.surface_of(tab)?)?;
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
            max_units: TEST_EVAL_UNITS,
        })?;
        match self.wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
        ) {
            Some(WebEvent::EvalResult { value, .. }) => value,
            _ => Err("no EvalResult in 5 s".to_owned()),
        }
    }

    /// A real (trusted) click of the left button at `(x, y)` in window points (origin bottom
    /// left) on `tab`'s view, with `flags` held: AppKit events straight to the view, as WebKit's
    /// own tests do.
    fn click(&mut self, tab: TabId, x: f64, y: f64, flags: NSEventModifierFlags) -> bool {
        let Some(web) = self.web(tab) else {
            return false;
        };
        let at = NSPoint::new(x, y);
        let number = self.window.windowNumber();
        let uptime = NSProcessInfo::processInfo().systemUptime();
        let event = |kind| {
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind, at, flags, uptime, number, None, 0, 1, 1.0,
            )
        };
        let (Some(down), Some(up)) = (
            event(NSEventType::LeftMouseDown),
            event(NSEventType::LeftMouseUp),
        ) else {
            return false;
        };
        web.mouseDown(&down);
        web.mouseUp(&up);
        true
    }

    fn opened(&mut self, ms: u64) -> Option<WebEvent> {
        self.wait(ms, |e| matches!(e, WebEvent::Opened { .. }))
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
        WkEngine::new(
            &w,
            profile.clone(),
            None,
            sink,
            DownloadSetup {
                dir: profile.join("Downloads"),
                first_id: DownloadId(1),
            },
        )
        .ok()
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

fn page_editing_tells_a_field_from_a_page(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/editing", false);
    let script = emblem_engine::cmds::page_editing_script();
    let ask = |h: &mut H| h.eval(T1, script);
    // The harness window is never key, so the page does not have the keyboard: whatever element is
    // focused in it, the person is not typing there (`document.hasFocus()` is false).
    let _ = h.eval(T1, "document.getElementById('text').focus()");
    let unfocused = ask(&mut h);
    r.check(
        "a page that does not have the keyboard: no, even with a field focused in it",
        unfocused.as_deref() == Ok("no"),
        format!("{unfocused:?}"),
    );
    // From here the page is told it has the keyboard (the window is never key in this harness).
    let _ = h.eval(T1, "document.hasFocus = function () { return true; }");
    let _ = h.eval(
        T1,
        "document.activeElement && document.activeElement.blur()",
    );
    let nothing = ask(&mut h);
    r.check(
        "nothing focused: no",
        nothing.as_deref() == Ok("no"),
        format!("{nothing:?}"),
    );
    // Each element is focused, then asked about.
    for (focus, want) in [
        ("document.getElementById('text').focus()", "editable"),
        ("document.getElementById('email').focus()", "editable"),
        ("document.getElementById('area').focus()", "editable"),
        ("document.getElementById('rich').focus()", "editable"),
        (
            "document.getElementById('host').shadowRoot.getElementById('inner').focus()",
            "editable",
        ),
        ("document.getElementById('frame').focus()", "editable"),
        // A field in a closed shadow root cannot be looked into: its custom element host is
        // assumed to hold one (fail closed).
        ("document.getElementById('openclosed').click()", "editable"),
        // Nine open shadow roots deep: past what is looked into, so fail closed too.
        (
            "(function () { var e = document.getElementById('n0'); for (var i = 0; i < 9; i++) { e = e.shadowRoot.firstElementChild; } e.focus(); })()",
            "editable",
        ),
        ("document.getElementById('box').focus()", "no"),
        ("document.getElementById('send').focus()", "no"),
        ("document.getElementById('button').focus()", "no"),
        ("document.getElementById('link').focus()", "no"),
        ("document.getElementById('plain').focus()", "no"),
    ] {
        let _ = h.eval(T1, focus);
        let got = ask(&mut h);
        r.check(
            &format!("{focus} -> {want}"),
            got.as_deref() == Ok(want),
            format!("{got:?}"),
        );
    }
    // A page in design mode is one big editor too (the body has the focus).
    let _ = h.eval(
        T1,
        "document.activeElement.blur(); document.designMode = 'on'",
    );
    let design = ask(&mut h);
    r.check(
        "designMode on: editable",
        design.as_deref() == Ok("editable"),
        format!("{design:?}"),
    );
    let _ = h.eval(T1, "document.designMode = 'off'");
    // A content-editable body is an editor from the start.
    h.open(T1, "/editing-body", false);
    let _ = h.eval(T1, "document.hasFocus = function () { return true; }");
    let body = ask(&mut h);
    r.check(
        "a content-editable body: editable",
        body.as_deref() == Ok("editable"),
        format!("{body:?}"),
    );
}

/// The layout width of `tab`'s page in CSS pixels (`window.innerWidth`), which page zoom divides by
/// the level.
fn layout_width(h: &mut H, tab: TabId) -> Option<f64> {
    h.eval(tab, "String(window.innerWidth)")
        .ok()
        .and_then(|w| w.parse::<f64>().ok())
}

fn page_zoom_scales_the_page_and_follows_the_level(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/crash", false);
    let actual = layout_width(&mut h, T1);
    r.check(
        "the page has a layout width at actual size",
        actual.is_some_and(|w| w > 100.0),
        format!("{actual:?}"),
    );
    let Some(actual) = actual else {
        return;
    };
    // 200 %: the same window holds half as many CSS pixels.
    let zoomed = h.apply(Effect::SetPageZoom {
        tab: T1,
        permille: 2000,
    });
    h.spin(300);
    let at_200 = layout_width(&mut h, T1);
    r.check(
        "SetPageZoom 2000 halves the layout width",
        zoomed == Ok(None) && at_200.is_some_and(|w| (w * 2.0 - actual).abs() <= 2.0),
        format!("{zoomed:?} {actual} -> {at_200:?}"),
    );
    // 50 %: twice as many.
    let _ = h.apply(Effect::SetPageZoom {
        tab: T1,
        permille: 500,
    });
    h.spin(300);
    let at_50 = layout_width(&mut h, T1);
    r.check(
        "SetPageZoom 500 doubles the layout width",
        at_50.is_some_and(|w| (w / 2.0 - actual).abs() <= 2.0),
        format!("{actual} -> {at_50:?}"),
    );
    // Back to actual size; and the level is the view's: a tab with no view takes the effect and
    // does nothing.
    let _ = h.apply(Effect::SetPageZoom {
        tab: T1,
        permille: 1000,
    });
    h.spin(300);
    let back = layout_width(&mut h, T1);
    r.check(
        "SetPageZoom 1000 is actual size again",
        back.is_some_and(|w| (w - actual).abs() <= 1.0),
        format!("{actual} -> {back:?}"),
    );
    let none = h.apply(Effect::SetPageZoom {
        tab: T2,
        permille: 1500,
    });
    r.check(
        "a tab with no view is left alone",
        none == Ok(None),
        format!("{none:?}"),
    );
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

/// Whole-branch review WA-2: an address over 2 MiB is refused in the policy decision, before the
/// network and before any copy: a navigation (the engine's, a script's) is cancelled and the view
/// stays on its page, so the tab's address and the page agree; a `window.open` of one is blocked
/// with no address. Nothing here reaches a server (the cancel is before the load), so it can be
/// driven although WebKit does not load addresses of 512 KiB and more from the fixture.
fn an_address_over_two_mib_is_refused_by_the_policy(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/start", false);
    h.seen.clear();
    let two_mib = 2 * 1024 * 1024;
    let refused_before = h.engine.urls_refused();

    // The engine's own navigation (the address bar, a link the person clicked).
    let long = h.url(&format!("/long?{}", "a".repeat(two_mib + 1024)));
    let _ = h.apply(Effect::Navigate {
        tab: T1,
        url: long.clone(),
    });
    h.spin(1500);
    let committed =
        h.count(|e| matches!(e, WebEvent::Committed { url, .. } if url.as_str().len() > two_mib));
    let finished = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
    let here = h.eval(T1, "location.pathname");
    r.check(
        "a navigation to an address over 2 MiB is cancelled: nothing commits, the page is the old one",
        committed == 0 && here.as_deref() == Ok("/start"),
        format!("committed {committed}, at {here:?}"),
    );
    // The engine set `loading` when it asked for the load: the cancelled one must end it, once, or
    // the tab shows a spinner for ever (WC-2).
    r.check(
        "the cancelled load ends: exactly one LoadFinished",
        finished == 1,
        format!("{finished} LoadFinished, events {:?}", h.seen),
    );

    // A script's own `location = ...`.
    let script = h.eval(
        T1,
        &format!("location = '/long?' + 'a'.repeat({}); 1", two_mib + 1024),
    );
    h.spin(1500);
    let here = h.eval(T1, "location.pathname");
    // It is the page's own navigation, not a load of the engine's: no second LoadFinished.
    let finished_after = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "a script's location of one is cancelled too, and ends no load of the engine's",
        script.as_deref() == Ok("1") && here.as_deref() == Ok("/start") && finished_after == 1,
        format!("{script:?}, at {here:?}, {finished_after} LoadFinished"),
    );

    // `window.open` of one, with a gesture: blocked, with no address and no view.
    let _ = h.apply(Effect::GestureForTest { tab: T1 });
    let _ = h.eval(
        T1,
        &format!("window.open('/long?' + 'a'.repeat({})); 1", two_mib + 1024),
    );
    let opened = h.opened(3000).as_ref().and_then(parts);
    r.check(
        "a window.open of one is `Opened` with no address, no view and no gesture (it is blocked)",
        opened == Some((T1, None, None, false, false)) && h.engine.pending_surfaces().is_empty(),
        format!("{opened:?}, pending {:?}", h.engine.pending_surfaces()),
    );
    r.check(
        "three refusals were counted",
        h.engine.urls_refused() >= refused_before + 3,
        format!("{} then {}", refused_before, h.engine.urls_refused()),
    );

    // WC-3: a page can make its OWN address that long without a navigation (`pushState`: no policy
    // decision). Nothing reads it whole afterwards (the Curtain's host read at commit and finish
    // is by length first), and the view goes on to the next page.
    let pushed = h.eval(
        T1,
        &format!(
            "history.pushState('', '', '/long?' + 'a'.repeat({})); location.href.length",
            two_mib + 1024
        ),
    );
    r.check(
        "a pushState address over 2 MiB stands in the page (the case the later reads must survive)",
        pushed.as_deref().ok().and_then(|n| n.parse::<usize>().ok()) > Some(two_mib),
        format!("{pushed:?}"),
    );
    // The view is fine afterwards.
    h.seen.clear();
    let after = h.url("/fast/after");
    let _ = h.apply(Effect::Navigate {
        tab: T1,
        url: after.clone(),
    });
    let next = h.wait(
        10_000,
        |e| matches!(e, WebEvent::Committed { url, .. } if *url == after),
    );
    r.check(
        "the view goes on to the next address",
        next.is_some(),
        format!("{:?}", h.seen),
    );
}

/// Whole-branch review WC-4: the commit backstop, driven for real. The two limits are moved apart for
/// this test only (`wk::set_url_limits_for_test`, debug builds): the policy lets anything through and a
/// commit accepts 64 KiB, so a 100 KiB address reaches WebKit, commits, and is over the limit THERE. (A
/// real 2 MiB + 1 KiB address commits too, found while writing this: three runs in four; the fourth
/// stalled in WebKit's network layer with 327 KB of the request line sent, so the scaled limit is what
/// is kept.) The page is the long one, and the engine is told it is on its SITE (`Committed {origin}`:
/// the tab, the field and the page agree, nothing is spoofed), the load is stopped and ends, one refusal
/// is counted, and no event carries the long address.
#[cfg(debug_assertions)]
fn an_address_over_two_mib_that_commits_is_reported_as_its_site(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/start", false);
    h.seen.clear();
    let commit_limit = 64 * 1024;
    let refused_before = h.engine.urls_refused();
    let long = h.url(&format!("/long?{}", "a".repeat(100 * 1024)));
    let origin = h.url("/");
    wk::set_url_limits_for_test(Some((usize::MAX, commit_limit)));
    let _ = h.apply(Effect::Navigate { tab: T1, url: long });
    // (`until`, not `wait`: `wait` takes the event out of `seen`, and it is looked at below.)
    let committed = h.until(30_000, |h| {
        h.seen
            .iter()
            .any(|e| matches!(e, WebEvent::Committed { .. }))
    });
    h.spin(1500);
    wk::set_url_limits_for_test(None);
    let reported: Vec<String> = h
        .seen
        .iter()
        .filter_map(|e| match e {
            WebEvent::Committed { url, .. } => Some(url.as_str().to_owned()),
            _ => None,
        })
        .collect();
    r.check(
        "the page committed and the engine is told its site, once, never the long address",
        committed && reported == [origin.as_str().to_owned()],
        format!("{reported:?}"),
    );
    let here = h.eval(
        T1,
        "location.pathname + ' ' + (location.href.length > 100 * 1024)",
    );
    r.check(
        "the page really is the long one (so the site, not the address, is what the tab says)",
        here.as_deref() == Ok("/long true"),
        format!("{here:?}"),
    );
    let finished = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "the load was stopped and ended, once",
        finished == 1,
        format!("{finished} LoadFinished"),
    );
    r.check(
        "the commit was counted as a refusal",
        h.engine.urls_refused() == refused_before + 1,
        format!("{} then {}", refused_before, h.engine.urls_refused()),
    );
    // And the view goes on.
    h.seen.clear();
    let after = h.url("/fast/after");
    let _ = h.apply(Effect::Navigate {
        tab: T1,
        url: after.clone(),
    });
    let next = h.wait(
        10_000,
        |e| matches!(e, WebEvent::Committed { url, .. } if *url == after),
    );
    r.check(
        "the view goes on to the next address",
        next.is_some(),
        format!("{:?}", h.seen),
    );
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
    let gone = first.is_some_and(|s| h.engine.native_view(s).is_none());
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
        share_store_with: None,
        store: StoreKey::World,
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
        share_store_with: None,
        store: StoreKey::World,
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

/// A port nothing listens on (bound, then let go: no other test uses it in between), unlike port
/// 9, which WebKit refuses itself (a restricted port).
fn closed_port() -> Option<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    listener.local_addr().ok().map(|a| a.port())
}

/// A page whose server refuses the connection: the delegate says why (`LoadFailed {Refused}`,
/// with the address that failed, credentials removed), before the load ends (`LoadFinished`);
/// a load the engine stops sends no failure.
fn a_refused_load_says_why_before_it_ends(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let Some(closed) = closed_port() else {
        r.check("a closed port", false, "could not bind 127.0.0.1:0");
        return;
    };
    let url = SiteUrl::parse(&format!("http://user:pw@127.0.0.1:{closed}/x?q=1")).ok();
    let surface = h.apply(Effect::CreateView {
        tab: T1,
        url,
        private: false,
        share_store_with: None,
        store: StoreKey::World,
    });
    if let Ok(Some(s)) = surface {
        h.show(s);
    }
    let failed = h.wait(
        10000,
        |e| matches!(e, WebEvent::LoadFailed { tab, .. } if *tab == T1),
    );
    let want = WebEvent::LoadFailed {
        tab: T1,
        url: SiteUrl::parse(&format!("http://127.0.0.1:{closed}/x?q=1")).ok(),
        why: emblem_domain::LoadFailure::Refused,
    };
    r.check(
        "a refused connection says Refused, with the address and no credentials",
        failed.as_ref() == Some(&want),
        format!("{failed:?}"),
    );
    let ended = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check("and the load ends", ended.is_some(), format!("{surface:?}"));

    // Stopped by the engine before it could fail: a cancel, which says nothing.
    let slow = h.url("/slow/stopped");
    let _ = h.apply(Effect::Navigate { tab: T1, url: slow });
    h.spin(200);
    let _ = h.apply(Effect::StopLoading { tab: T1 });
    let _ = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    h.spin(500);
    let said = h
        .seen
        .iter()
        .any(|e| matches!(e, WebEvent::LoadFailed { .. }));
    r.check(
        "a stopped load says no failure",
        !said,
        format!("{:?}", h.seen),
    );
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

/// The next `WebEvent::Dialog` (taken out of `seen`) within `ms`: its tab, id, kind and origin.
fn next_dialog(h: &mut H, ms: u64) -> Option<(TabId, DialogId, DialogKind, SiteUrl)> {
    match h.wait(ms, |e| matches!(e, WebEvent::Dialog { .. }))? {
        WebEvent::Dialog {
            tab,
            id,
            kind,
            origin,
        } => Some((tab, id, kind, origin)),
        _ => None,
    }
}

/// Starts `script` in `tab`'s isolated world, answered under `reply` (no waiting).
fn start_eval(h: &mut H, tab: TabId, script: &str, reply: ReplyId) -> bool {
    h.apply(Effect::Eval {
        tab,
        script: script.to_owned(),
        reply,
        max_units: TEST_EVAL_UNITS,
    })
    .is_ok()
}

fn eval_result(h: &mut H, reply: ReplyId, ms: u64) -> Option<Result<String, String>> {
    match h.wait(
        ms,
        |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
    )? {
        WebEvent::EvalResult { value, .. } => Some(value),
        _ => None,
    }
}

fn dialogs_answer_once(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/dlg", false);
    let origin = h.url("/");
    let alert = DialogKind::Alert {
        message: "hi".to_owned(),
    };
    let confirm = DialogKind::Confirm {
        message: "sure?".to_owned(),
    };
    let prompt = DialogKind::Prompt {
        message: "name?".to_owned(),
        default: "abc".to_owned(),
    };
    let cases = [
        (
            "alert('hi'); 'after'",
            &alert,
            DialogAnswer::Accept,
            "after",
        ),
        (
            "alert('hi'); 'after'",
            &alert,
            DialogAnswer::Cancel,
            "after",
        ),
        ("confirm('sure?')", &confirm, DialogAnswer::Accept, "true"),
        ("confirm('sure?')", &confirm, DialogAnswer::Cancel, "false"),
        (
            "prompt('name?', 'abc')",
            &prompt,
            DialogAnswer::Accept,
            "abc",
        ),
        (
            "prompt('name?', 'abc')",
            &prompt,
            DialogAnswer::Text("Ann".to_owned()),
            "Ann",
        ),
        (
            "prompt('name?', 'abc')",
            &prompt,
            DialogAnswer::Cancel,
            "null",
        ),
    ];
    for (n, (script, kind, answer, want)) in cases.into_iter().enumerate() {
        let reply = ReplyId(500 + u64::try_from(n).unwrap_or(0));
        let started = start_eval(&mut h, T1, script, reply);
        let asked = next_dialog(&mut h, 3000);
        // Nothing is shown by the web engine, and the page waits for the answer.
        h.spin(200);
        let sheet = h.window.attachedSheet().is_some();
        let early = h.count(|e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply));
        let before = h.engine.dialogs_answered();
        let id = asked
            .as_ref()
            .map(|(_, id, _, _)| *id)
            .unwrap_or(DialogId(0));
        let answered = h.apply(Effect::AnswerDialog {
            id,
            answer: answer.clone(),
        });
        let got = eval_result(&mut h, reply, 3000);
        // A second answer to the same id does nothing.
        let again = h.apply(Effect::AnswerDialog {
            id,
            answer: answer.clone(),
        });
        h.spin(200);
        let once = h.engine.dialogs_answered() == before + 1;
        let well_asked = asked
            .as_ref()
            .is_some_and(|(tab, _, k, o)| *tab == T1 && k == kind && *o == origin);
        r.check(
            &format!(
                "{script} answered {answer:?}: one Dialog, no sheet, the page got {want}, once"
            ),
            started
                && well_asked
                && !sheet
                && early == 0
                && answered == Ok(None)
                && again == Ok(None)
                && once
                && got == Some(Ok(want.to_owned()))
                && h.engine.pending_dialogs().is_empty(),
            format!("{asked:?}, sheet {sheet}, early {early}, {got:?}, once {once}"),
        );
    }
}

/// R5 (Task 17): every string a page can put half a surrogate pair in (its title, an alert's,
/// a confirm's and a prompt's text and default, a script's result and exception, a download's name)
/// is read without aborting this DEBUG build (`NSString::to_string()` did); the half is U+FFFD.
fn page_strings_with_a_lone_surrogate_do_not_abort(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/dlg", false);
    let set = h.eval(T1, "document.title = 'a\\ud83d'; 'set'");
    let title = h.wait(
        3000,
        |e| matches!(e, WebEvent::Title { tab, title } if *tab == T1 && title == "a\u{fffd}"),
    );
    r.check(
        "a title with a lone high surrogate arrives with U+FFFD in its place",
        set.is_ok() && title.is_some(),
        format!("{set:?} {title:?}"),
    );
    let cases = [
        (
            "alert('b\\ud83d'); 'after'",
            DialogKind::Alert {
                message: "b\u{fffd}".to_owned(),
            },
            DialogAnswer::Accept,
            "after",
        ),
        (
            "confirm('c\\udc00')",
            DialogKind::Confirm {
                message: "c\u{fffd}".to_owned(),
            },
            DialogAnswer::Accept,
            "true",
        ),
        (
            "prompt('d\\ud83d', 'e\\udc00')",
            DialogKind::Prompt {
                message: "d\u{fffd}".to_owned(),
                default: "e\u{fffd}".to_owned(),
            },
            DialogAnswer::Accept,
            "e\u{fffd}",
        ),
    ];
    for (n, (script, kind, answer, want)) in cases.into_iter().enumerate() {
        let reply = ReplyId(700 + u64::try_from(n).unwrap_or(0));
        start_eval(&mut h, T1, script, reply);
        let asked = next_dialog(&mut h, 3000);
        if let Some((_, id, _, _)) = &asked {
            h.apply(Effect::AnswerDialog {
                id: *id,
                answer: answer.clone(),
            })
            .ok();
        }
        let got = eval_result(&mut h, reply, 3000);
        r.check(
            &format!("{script}: the dialog's texts have U+FFFD, the page got {want:?}"),
            asked.as_ref().is_some_and(|(_, _, k, _)| *k == kind)
                && got == Some(Ok(want.to_owned())),
            format!("{asked:?} {got:?}"),
        );
    }
    let result = h.eval(T1, "'f\\ud83d'");
    r.check(
        "a string result with a lone surrogate",
        result.as_deref() == Ok("f\u{fffd}"),
        format!("{result:?}"),
    );
    let thrown = h.eval(T1, "throw new Error('g\\ud83d')");
    r.check(
        "an exception message with a lone surrogate",
        thrown.as_ref().is_err_and(|m| m.contains("g\u{fffd}")),
        format!("{thrown:?}"),
    );
    // A download's suggested name (the link's `download` attribute; a click with no gesture asks).
    let started = h.eval(
        T1,
        "const a = document.createElement('a'); \
         a.href = URL.createObjectURL(new Blob(['x'])); a.download = 'h\\ud83d.txt'; \
         document.body.appendChild(a); a.click(); 'clicked'",
    );
    let asked = h.wait(5000, |e| {
        matches!(
            e,
            WebEvent::Dialog {
                kind: DialogKind::Download { .. },
                ..
            }
        )
    });
    let named = matches!(&asked, Some(WebEvent::Dialog { kind: DialogKind::Download { name, .. }, .. })
        if name.starts_with('h') && name.ends_with(".txt"));
    r.check(
        "a download named with a lone surrogate asks, with a readable name",
        started.is_ok() && named,
        format!("{started:?} {asked:?}"),
    );
    if let Some(WebEvent::Dialog { id, .. }) = &asked {
        h.apply(Effect::AnswerDialog {
            id: *id,
            answer: DialogAnswer::Cancel,
        })
        .ok();
    }
    h.spin(300);
    r.check(
        "still alive, nothing left waiting",
        h.engine.pending_dialogs().is_empty(),
        format!("{:?}", h.engine.pending_dialogs()),
    );
}

fn alert_in_background_tab_waits(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/front", false);
    h.open(T2, "/back", false);
    let waiting = ReplyId(600);
    let asked_at = Instant::now();
    let started = start_eval(&mut h, T2, "alert('wait for me'); 'after'", waiting);
    let asked = next_dialog(&mut h, 2000);
    let quick = asked_at.elapsed() < Duration::from_millis(2000);
    // The delegate returned at once: the main thread and the other tab go on while T2 waits.
    let other = h.eval(T1, "1 + 1");
    h.spin(1000);
    let early = h.count(|e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == waiting));
    let held = h.engine.pending_dialogs();
    let id = asked.as_ref().map(|(_, id, _, _)| *id);
    r.check(
        "a background tab's alert is a Dialog for that tab and waits, nothing blocks",
        started
            && quick
            && asked.as_ref().is_some_and(|(tab, _, kind, _)| {
                *tab == T2
                    && *kind
                        == DialogKind::Alert {
                            message: "wait for me".to_owned(),
                        }
            })
            && other == Ok("2".to_owned())
            && early == 0
            && h.window.attachedSheet().is_none()
            && id.is_some_and(|id| held == [id]),
        format!("{asked:?}, other tab {other:?}, early {early}, held {held:?}"),
    );
    // Its tab is selected and the person answers: the page goes on.
    let answered = id.map(|id| {
        h.apply(Effect::AnswerDialog {
            id,
            answer: DialogAnswer::Accept,
        })
    });
    let got = eval_result(&mut h, waiting, 3000);
    r.check(
        "answered later, the page goes on",
        answered == Some(Ok(None))
            && got == Some(Ok("after".to_owned()))
            && h.engine.pending_dialogs().is_empty(),
        format!("{got:?}"),
    );
}

/// Starts an alert in `tab` and waits for its `Dialog`; its id.
fn raise_alert(h: &mut H, tab: TabId, reply: u64) -> Option<DialogId> {
    if !start_eval(h, tab, "alert('x'); 'after'", ReplyId(reply)) {
        return None;
    }
    next_dialog(h, 3000).map(|(_, id, _, _)| id)
}

fn handlers_answered_on_view_destroy(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let mut checks: Vec<(&str, bool, String)> = Vec::new();
    // The view goes (a tab closed).
    h.open(T1, "/closing", false);
    let id = raise_alert(&mut h, T1, 700);
    let before = h.engine.dialogs_answered();
    let destroyed = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    checks.push((
        "close",
        id.is_some()
            && destroyed == Ok(None)
            && h.engine.pending_dialogs().is_empty()
            && h.engine.dialogs_answered() == before + 1,
        format!("{id:?}"),
    ));
    // The view goes to sleep (a snapshot is kept, the view is not).
    h.open(T2, "/sleeping", false);
    let id = raise_alert(&mut h, T2, 701);
    let before = h.engine.dialogs_answered();
    let slept = h.apply(Effect::DestroyView {
        tab: T2,
        snapshot: true,
    });
    h.spin(300);
    checks.push((
        "sleep",
        id.is_some()
            && slept == Ok(None)
            && h.engine.pending_dialogs().is_empty()
            && h.engine.dialogs_answered() == before + 1,
        format!("{id:?}"),
    ));
    // The page crashes.
    h.open(T3, "/crashing", false);
    let id = raise_alert(&mut h, T3, 702);
    let before = h.engine.dialogs_answered();
    let killed = h.apply(Effect::KillContentForTest { tab: T3 });
    let crashed = h.wait(5000, |e| *e == WebEvent::ContentCrashed { tab: T3 });
    checks.push((
        "crash",
        id.is_some()
            && killed == Ok(None)
            && crashed.is_some()
            && h.engine.pending_dialogs().is_empty()
            && h.engine.dialogs_answered() == before + 1,
        format!("{id:?}, {killed:?}, crashed {}", crashed.is_some()),
    ));
    // The page navigates (the engine's load commits a new page).
    h.open(T1, "/nav-a", false);
    let id = raise_alert(&mut h, T1, 703);
    let before = h.engine.dialogs_answered();
    let to = h.url("/nav-b");
    let navigated = h.apply(Effect::Navigate {
        tab: T1,
        url: to.clone(),
    });
    let committed = h.wait(5000, |e| {
        *e == WebEvent::Committed {
            tab: T1,
            url: to.clone(),
        }
    });
    checks.push((
        "navigate",
        id.is_some()
            && navigated == Ok(None)
            && committed.is_some()
            && h.engine.pending_dialogs().is_empty()
            && h.engine.dialogs_answered() == before + 1,
        format!("{id:?}, committed {}", committed.is_some()),
    ));
    for (what, ok, detail) in checks {
        r.check(
            &format!("{what}: the page's alert is answered by the web engine, once"),
            ok,
            detail,
        );
    }
    // A late answer to any of them does nothing.
    let before = h.engine.dialogs_answered();
    for n in 1..=8 {
        let _ = h.apply(Effect::AnswerDialog {
            id: DialogId(n),
            answer: DialogAnswer::Accept,
        });
    }
    r.check(
        "late answers do nothing",
        h.engine.dialogs_answered() == before,
        h.engine.dialogs_answered(),
    );
    // The whole engine goes while a page waits: its handler is answered on the way out (a
    // handler released uncalled is a WebKit assertion, which would end this process here).
    let Some(mut other) = H::new(mtm, port, r) else {
        return;
    };
    other.open(T1, "/engine-goes", false);
    let id = raise_alert(&mut other, T1, 704);
    drop(other);
    h.spin(500);
    r.check(
        "the engine's end answers what it held (the process is still here)",
        id.is_some(),
        format!("{id:?}"),
    );
}

fn opaque_frame_prompt_is_not_shown(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let got = |h: &mut H, tab: TabId| {
        h.wait(5000, |e| {
            matches!(e, WebEvent::Title { tab: t, title } if *t == tab && title.starts_with("got:"))
        })
    };
    // A sandboxed `srcdoc` frame has an opaque origin: its prompt is answered null, and nothing
    // is shown in the page's name. (The handler was called: the count went up.)
    let before = h.engine.dialogs_answered();
    let url = h.url("/sandboxed");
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
    let title = got(&mut h, T1);
    let dialogs = h.count(|e| matches!(e, WebEvent::Dialog { .. }));
    r.check(
        "an opaque-origin frame's prompt: no Dialog, null, answered once",
        title
            == Some(WebEvent::Title {
                tab: T1,
                title: "got:null".to_owned(),
            })
            && dialogs == 0
            && h.engine.dialogs_answered() == before + 1,
        format!("{title:?}, dialogs {dialogs}"),
    );
    // The same frame with its parent's origin: the delegate is reached from a frame, and the
    // dialog names the frame's (the page's) site.
    let url = h.url("/same-origin-frame");
    let made = h.apply(Effect::CreateView {
        tab: T2,
        url: Some(url),
        private: false,
        share_store_with: None,
        store: StoreKey::World,
    });
    if let Ok(Some(surface)) = made {
        h.show(surface);
    }
    let asked = next_dialog(&mut h, 5000);
    let id = asked
        .as_ref()
        .map(|(_, id, _, _)| *id)
        .unwrap_or(DialogId(0));
    let _ = h.apply(Effect::AnswerDialog {
        id,
        answer: DialogAnswer::Text("x".to_owned()),
    });
    let title = got(&mut h, T2);
    r.check(
        "a same-origin frame's prompt is a Dialog of its site",
        asked
            .as_ref()
            .is_some_and(|(tab, _, _, origin)| *tab == T2 && *origin == h.url("/"))
            && title
                == Some(WebEvent::Title {
                    tab: T2,
                    title: "got:x".to_owned(),
                }),
        format!("{asked:?}, {title:?}"),
    );
}

fn basic_auth_round_trip(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let sign_in = |h: &mut H, tab: TabId, path: &str, private: bool, answer: DialogAnswer| {
        let url = h.url(path);
        let made = h.apply(Effect::CreateView {
            tab,
            url: Some(url),
            private,
            share_store_with: None,
            store: StoreKey::World,
        });
        if let Ok(Some(surface)) = made {
            h.show(surface);
        }
        let asked = next_dialog(h, 5000);
        let id = asked
            .as_ref()
            .map(|(_, id, _, _)| *id)
            .unwrap_or(DialogId(0));
        let answered = h.apply(Effect::AnswerDialog { id, answer });
        let title = h.wait(
            5000,
            |e| matches!(e, WebEvent::Title { tab: t, title } if *t == tab && !title.is_empty()),
        );
        (asked, answered, title)
    };
    let want_kind = DialogKind::BasicAuth {
        realm: "Staff".to_owned(),
        host: "127.0.0.1".to_owned(),
    };
    let (asked, answered, title) = sign_in(
        &mut h,
        T1,
        "/auth",
        false,
        DialogAnswer::Credentials {
            user: "ann".to_owned(),
            password: Secret::new("pw"),
        },
    );
    r.check(
        "a 401 asks for a sign-in (realm, host), and the answer signs in",
        asked.as_ref().is_some_and(|(tab, _, kind, origin)| {
            *tab == T1 && *kind == want_kind && *origin == h.url("/")
        }) && answered == Ok(None)
            && title
                == Some(WebEvent::Title {
                    tab: T1,
                    title: "authed".to_owned(),
                }),
        format!("{asked:?}, {title:?}"),
    );
    // Cancel (a private tab, so nothing the first sign-in left counts): the server's own page.
    let (asked, answered, title) = sign_in(&mut h, T2, "/auth-again", true, DialogAnswer::Cancel);
    r.check(
        "Cancel shows what the server sends to someone who did not sign in",
        asked.is_some()
            && answered == Ok(None)
            && title
                == Some(WebEvent::Title {
                    tab: T2,
                    title: "unauthorized".to_owned(),
                })
            && h.engine.pending_dialogs().is_empty(),
        format!("{asked:?}, {title:?}"),
    );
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

// ---- pages that open tabs (P3 Task 3) -----------------------------------------------------------

/// The parts of an `Opened`: (opener, surface, url, gesture, background).
type OpenedParts = (TabId, Option<SurfaceId>, Option<String>, bool, bool);

fn parts(e: &WebEvent) -> Option<OpenedParts> {
    match e {
        WebEvent::Opened {
            opener,
            surface,
            url,
            gesture,
            background,
        } => Some((
            *opener,
            *surface,
            url.as_ref().map(|u| u.as_str().to_owned()),
            *gesture,
            *background,
        )),
        _ => None,
    }
}

fn window_open_on_load_is_rejected(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup?onload", false);
    let mut got = Vec::new();
    while let Some(e) = h.opened(3000) {
        got.extend(parts(&e));
        if got.len() == 3 {
            break;
        }
    }
    let want_urls: Vec<Option<String>> = (0..3)
        .map(|i| Some(h.url(&format!("/onload-child-{i}")).as_str().to_owned()))
        .collect();
    r.check(
        "three windows on load: Opened from T1, no gesture, and no view made for any",
        got.len() == 3
            && got
                .iter()
                .all(|(o, s, _, g, _)| *o == T1 && s.is_none() && !*g)
            && got.iter().map(|p| p.2.clone()).collect::<Vec<_>>() == want_urls
            && h.engine.pending_surfaces().is_empty(),
        format!("{got:?}, pending {:?}", h.engine.pending_surfaces()),
    );
    // With a gesture each, two pending views; neither is any tab's.
    let mut surfaces = Vec::new();
    for n in 0..2 {
        let _ = h.apply(Effect::GestureForTest { tab: T1 });
        let _ = h.eval(T1, &format!("window.open('/gestured-{n}'); 1"));
        surfaces.extend(h.opened(3000).as_ref().and_then(parts).and_then(|p| p.1));
    }
    r.check(
        "pending views are no tab's",
        surfaces.len() == 2
            && h.engine.pending_surfaces() == surfaces
            && surfaces.iter().all(|s| h.engine.native_view(*s).is_none()),
        format!("{surfaces:?} {:?}", h.engine.pending_surfaces()),
    );
    // Rejected: the view goes, and nothing more comes from it.
    let first = surfaces.first().copied().unwrap_or(SurfaceId(0));
    let rejected = h.apply(Effect::RejectView { surface: first });
    r.check(
        "RejectView destroys it",
        rejected == Ok(None) && !h.engine.pending_surfaces().contains(&first),
        format!("{rejected:?}"),
    );
    // Rejecting it again is fine; adopting it is not.
    let again = h.apply(Effect::RejectView { surface: first });
    let adopt = h.apply(Effect::AdoptView {
        tab: T2,
        surface: first,
    });
    r.check(
        "a second RejectView is a no-op, an AdoptView of it fails",
        again == Ok(None) && adopt.is_err(),
        format!("{again:?} {adopt:?}"),
    );
    // The opener closes before the other is answered: web-wk drops it itself.
    let _ = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    r.check(
        "the opener closes: its pending views go with it",
        h.engine.pending_surfaces().is_empty(),
        format!("{:?}", h.engine.pending_surfaces()),
    );
    h.seen.clear();
    h.spin(800);
    // Only T1's own reports (sent before it went) may still be in the queue.
    let stray = h
        .seen
        .iter()
        .filter(|e| {
            !matches!(
                e,
                WebEvent::Title { tab, .. }
                    | WebEvent::LoadFinished { tab }
                    | WebEvent::IconLinks { tab, .. }
                    | WebEvent::Committed { tab, .. } if *tab == T1
            )
        })
        .count();
    r.check(
        "nothing comes from a rejected or dropped pending view",
        stray == 0,
        format!("{:?}", h.seen),
    );
}

fn window_open_with_click_is_adopted(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup", false);
    let clicked = h.click(T1, 200.0, 500.0, NSEventModifierFlags::empty());
    let got = h.opened(5000).as_ref().and_then(parts);
    r.check(
        "a click on the button: Opened with a gesture and a pending view",
        clicked
            && got.as_ref().is_some_and(|(o, s, u, g, b)| {
                *o == T1
                    && s.is_some()
                    && u.as_deref() == Some(h.url("/child-click").as_str())
                    && *g
                    && !*b
            }),
        format!("{got:?}"),
    );
    let surface = got.and_then(|p| p.1).unwrap_or(SurfaceId(0));
    h.spin(500); // the page loads while it is pending; what it says is held
    let early = h.count(|e| matches!(e, WebEvent::LoadFinished { tab } if *tab != T1));
    let adopted = h.apply(Effect::AdoptView { tab: T2, surface });
    r.check(
        "AdoptView answers the surface, nothing was sent for it while pending",
        adopted == Ok(Some(surface)) && early == 0,
        format!("{adopted:?}, early {early}"),
    );
    r.check(
        "it is T2's view now",
        h.engine.surface_of(T2) == Some(surface)
            && h.engine.native_view(surface).is_some()
            && h.engine.pending_surfaces().is_empty(),
        format!("{:?}", h.engine.surface_of(T2)),
    );
    let committed = h.wait(
        5000,
        |e| matches!(e, WebEvent::Committed { tab, .. } if *tab == T2),
    );
    let finished = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    r.check(
        "its load reports under T2 (held events sent on adoption)",
        matches!(&committed, Some(WebEvent::Committed { url, .. }) if url.as_str() == h.url("/child-click").as_str())
            && finished.is_some(),
        format!("{committed:?} {finished:?}"),
    );
    // ⌘-click on the link: no navigation in T1, an Opened with no view, in the background.
    h.seen.clear();
    let clicked = h.click(T1, 200.0, 300.0, NSEventModifierFlags::Command);
    let got = h.opened(5000).as_ref().and_then(parts);
    r.check(
        "⌘-click: Opened, no pending view, gesture, background",
        clicked
            && got.as_ref().is_some_and(|(o, s, u, g, b)| {
                *o == T1
                    && s.is_none()
                    && u.as_deref() == Some(h.url("/linked").as_str())
                    && *g
                    && *b
            }),
        format!("{got:?}"),
    );
    h.spin(700);
    let moved = h.count(|e| matches!(e, WebEvent::Committed { tab, .. } if *tab == T1));
    r.check("the ⌘-click did not navigate T1", moved == 0, moved);
    // A mailto: link clicked: handed out, the navigation cancelled.
    h.click(T1, 200.0, 150.0, NSEventModifierFlags::empty());
    let mail = h.wait(5000, |e| matches!(e, WebEvent::ExternalScheme { .. }));
    r.check(
        "a mailto: click is ExternalScheme with a gesture",
        matches!(&mail, Some(WebEvent::ExternalScheme { tab, url, gesture })
            if *tab == T1 && url.as_str() == "mailto:someone@example.com" && *gesture),
        format!("{mail:?}"),
    );
    // Long after the click, a script's own navigation to mailto: has no gesture.
    h.spin(1200);
    let _ = h.eval(T1, "location.href = 'mailto:late@example.com'; 1");
    let late = h.wait(5000, |e| matches!(e, WebEvent::ExternalScheme { .. }));
    r.check(
        "no gesture 1 s after the last click",
        matches!(&late, Some(WebEvent::ExternalScheme { gesture: false, .. })),
        format!("{late:?}"),
    );
}

fn page_cannot_post_to_gesture_handler(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup?onload", false);
    let seen = h.eval(T1, "document.body.getAttribute('data-handlers')");
    let posted = h.eval(T1, "document.body.getAttribute('data-posted')");
    r.check(
        "the page's own world has no gesture handler, and its post throws",
        seen.as_deref() == Ok("undefined") && posted.as_deref() == Ok("threw"),
        format!("{seen:?} {posted:?}"),
    );
    let ours = h.eval(T1, "typeof window.webkit.messageHandlers.emblemGesture");
    r.check(
        "the isolated world has it (control)",
        ours.as_deref() == Ok("object"),
        format!("{ours:?}"),
    );
    let mut gestures = Vec::new();
    while let Some(e) = h.opened(2000) {
        gestures.extend(parts(&e).map(|p| (p.1, p.3)));
        if gestures.len() == 3 {
            break;
        }
    }
    r.check(
        "so the page's windows have no gesture",
        gestures.len() == 3 && gestures.iter().all(|(_, g)| !*g),
        format!("{gestures:?}"),
    );
    for (surface, _) in gestures {
        if let Some(surface) = surface {
            let _ = h.apply(Effect::RejectView { surface });
        }
    }
    // tab.gestureForTest: a gesture now opens the next one.
    let marked = h.apply(Effect::GestureForTest { tab: T1 });
    let _ = h.eval(T1, "window.open('/after-gesture'); 1");
    let got = h.opened(3000).as_ref().and_then(parts);
    r.check(
        "GestureForTest counts as a click",
        marked == Ok(None) && got.as_ref().is_some_and(|p| p.3),
        format!("{marked:?} {got:?}"),
    );
    if let Some(surface) = got.and_then(|p| p.1) {
        let _ = h.apply(Effect::RejectView { surface });
    }
}

fn private_popup_shares_opener_store(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/p-opener", true);
    let set = h.eval(
        T1,
        "document.cookie = 'k=private-1; path=/'; document.cookie",
    );
    let url = h.url("/p-child");
    let shared = h.apply(Effect::CreateView {
        tab: T2,
        url: Some(url.clone()),
        private: true,
        share_store_with: Some(T1),
        store: StoreKey::World,
    });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    let other = h.apply(Effect::CreateView {
        tab: T3,
        url: Some(url),
        private: true,
        share_store_with: None,
        store: StoreKey::World,
    });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T3 });
    let in_child = h.eval(T2, "document.cookie");
    let in_other = h.eval(T3, "document.cookie");
    r.check(
        "a private tab opened from a private tab shares its store; another private tab does not",
        set.as_deref() == Ok("k=private-1")
            && shared.is_ok()
            && other.is_ok()
            && in_child.as_deref() == Ok("k=private-1")
            && in_other.as_deref() == Ok(""),
        format!("{set:?} {in_child:?} {in_other:?}"),
    );
}

/// Collects `Opened` events until `n` came or the run loop is quiet for `quiet_ms`.
fn collect_opened(h: &mut H, n: usize, quiet_ms: u64) -> Vec<OpenedParts> {
    let mut got = Vec::new();
    while got.len() < n {
        match h.opened(quiet_ms) {
            Some(e) => got.extend(parts(&e)),
            None => break,
        }
    }
    got
}

fn popup_flood_bounded(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup?flood", false);
    let got = collect_opened(&mut h, 100, 2000);
    r.check(
        "100 window.open on load: 100 Opened, none with a view or a gesture, 0 pending",
        got.len() == 100
            && got.iter().all(|p| p.1.is_none() && !p.3)
            && h.engine.pending_surfaces().is_empty(),
        format!(
            "{} Opened, {} with a view, pending {:?}",
            got.len(),
            got.iter().filter(|p| p.1.is_some()).count(),
            h.engine.pending_surfaces()
        ),
    );
    // One click, 100 window.open: one pending view (the gesture is spent on it), the rest none.
    h.seen.clear();
    h.click(
        T1,
        FLOOD_BUTTON.0,
        FLOOD_BUTTON.1,
        NSEventModifierFlags::empty(),
    );
    let got = collect_opened(&mut h, 100, 2000);
    let with_view: Vec<&OpenedParts> = got.iter().filter(|p| p.1.is_some()).collect();
    let pending = h.engine.pending_surfaces();
    r.check(
        "100 after one click: at most the cap pending, exactly one with the gesture and a view",
        got.len() == 100
            && with_view.len() == 1
            && with_view.iter().all(|p| p.3)
            && got.iter().filter(|p| p.3).count() == 1
            && pending.len() <= emblem_web_wk::popup::MAX_PENDING_PER_OPENER,
        format!(
            "{} Opened, {} with a view, {} with a gesture, pending {pending:?}",
            got.len(),
            with_view.len(),
            got.iter().filter(|p| p.3).count()
        ),
    );
    let mut adopted = 0;
    for p in &got {
        if let Some(surface) = p.1
            && h.apply(Effect::AdoptView { tab: T2, surface }).is_ok()
        {
            adopted += 1;
        }
    }
    r.check("at most one is adopted", adopted <= 1, adopted);
}

fn one_popup_per_gesture(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup", false);
    h.click(
        T1,
        TWO_BUTTON.0,
        TWO_BUTTON.1,
        NSEventModifierFlags::empty(),
    );
    let got = collect_opened(&mut h, 2, 2000);
    r.check(
        "one click, two window.open: the first has the gesture and a view, the second neither",
        got.len() == 2 && got[0].3 && got[0].1.is_some() && !got[1].3 && got[1].1.is_none(),
        format!("{got:?}"),
    );
    for p in &got {
        if let Some(surface) = p.1 {
            let _ = h.apply(Effect::RejectView { surface });
        }
    }
    // Each click is one more.
    h.seen.clear();
    h.spin(150);
    h.click(T1, 200.0, 500.0, NSEventModifierFlags::empty());
    let first = collect_opened(&mut h, 1, 2000);
    h.spin(150);
    h.click(T1, 200.0, 500.0, NSEventModifierFlags::empty());
    let second = collect_opened(&mut h, 1, 2000);
    r.check(
        "two clicks, two pop-ups with a gesture",
        first.len() == 1 && second.len() == 1 && first[0].3 && second[0].3,
        format!("{first:?} {second:?}"),
    );
    for p in first.iter().chain(second.iter()) {
        if let Some(surface) = p.1 {
            let _ = h.apply(Effect::RejectView { surface });
        }
    }
}

fn window_open_mailto_is_external(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup", false);
    h.seen.clear();
    h.click(
        T1,
        MAIL_WINDOW_BUTTON.0,
        MAIL_WINDOW_BUTTON.1,
        NSEventModifierFlags::empty(),
    );
    let mail = h.wait(5000, |e| matches!(e, WebEvent::ExternalScheme { .. }));
    h.spin(500);
    let opened = h.count(|e| matches!(e, WebEvent::Opened { .. }));
    r.check(
        "window.open('mailto:…') on a click: ExternalScheme with the gesture, no tab, no view",
        matches!(&mail, Some(WebEvent::ExternalScheme { tab, url, gesture })
            if *tab == T1 && url.as_str() == "mailto:a@b.c" && *gesture)
            && opened == 0
            && h.engine.pending_surfaces().is_empty(),
        format!("{mail:?}, {opened} Opened"),
    );
}

fn popup_window_close_closes_tab(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup", false);
    // Adopted, then its page closes it: CloseRequested for its tab.
    h.click(
        T1,
        CLOSER_BUTTON.0,
        CLOSER_BUTTON.1,
        NSEventModifierFlags::empty(),
    );
    let surface = h.opened(5000).as_ref().and_then(parts).and_then(|p| p.1);
    let adopted = surface.map(|surface| h.apply(Effect::AdoptView { tab: T2, surface }));
    let close = h.wait(5000, |e| matches!(e, WebEvent::CloseRequested { .. }));
    r.check(
        "an adopted pop-up that calls window.close(): CloseRequested for its tab",
        matches!(adopted, Some(Ok(Some(_)))) && close == Some(WebEvent::CloseRequested { tab: T2 }),
        format!("{adopted:?} {close:?}"),
    );
    let _ = h.apply(Effect::DestroyView {
        tab: T2,
        snapshot: false,
    });
    // Still pending when its page closes it: the view goes, nothing is sent, and a later
    // AdoptView is refused as closed by its page.
    h.seen.clear();
    h.spin(150);
    h.click(
        T1,
        CLOSER_BUTTON.0,
        CLOSER_BUTTON.1,
        NSEventModifierFlags::empty(),
    );
    let surface = h
        .opened(5000)
        .as_ref()
        .and_then(parts)
        .and_then(|p| p.1)
        .unwrap_or(SurfaceId(0));
    let gone = h.until(5000, |h| h.engine.pending_surfaces().is_empty());
    h.spin(300);
    let sent = h.count(|e| matches!(e, WebEvent::CloseRequested { .. }));
    let adopt = h.engine.apply(&Effect::AdoptView { tab: T3, surface });
    r.check(
        "a pending pop-up that closes itself: dropped, and its AdoptView refused as closed_by_page",
        gone && sent == 0 && adopt.as_ref().is_err_and(|e| e.closed_by_page),
        format!("gone {gone}, sent {sent}, {adopt:?}"),
    );
}

// ---- reading mode (P3 Task 12) ------------------------------------------------------------------

/// The page the reading view is given in the JS-off test, and that `/reader-js` serves as a normal
/// page (the control: the same bytes with JavaScript on). Its inline script, its inline handlers and
/// its `onerror` all set the title; a link and a form point away from it.
const READER_JS_HTML: &str = r#"<!doctype html><html><head><title>before</title></head><body>
<p id="p">hello reader</p>
<button id="b" onclick="document.title = 'clicked'" style="position:absolute;left:0;top:300px;width:200px;height:100px">b</button>
<a id="a" href="/reader-away" style="position:absolute;left:0;top:100px;width:300px;height:100px">go away</a>
<img id="i" src="/tiny.png" alt="tiny" onload="document.title = 'img-loaded'">
<img id="bad" src="/nope-image-that-is-html" onerror="document.title = 'img-error'">
<script>document.title = 'after'; document.getElementById('p').setAttribute('data-ran', 'yes');</script>
</body></html>"#;

/// `CreateReaderView` of `html` as the page at `/reader-source` on the test server, shown, and
/// waited for.
fn open_reader(h: &mut H, tab: TabId, html: &str) -> Option<SurfaceId> {
    let source = h.url("/reader-source");
    let surface = h
        .apply(Effect::CreateReaderView {
            tab,
            source,
            html: html.to_owned(),
        })
        .ok()??;
    h.show(surface);
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab })?;
    Some(surface)
}

fn reader_view_has_js_off(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // The control: the same page as an ordinary tab. Its scripts, its inline handler and its image
    // events all run, so a script that changes the title is a real test of "JavaScript is off".
    let opened = h.open(T1, "/reader-js", false);
    r.check("the control loads", opened.is_some(), format!("{opened:?}"));
    let on_title = h.eval(T1, "document.title");
    let on_ran = h.eval(T1, "document.getElementById('p').getAttribute('data-ran')");
    r.check(
        "JavaScript ON (control): the page's script ran, the title changed",
        on_ran.as_deref() == Ok("yes") && on_title.as_deref() != Ok("before"),
        format!("title {on_title:?}, data-ran {on_ran:?}"),
    );
    let _ = h.eval(T1, "document.getElementById('b').click()");
    let clicked = h.eval(T1, "document.title");
    r.check(
        "JavaScript ON (control): an inline onclick ran",
        clicked.as_deref() == Ok("clicked"),
        format!("{clicked:?}"),
    );

    // The reading view with the same HTML.
    let reader = open_reader(&mut h, T2, READER_JS_HTML);
    r.check(
        "the reading view loads",
        reader.is_some(),
        format!("{reader:?}"),
    );
    h.spin(600);
    let title = h.eval(T2, "document.title");
    let ran = h.eval(T2, "document.getElementById('p').getAttribute('data-ran')");
    r.check(
        "JavaScript OFF: the page's inline script did not run (title is still `before`)",
        title.as_deref() == Ok("before") && ran.as_deref() == Ok("null"),
        format!("title {title:?}, data-ran {ran:?}"),
    );
    let _ = h.eval(T2, "document.getElementById('b').click()");
    h.spin(200);
    let clicked = h.eval(T2, "document.title");
    r.check(
        "JavaScript OFF: an inline onclick did not run, nor did the image's onload or onerror",
        clicked.as_deref() == Ok("before"),
        format!("{clicked:?}"),
    );
    // The images are loaded all the same (img-src http: is what the reading page allows).
    let tiny = h.eval(
        T2,
        "document.getElementById('i').complete && document.getElementById('i').naturalWidth",
    );
    r.check(
        "the page's image still loads (it is not script)",
        tiny.as_deref() == Ok("1"),
        format!("{tiny:?}"),
    );
    // The plan's wording: `typeof window` refused or blocked. It is neither: an `evaluateJavaScript`
    // in the app's isolated world runs with the page's JavaScript off, so it proves nothing about
    // the page. This records that, so the title test above is the real one.
    let window = h.eval(T2, "typeof window");
    r.check(
        "(`typeof window` still answers `object` in the isolated world: it cannot prove JavaScript is off)",
        window.as_deref() == Ok("object"),
        format!("{window:?}"),
    );
}

/// A page with a link over its top 100 points, a form, and a paragraph: the page of the lock-down
/// test, served as `/reader-link` for the controls.
const READER_LINK_HTML: &str = "<!doctype html><html><head><title>Article</title></head><body>\
    <a id=\"a\" href=\"/reader-away\" style=\"display:block;position:absolute;left:0;top:0;width:300px;height:100px\">away</a>\
    <form id=\"f\" action=\"/reader-away\"><input name=\"q\" value=\"x\"></form>\
    <p id=\"p\">the article</p></body></html>";

/// The link's centre in the window (800 x 600, origin bottom left).
const LINK_AT: (f64, f64) = (150.0, 550.0);

fn reader_view_is_locked_down_and_silent(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // Controls first: the same page as an ordinary tab. A click on its link, a script's navigation
    // and a window it opens all happen, so what the reading view refuses is a refusal, not a miss.
    h.open(T2, "/reader-link", false);
    h.seen.clear();
    let clicked = h.click(T2, LINK_AT.0, LINK_AT.1, NSEventModifierFlags::empty());
    h.wait(5000, |e| matches!(e, WebEvent::Committed { .. }));
    h.spin(300);
    let went = h.eval(T2, "location.pathname");
    r.check(
        "control: a click on the link navigates an ordinary view",
        clicked && went.as_deref() == Ok("/reader-away"),
        format!("{went:?}"),
    );
    for (what, script) in [
        ("location.href", "location.href = '/reader-away'"),
        ("form submit", "document.getElementById('f').submit()"),
        ("location.replace", "location.replace('/reader-away')"),
    ] {
        // A fresh load each time, with nothing left over from the one before.
        h.seen.clear();
        h.open(T2, "/reader-link", false);
        h.spin(300);
        h.seen.clear();
        let _ = h.eval(T2, script);
        h.wait(5000, |e| matches!(e, WebEvent::Committed { .. }));
        h.spin(300);
        let went = h.eval(T2, "location.pathname");
        r.check(
            &format!("control: {what} navigates an ordinary view"),
            went.as_deref() == Ok("/reader-away"),
            format!("{went:?}"),
        );
    }
    h.seen.clear();
    let _ = h.eval(T2, "String(window.open('/reader-window'))");
    h.spin(400);
    r.check(
        "control: window.open in an ordinary view is reported (a blocked pop-up, Opened)",
        h.count(|e| matches!(e, WebEvent::Opened { .. })) > 0,
        format!("{:?}", h.seen),
    );
    let _ = h.apply(Effect::DestroyView {
        tab: T2,
        snapshot: false,
    });
    h.seen.clear();

    let reader = open_reader(&mut h, T1, READER_LINK_HTML);
    r.check(
        "the reading view loads",
        reader.is_some(),
        format!("{reader:?}"),
    );
    h.spin(300);
    let reported = h
        .seen
        .iter()
        .filter(|e| {
            matches!(
                e,
                WebEvent::Committed { .. } | WebEvent::Title { .. } | WebEvent::IconLinks { .. }
            )
        })
        .count();
    r.check(
        "it reports no address, title or icon links of its page (the source's are not the tab's)",
        reported == 0,
        format!("{reported} events: {:?}", h.seen),
    );
    let base = h.url("/reader-source");
    let here = h.eval(T1, "location.href");
    r.check(
        "its base is the source's address",
        here.as_deref() == Ok(base.as_str()),
        format!("{here:?}"),
    );

    // The same click on the same link: cancelled, the view stays on its page.
    let clicked = h.click(T1, LINK_AT.0, LINK_AT.1, NSEventModifierFlags::empty());
    h.spin(800);
    let stay = format!("{}|the article", base.as_str());
    let after = h.eval(
        T1,
        "location.href + '|' + document.getElementById('p').textContent",
    );
    r.check(
        "a click on the link goes nowhere",
        clicked && after.as_deref() == Ok(stay.as_str()),
        format!("{after:?}"),
    );
    // Script navigations of every kind (the isolated world is the app's, but WebKit decides the
    // same way): a location change, a form submit, a replace, a reload, a history step.
    for (what, script) in [
        ("location.href", "location.href = '/reader-away'"),
        ("form submit", "document.getElementById('f').submit()"),
        ("location.replace", "location.replace('/reader-away')"),
        ("location.reload", "location.reload()"),
        ("history.back", "history.back()"),
    ] {
        let _ = h.eval(T1, script);
        h.spin(500);
        let still = h.eval(
            T1,
            "location.href + '|' + document.getElementById('p').textContent",
        );
        r.check(
            &format!("{what} is refused: the page stays as it was"),
            still.as_deref() == Ok(stay.as_str()),
            format!("{still:?}"),
        );
    }
    // No window: `window.open` gives nothing and no `Opened` event is sent.
    let opened = h.eval(T1, "String(window.open('/reader-window'))");
    h.spin(400);
    r.check(
        "window.open opens nothing and is not reported",
        opened.as_deref() == Ok("null")
            && h.count(|e| matches!(e, WebEvent::Opened { .. })) == 0
            && h.engine.pending_surfaces().is_empty(),
        format!("{opened:?}, {:?}", h.seen),
    );
    // The engine's own loads are refused for a reading view: it loads nothing after its page.
    let nav = h.apply(Effect::Navigate {
        tab: T1,
        url: h.url("/reader-away"),
    });
    let reload = h.apply(Effect::Reload { tab: T1 });
    let back = h.apply(Effect::Back { tab: T1 });
    r.check(
        "Navigate, Reload and Back are errors for a reading view",
        nav.is_err() && reload.is_err() && back.is_err(),
        format!("{nav:?} {reload:?} {back:?}"),
    );
    // Nothing about any of it reached the engine as a page event.
    let loud = h.count(|e| {
        matches!(
            e,
            WebEvent::Committed { .. } | WebEvent::Title { .. } | WebEvent::Dialog { .. }
        )
    });
    r.check(
        "and none of it was reported",
        loud == 0,
        format!("{:?}", h.seen),
    );
    // A crash: the engine hears of it, and the tab can be given a new view from its page.
    let crashed = h.apply(Effect::KillContentForTest { tab: T1 });
    let heard = h.wait(5000, |e| *e == WebEvent::ContentCrashed { tab: T1 });
    r.check(
        "a crash is reported (ContentCrashed)",
        crashed.is_ok() && heard.is_some(),
        format!("{crashed:?}"),
    );
}

fn reader_view_keeps_its_own_cookies_and_gets_the_rules(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // A page of the same origin as an ordinary tab in the world's store.
    h.open(T1, "/", false);
    let _ = h.eval(T1, "document.cookie = 'world=1'");
    let world = h.eval(T1, "document.cookie");

    let page = "<!doctype html><html><head><title>A</title></head><body>\
        <p id=\"p\">text</p><div id=\"ad\">an ad</div></body></html>";
    let (json, hash) = hide_ad_rules();
    let id = shield::rule_list_id(&hash);
    let _ = h.apply(Effect::InstallRules { json, hash });
    let installed = h.until(15000, |h| {
        h.engine.rules_installed().as_deref() == Some(id.as_str())
    });
    r.check(
        "the Shield list is installed",
        installed,
        format!("{:?}", h.engine.rules_error()),
    );

    let reader = open_reader(&mut h, T2, page);
    r.check(
        "the reading view loads",
        reader.is_some(),
        format!("{reader:?}"),
    );
    // Its own, empty store: the world's cookie is not there, and its own does not reach the world.
    let seen = h.eval(T2, "document.cookie");
    let _ = h.eval(T2, "document.cookie = 'reader=1'");
    let own = h.eval(T2, "document.cookie");
    let world_after = h.eval(T1, "document.cookie");
    r.check(
        "it has a data store of its own: the world's cookie is not there, its own stays out of the world",
        world.as_deref() == Ok("world=1")
            && seen.as_deref() == Ok("")
            && own.as_deref() == Ok("reader=1")
            && world_after.as_deref() == Ok("world=1"),
        format!("world {world:?}, reader sees {seen:?} then {own:?}, world after {world_after:?}"),
    );
    // The content rules are applied to it: the ad is hidden.
    let ad = ad_display(&mut h, T2);
    r.check(
        "the content rules apply to the reading view (the ad is hidden)",
        ad.as_deref() == Ok("none"),
        format!("{ad:?}"),
    );
    // A second reading view does not share the first one's cookies either.
    let second = open_reader(&mut h, T3, page);
    let other = h.eval(T3, "document.cookie");
    r.check(
        "two reading views share nothing",
        second.is_some() && other.as_deref() == Ok(""),
        format!("{other:?}"),
    );
}

fn reader_view_sleeps_without_a_nap_and_wakes_from_its_page(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let page = "<!doctype html><html><head><title>A</title></head><body>\
        <p id=\"p\">kept text</p></body></html>";
    let first = open_reader(&mut h, T1, page);
    r.check(
        "the reading view loads",
        first.is_some(),
        format!("{first:?}"),
    );
    // Sleeping destroys the view and keeps no interaction state (it would load the source's
    // address from the network when restored).
    let slept = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: true,
    });
    h.spin(300);
    let restore = h.apply(Effect::RestoreView { tab: T1 });
    r.check(
        "it sleeps with no nap: the view is gone and RestoreView finds nothing",
        slept == Ok(None)
            && h.engine.surface_of(T1).is_none()
            && restore.is_err()
            && h.engine.sleep_snapshot(T1).is_none(),
        format!("{slept:?} {restore:?}"),
    );
    // Waking is `CreateReaderView` again, from the page the engine kept.
    let woke = open_reader(&mut h, T1, page);
    let text = h.eval(T1, "document.getElementById('p').textContent");
    r.check(
        "it wakes from its page",
        woke.is_some() && text.as_deref() == Ok("kept text"),
        format!("{text:?}"),
    );
    // A view made over a live one replaces it (no two views for a tab).
    let again = open_reader(&mut h, T1, page);
    r.check(
        "a second CreateReaderView for the tab replaces the first",
        again.is_some() && again != woke,
        format!("{again:?} vs {woke:?}"),
    );
}

fn reader_view_can_be_searched(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let page = "<!doctype html><html><head><title>A</title></head><body>\
        <p>a reading page, that a reader reads, and reads on</p></body></html>";
    open_reader(&mut h, T1, page);
    // Find is the app's own script in the isolated world: it works with the page's JavaScript off.
    let found = find_start(&mut h, T1, "read");
    r.check(
        "find works in a reading view (JavaScript off)",
        found == status(1, 4, false),
        format!("{found:?}"),
    );
}

/// The pages of `reader_page_script_stops_at_its_caps`: `/reader-script?<case>` is a small page whose
/// own script, as it loads, brings the page to the edge of one of the script's caps (the page's
/// elements, its characters, its address) or over it. The cases are exact: the script's caps are
/// `getElementsByTagName("*").length > 200000`, `outerHTML.length > 2000000` and
/// `location.href.length > 2048`.
fn reader_script_page(path: &str) -> String {
    let case = path.split_once('?').map_or("", |(_, q)| q);
    let script = match case {
        "dom-at-cap" | "dom-over" => {
            let total = if case == "dom-at-cap" {
                200_000
            } else {
                200_001
            };
            format!(
                "var n = {total} - document.getElementsByTagName('*').length; \
                 for (var i = 0; i < n; i++) document.body.appendChild(document.createElement('i'));"
            )
        }
        "text-at-cap" | "text-over" => {
            let total = if case == "text-at-cap" {
                2_000_000
            } else {
                2_000_001
            };
            format!(
                "var h = document.documentElement.outerHTML.length; \
                 document.body.appendChild(document.createTextNode('x'.repeat({total} - h)));"
            )
        }
        "url-at-cap" | "url-over" => {
            let total = if case == "url-at-cap" { 2_048 } else { 2_049 };
            format!(
                "history.pushState(null, '', '/' + 'a'.repeat({total} - location.origin.length - 1));"
            )
        }
        _ => String::new(),
    };
    format!(
        "<!doctype html><html><head><title>reader-script</title></head><body>\
         <p>hello reader script</p><script>{script}</script></body></html>"
    )
}

/// The pages of `page_text_script_cuts_one_unit_past_the_cap`: `/page-text?<n>` is a page whose
/// text is `n` letters `a`, then an emoji (a surrogate pair), then ten `b` (made by its own script).
fn page_text_page(path: &str) -> String {
    let n: usize = path
        .split_once('?')
        .and_then(|(_, q)| q.parse().ok())
        .unwrap_or(0);
    format!(
        "<!doctype html><html><head><title>page-text</title></head><body><div id=\"t\"></div>\
         <script>document.getElementById('t').textContent = 'a'.repeat({n}) + '\\u{{1F600}}' + \
         'b'.repeat(10);</script></body></html>"
    )
}

/// Task 17 (B1, R1/R5): the script `page.text` sends, run in a real page. A short page answers its
/// text whole. A page over `MAX_PAGE_TEXT_UNITS` answers exactly one unit past it (the engine cuts
/// that last unit off and marks the answer `truncated`), also when that unit is half of a pair
/// (read as U+FFFD, no abort), and a page of a million characters crosses no more than that.
fn page_text_script_cuts_one_unit_past_the_cap(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let cap = emblem_engine::cmds::MAX_PAGE_TEXT_UNITS;
    let script = emblem_engine::cmds::page_text_script();
    let units = |t: &str| t.encode_utf16().count();
    let answer = |h: &mut H, n: usize| -> Result<String, String> {
        h.open(T1, &format!("/page-text?{n}"), false)
            .ok_or_else(|| format!("{n}: the page did not load"))?;
        h.eval(T1, &script)
    };
    let small = answer(&mut h, 5);
    r.check(
        "a short page answers its text whole",
        small.as_deref() == Ok("aaaaa\u{1F600}bbbbbbbbbb"),
        format!("{small:?}"),
    );
    // The pair starts at the cut: its first half is the one unit past the cap.
    let split = answer(&mut h, cap);
    r.check(
        "a page whose pair starts at the cap answers the cap and a U+FFFD, no abort",
        split
            .as_ref()
            .is_ok_and(|t| units(t) == cap + 1 && t.ends_with("a\u{fffd}")),
        format!("{:?}", split.as_ref().map(|t| (units(t), t.chars().last()))),
    );
    // The pair ends at the cut: it is the last thing sent, whole.
    let whole = answer(&mut h, cap - 1);
    r.check(
        "a page whose pair ends one past the cap sends it whole",
        whole
            .as_ref()
            .is_ok_and(|t| units(t) == cap + 1 && t.ends_with("a\u{1F600}")),
        format!("{:?}", whole.as_ref().map(|t| (units(t), t.chars().last()))),
    );
    let big = answer(&mut h, 1_000_000);
    r.check(
        "a page of a million characters sends the cap and one unit",
        big.as_ref().is_ok_and(|t| units(t) == cap + 1),
        format!("{:?}", big.as_ref().map(|t| units(t))),
    );
}

fn reader_page_script_stops_at_its_caps(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // The script the engine sends, as it is (`reader.toggle`): never executed by a test before.
    let script = emblem_engine::cmds::reader_page_script();
    let answer = |h: &mut H, case: &str| -> Result<String, String> {
        h.open(T1, &format!("/reader-script?{case}"), false)
            .ok_or_else(|| format!("{case}: the page did not load"))?;
        h.eval(T1, &script)
    };
    // A small page: the address, a line break, the page's HTML.
    let small = answer(&mut h, "small");
    let want = format!("{}\n<html", h.url("/reader-script?small").as_str());
    r.check(
        "a small page answers its address, a line break and its HTML",
        small
            .as_ref()
            .is_ok_and(|t| t.starts_with(&want) && t.contains("hello reader script")),
        format!(
            "{:?}",
            small
                .as_ref()
                .map(|t| t.chars().take(80).collect::<String>())
        ),
    );
    // Each cap, at the cap (the text is sent) and one over (the marker is).
    for (what, at, over) in [
        ("elements (200,000)", "dom-at-cap", "dom-over"),
        ("characters (2,000,000)", "text-at-cap", "text-over"),
        ("address (2,048 characters)", "url-at-cap", "url-over"),
    ] {
        let at_cap = answer(&mut h, at);
        r.check(
            &format!("exactly at the cap of {what} the page's text is sent"),
            at_cap
                .as_ref()
                .is_ok_and(|t| t.starts_with("http://127.0.0.1:") && t.contains("\n<html")),
            format!(
                "{:?}",
                at_cap
                    .as_ref()
                    .map(|t| (t.len(), t.chars().take(40).collect::<String>()))
            ),
        );
        let past = answer(&mut h, over);
        r.check(
            &format!("one over the cap of {what} the answer is `!too-large`, nothing of the page"),
            past.as_deref() == Ok("!too-large"),
            format!(
                "{:?}",
                past.as_ref()
                    .map(|t| t.chars().take(40).collect::<String>())
            ),
        );
    }
}

// ---- data stores by key (P5, S2) ----------------------------------------------------------------
//
// Each test runs in a test world of its own, `t5s2-<pid>-<n>`, so no store of these tests is the one
// of any other test or of a real profile (R9); each ends by removing the WebKit data it made. (One
// name for all of them left the world's cookie of one test in the next one's: WebKit keeps a store
// for the rest of the process.)

const T4: TabId = TabId(4);

fn s2_world_name() -> String {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("t5s2-{}-{n}", std::process::id())
}

/// The key of a signed-out space (`Some(space)`) or of another profile's shared store (`None`).
fn s2_key(profile: &str, space: Option<u64>) -> StoreKey {
    let profile = ProfileId::parse(profile).unwrap_or_else(|_| ProfileId::personal());
    match space {
        Some(n) => StoreKey::Space(profile, SpaceId::from_raw(n)),
        None => StoreKey::Profile(profile),
    }
}

type MaybeStore = Option<Retained<WKWebsiteDataStore>>;

fn same_store(a: &MaybeStore, b: &MaybeStore) -> bool {
    matches!((a, b), (Some(a), Some(b)) if std::ptr::eq(&**a, &**b))
}

fn store_uuid(store: &MaybeStore) -> Option<String> {
    // SAFETY: a property read of a live store on the main thread.
    let id = unsafe { store.as_ref()?.identifier() }?;
    Some(id.UUIDString().to_string().to_lowercase())
}

fn spin_ms(ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        let date = NSDate::dateWithTimeIntervalSinceNow(0.02);
        // SAFETY: reading an immutable framework constant.
        NSRunLoop::currentRunLoop().runMode_beforeDate(unsafe { NSDefaultRunLoopMode }, &date);
    }
}

const SET_COOKIE_A: &str = "document.cookie = 'k=a; path=/'; document.cookie";

/// Asks WebKit to remove the identified store `id` (cleanup of what a test made), again while it
/// refuses (a view still lives), for about 25 s. `Ok` when it is gone, else WebKit's last reason.
fn remove_identified_store(mtm: MainThreadMarker, id: &[u8; 16]) -> Result<(), String> {
    let Some(uuid) = NSUUID::from_string(&NSString::from_str(&config::uuid_text(id))) else {
        return Err("no NSUUID".to_owned());
    };
    let mut last = "no answer".to_owned();
    for _ in 0..5 {
        let answer: Rc<RefCell<Option<Option<String>>>> = Rc::new(RefCell::new(None));
        let slot = Rc::clone(&answer);
        let done = RcBlock::new(move |error: *mut NSError| {
            wk::guard(|| {
                // SAFETY: WebKit passes a valid NSError or nil, alive for the call.
                let reason =
                    unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
                *slot.borrow_mut() = Some(reason);
            })
        });
        // SAFETY: a live NSUUID and block on the main thread; WebKit copies the handler and calls
        // it once.
        unsafe {
            WKWebsiteDataStore::removeDataStoreForIdentifier_completionHandler(&uuid, &done, mtm)
        };
        let until = Instant::now() + Duration::from_secs(4);
        while answer.borrow().is_none() && Instant::now() < until {
            spin_ms(20);
        }
        match answer.borrow().clone() {
            Some(None) => return Ok(()),
            Some(Some(reason)) => last = reason,
            None => {}
        }
        spin_ms(3000);
    }
    Err(last)
}

/// The identifiers WebKit lists as persistent data stores now (lower-case text).
fn listed_store_ids(mtm: MainThreadMarker) -> Vec<String> {
    let answer: Rc<RefCell<Option<Vec<String>>>> = Rc::new(RefCell::new(None));
    let slot = Rc::clone(&answer);
    let done = RcBlock::new(move |ids: std::ptr::NonNull<NSArray<NSUUID>>| {
        wk::guard(|| {
            // SAFETY: WebKit passes a valid array, alive for the call.
            let list = unsafe { ids.as_ref() }
                .iter()
                .map(|u| u.UUIDString().to_string().to_lowercase())
                .collect();
            *slot.borrow_mut() = Some(list);
        })
    });
    // SAFETY: a live block on the main thread; WebKit copies the handler and calls it once.
    unsafe { WKWebsiteDataStore::fetchAllDataStoreIdentifiers(&done, mtm) };
    let until = Instant::now() + Duration::from_secs(5);
    while answer.borrow().is_none() && Instant::now() < until {
        spin_ms(20);
    }
    answer.borrow().clone().unwrap_or_default()
}

/// The identifiers (text) of the stores the tests made, for the sweep at the end of the run.
static SWEEP: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Notes what a store test of `world` left in WebKit (its own store and those of `keys`) for the
/// sweep at the end of the run (`s2_sweep`). WebKit will not remove a store that a view of this
/// process used, for the rest of the process, so this cannot remove them now: a fresh process
/// does, at the end. Call after the harness is dropped.
fn scrub_world(world: &World, keys: &[StoreKey]) {
    for key in std::iter::once(&StoreKey::World).chain(keys) {
        if let Some(id) = config::key_store_id(world, key)
            && let Ok(mut list) = SWEEP.lock()
        {
            list.push(config::uuid_text(&id));
        }
    }
}

/// A child of this test binary (`--s2-child <mode> …`): it runs one job in a fresh process, where
/// WebKit holds none of the stores of this one. Modes: `remove <uuid>…` (remove those stores) and
/// `launch <world> <dir>` (start an engine on the folder, as the next launch of the app does).
/// Prints its checks like a test; the exit code says whether all passed.
fn s2_child(mtm: MainThreadMarker, args: &[String]) -> i32 {
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let mut r = Report {
        passed: 0,
        failed: 0,
    };
    match args.first().map(String::as_str) {
        Some("remove") => {
            // WebKit crashes removing a store in a process that has made none (see
            // `config::remove_store`): the engine's own store is what a launch has; here the
            // default one.
            // SAFETY: a class property read on the main thread.
            std::mem::forget(unsafe { WKWebsiteDataStore::defaultDataStore(mtm) });
            for text in &args[1..] {
                let id = parse_uuid(text);
                let outcome = id.map_or(Err("not a uuid".to_owned()), |id| {
                    remove_identified_store(mtm, &id)
                });
                r.check(
                    &format!("removed {text}"),
                    outcome.is_ok(),
                    format!("{outcome:?}"),
                );
            }
        }
        Some("launch") if args.len() == 3 => {
            // The engine is the FIRST WebKit call of this process, as in the app: WebKit crashes
            // (SIGSEGV on its IO queue) when `fetchAllDataStoreIdentifiers` or a store removal is
            // the first call, before anything of WebKit exists (see `config::remove_store`), so
            // nothing of the harness may ask WebKit anything before the engine is made. What the
            // last run left is checked by the parent; this child checks it is gone.
            let (world, dir) = (&args[1], std::path::PathBuf::from(&args[2]));
            let a = s2_key("personal", Some(2));
            let Ok(world) = World::parse(world) else {
                return 2;
            };
            let id = config::key_store_id(&world, &a).map(|b| config::uuid_text(&b));
            let Some(mut h) = H::at_world(mtm, 0, &args[1], dir, None, &mut r) else {
                return 2;
            };
            let listed = h.engine.erase_pending();
            let done = h.until(20_000, |h| h.engine.erase_pending().is_empty());
            let counts = h.engine.erase_counts();
            r.check(
                "the engine read the file at launch and tried the key once, and WebKit removed it",
                listed == [a.clone()] && done && counts.tries == 1 && counts.erased == 1,
                format!("{listed:?} {counts:?}"),
            );
            let after = listed_store_ids(mtm);
            r.check(
                "WebKit no longer lists the store",
                id.as_ref().is_some_and(|id| !after.contains(id)),
                format!("{id:?}"),
            );
            r.check(
                "and pending-erase.txt is gone",
                !h.dir.join(emblem_web_wk::erase::PENDING_FILE).exists(),
                "",
            );
        }
        Some("launch-unknown") if args.len() == 4 => {
            // A file full of well-formed keys whose stores never existed (a copied file, a store
            // already removed by hand): each is one removal WebKit has nothing to do for. The
            // launch must come through (R5: a crash here is a crash at every launch) and empty
            // the file.
            let (world, dir) = (&args[1], std::path::PathBuf::from(&args[2]));
            let Ok(count) = args[3].parse::<u64>() else {
                return 2;
            };
            let Some(mut h) = H::at_world(mtm, 0, world, dir, None, &mut r) else {
                return 2;
            };
            let listed = h.engine.erase_pending().len();
            let done = h.until(60_000, |h| h.engine.erase_pending().is_empty());
            let counts = h.engine.erase_counts();
            r.check(
                "every listed key was tried once and the list is empty",
                done && u64::try_from(listed) == Ok(count) && counts.tries == count,
                format!("{listed} listed, {counts:?}"),
            );
            r.check(
                "the file is gone",
                !h.dir.join(emblem_web_wk::erase::PENDING_FILE).exists(),
                "",
            );
            let works = h.apply(Effect::CreateView {
                tab: T1,
                url: None,
                private: false,
                share_store_with: None,
                store: StoreKey::World,
            });
            r.check(
                "and the engine still makes views",
                matches!(works, Ok(Some(_))),
                format!("{works:?}"),
            );
        }
        _ => return 2,
    }
    i32::from(r.failed > 0 || r.passed == 0)
}

/// Runs a child of this binary and reports its checks as ours. True when it passed.
fn run_child(args: &[&str], r: &mut Report) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        r.check("child: current_exe", false, "");
        return false;
    };
    let out = std::process::Command::new(exe)
        .arg("--s2-child")
        .args(args)
        .output();
    let Ok(out) = out else {
        r.check("child: spawn", false, "");
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text
        .lines()
        .filter(|l| l.starts_with("  ok") || l.starts_with("  FAIL"))
    {
        println!("  [child] {}", line.trim_start());
        if line.starts_with("  ok") {
            r.passed += 1;
        } else {
            r.failed += 1;
        }
    }
    if !out.status.success() {
        r.check("child: exit status", false, format!("{:?}", out.status));
    }
    out.status.success()
}

/// The end of the run: the stores the tests made are removed by a fresh process.
fn s2_sweep(r: &mut Report) {
    let ids: Vec<String> = SWEEP.lock().map(|l| l.clone()).unwrap_or_default();
    if ids.is_empty() {
        return;
    }
    let mut args = vec!["remove"];
    args.extend(ids.iter().map(String::as_str));
    println!(
        "sweep: removing {} test stores in a fresh process",
        ids.len()
    );
    run_child(&args, r);
}

fn parse_uuid(text: &str) -> Option<[u8; 16]> {
    let hex: String = text.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 {
        return None;
    }
    let mut out = [0_u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn stores_keep_cookies_apart(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let name = s2_world_name();
    let Some(mut h) = H::in_world(mtm, port, &name, r) else {
        return;
    };
    let Ok(world) = World::parse(&name) else {
        return;
    };
    let (a, b) = (s2_key("personal", Some(2)), s2_key("p2", None));
    h.open_on(T1, "/p", false, StoreKey::World);
    h.open_on(T2, "/p", false, a.clone());
    h.open_on(T3, "/p", false, b.clone());
    h.open_on(T4, "/p", false, a.clone());
    let s: Vec<MaybeStore> = [T1, T2, T3, T4]
        .iter()
        .map(|t| h.engine.store_of(*t))
        .collect();
    r.check(
        "every tab has a store",
        s.iter().all(Option::is_some),
        format!("{}", s.iter().flatten().count()),
    );
    if s.iter().any(Option::is_none) {
        return;
    }
    r.check(
        "two tabs of one key share one store object; other keys have other objects",
        same_store(&s[1], &s[3])
            && !same_store(&s[0], &s[1])
            && !same_store(&s[0], &s[2])
            && !same_store(&s[1], &s[2]),
        "",
    );
    r.check(
        "the engine holds three stores, and each key's is the one its views use",
        h.engine.stores_held() == 3
            && same_store(&h.engine.store_for(&StoreKey::World), &s[0])
            && same_store(&h.engine.store_for(&a), &s[1])
            && same_store(&h.engine.store_for(&b), &s[2]),
        h.engine.stores_held(),
    );
    // SAFETY: property reads of live stores on the main thread.
    let persistent: Vec<bool> = s
        .iter()
        .flatten()
        .map(|st| unsafe { st.isPersistent() })
        .collect();
    let want =
        |key: &StoreKey| config::key_store_id(&world, key).map(|bytes| config::uuid_text(&bytes));
    r.check(
        "all persistent, each with its key's UUIDv5 identifier",
        persistent == [true; 4]
            && want(&a).is_some()
            && store_uuid(&s[0]) == want(&StoreKey::World)
            && store_uuid(&s[1]) == want(&a)
            && store_uuid(&s[2]) == want(&b)
            && store_uuid(&s[3]) == want(&a),
        format!(
            "{:?} {:?} {:?}",
            store_uuid(&s[0]),
            store_uuid(&s[1]),
            store_uuid(&s[2])
        ),
    );
    let set_a = h.eval(T2, SET_COOKIE_A);
    let in_a_again = h.eval(T4, "document.cookie");
    let in_b = h.eval(T3, "document.cookie");
    let in_world = h.eval(T1, "document.cookie");
    r.check(
        "a cookie set in space A's store is seen by A's other tab, not in store B nor the world's",
        set_a.as_deref() == Ok("k=a")
            && in_a_again.as_deref() == Ok("k=a")
            && in_b.as_deref() == Ok("")
            && in_world.as_deref() == Ok(""),
        format!("{set_a:?} {in_a_again:?} {in_b:?} {in_world:?}"),
    );
    let set_b = h.eval(T3, "document.cookie = 'k=b; path=/'; document.cookie");
    let set_w = h.eval(T1, "document.cookie = 'k=w; path=/'; document.cookie");
    let a_now = h.eval(T2, "document.cookie");
    r.check(
        "each store keeps its own value of the same cookie",
        set_b.as_deref() == Ok("k=b")
            && set_w.as_deref() == Ok("k=w")
            && a_now.as_deref() == Ok("k=a"),
        format!("{set_b:?} {set_w:?} {a_now:?}"),
    );
    drop(h);
    scrub_world(&world, &[a, b]);
}

fn a_slept_tab_wakes_on_its_own_store(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let name = s2_world_name();
    let Some(mut h) = H::in_world(mtm, port, &name, r) else {
        return;
    };
    let Ok(world) = World::parse(&name) else {
        return;
    };
    let a = s2_key("personal", Some(2));
    h.open_on(T1, "/p", false, a.clone());
    h.open_on(T2, "/p", false, StoreKey::World);
    let set_a = h.eval(T1, SET_COOKIE_A);
    let set_w = h.eval(T2, "document.cookie = 'k=w; path=/'; document.cookie");
    for tab in [T1, T2] {
        let _ = h.apply(Effect::DestroyView {
            tab,
            snapshot: true,
        });
    }
    h.until(5000, |h| {
        h.engine.sleep_snapshot(T1).is_some() && h.engine.sleep_snapshot(T2).is_some()
    });
    r.check(
        "a nap keeps the store of its view: A's for one tab, the world's for the other",
        set_a.as_deref() == Ok("k=a")
            && set_w.as_deref() == Ok("k=w")
            && h.engine.store_of(T1).is_none()
            && same_store(&h.engine.nap_store_of(T1), &h.engine.store_for(&a))
            && same_store(
                &h.engine.nap_store_of(T2),
                &h.engine.store_for(&StoreKey::World),
            ),
        "",
    );
    for tab in [T1, T2] {
        if let Ok(Some(surface)) = h.apply(Effect::RestoreView { tab }) {
            h.show(surface);
        }
        h.wait(8000, |e| *e == WebEvent::LoadFinished { tab });
    }
    let in_a = h.eval(T1, "document.cookie");
    let in_world = h.eval(T2, "document.cookie");
    r.check(
        "the restored views are on the same stores: A's cookie and the world's",
        same_store(&h.engine.store_of(T1), &h.engine.store_for(&a))
            && same_store(
                &h.engine.store_of(T2),
                &h.engine.store_for(&StoreKey::World),
            )
            && !same_store(&h.engine.store_of(T1), &h.engine.store_of(T2))
            && h.engine.stores_held() == 2
            && in_a.as_deref() == Ok("k=a")
            && in_world.as_deref() == Ok("k=w"),
        format!("{in_a:?} {in_world:?}, stores {}", h.engine.stores_held()),
    );
    // Forgotten (no snapshot) is not restorable, whatever its store was.
    let _ = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: true,
    });
    let _ = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    r.check(
        "a forgotten nap keeps no store",
        h.engine.nap_store_of(T1).is_none() && h.apply(Effect::RestoreView { tab: T1 }).is_err(),
        "",
    );
    drop(h);
    scrub_world(&world, &[a]);
}

fn a_popup_opens_on_its_openers_store(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let name = s2_world_name();
    let Some(mut h) = H::in_world(mtm, port, &name, r) else {
        return;
    };
    let Ok(world) = World::parse(&name) else {
        return;
    };
    let a = s2_key("personal", Some(2));
    h.open_on(T1, "/popup", false, a.clone());
    let set = h.eval(T1, SET_COOKIE_A);
    let clicked = h.click(T1, 200.0, 500.0, NSEventModifierFlags::empty());
    let got = h.opened(5000).as_ref().and_then(parts);
    let surface = got.as_ref().and_then(|p| p.1).unwrap_or(SurfaceId(0));
    h.spin(500);
    let adopted = h.apply(Effect::AdoptView { tab: T2, surface });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    r.check(
        "the window a page opened is on its opener's store, the very object",
        clicked
            && got.is_some()
            && adopted == Ok(Some(surface))
            && same_store(&h.engine.store_of(T2), &h.engine.store_for(&a))
            && same_store(&h.engine.store_of(T2), &h.engine.store_of(T1)),
        format!("{adopted:?}"),
    );
    h.open_on(T3, "/p", false, StoreKey::World);
    let in_popup = h.eval(T2, "document.cookie");
    let in_world = h.eval(T3, "document.cookie");
    r.check(
        "so it sees the opener's cookie, and the world's tab does not",
        set.as_deref() == Ok("k=a")
            && in_popup.as_deref() == Ok("k=a")
            && in_world.as_deref() == Ok(""),
        format!("{set:?} {in_popup:?} {in_world:?}"),
    );
    // The adopted tab sleeps on that store too.
    let _ = h.apply(Effect::DestroyView {
        tab: T2,
        snapshot: true,
    });
    let napped = same_store(&h.engine.nap_store_of(T2), &h.engine.store_for(&a));
    if let Ok(Some(surface)) = h.apply(Effect::RestoreView { tab: T2 }) {
        h.show(surface);
    }
    h.wait(8000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    let after = h.eval(T2, "document.cookie");
    r.check(
        "the adopted tab wakes on it: still A's cookie",
        napped && after.as_deref() == Ok("k=a") && h.engine.stores_held() == 2,
        format!("{after:?}"),
    );
    drop(h);
    scrub_world(&world, &[a]);
}

fn a_second_create_view_replaces_the_first(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let name = s2_world_name();
    let Some(mut h) = H::in_world(mtm, port, &name, r) else {
        return;
    };
    let Ok(world) = World::parse(&name) else {
        return;
    };
    let (a, b) = (s2_key("personal", Some(2)), s2_key("p2", Some(3)));
    let first = h.open_on(T1, "/p", false, a.clone());
    let set = h.eval(T1, SET_COOKIE_A);
    // The tab moves to space B: the engine makes its view again with the new key.
    let second = h.open_on(T1, "/p2", false, b.clone());
    let in_b = h.eval(T1, "document.cookie");
    r.check(
        "a second CreateView for a tab replaces its view: the old surface is gone, one view, on B",
        set.as_deref() == Ok("k=a")
            && first.is_some()
            && second.is_some()
            && first != second
            && first.is_some_and(|s| h.engine.native_view(s).is_none())
            && h.engine.views_held() == 1
            && h.engine.surface_of(T1) == second
            && h.engine.pending_surfaces().is_empty()
            && same_store(&h.engine.store_of(T1), &h.engine.store_for(&b))
            && in_b.as_deref() == Ok(""),
        format!(
            "{first:?} -> {second:?}, views {}, B's cookie {in_b:?}",
            h.engine.views_held()
        ),
    );
    // Back to A: its store kept the cookie while the tab was elsewhere.
    h.open_on(T1, "/p3", false, a.clone());
    let back = h.eval(T1, "document.cookie");
    // A sleeping tab that moves: its nap is dropped, the new view is on the new key.
    let _ = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: true,
    });
    let napped = h.engine.nap_store_of(T1).is_some();
    h.open_on(T1, "/p4", false, b.clone());
    r.check(
        "back on A the cookie is there; a sleeping tab that moves loses its nap",
        back.as_deref() == Ok("k=a")
            && napped
            && h.engine.nap_store_of(T1).is_none()
            && h.apply(Effect::RestoreView { tab: T1 }).is_err()
            && h.engine.views_held() == 1
            && same_store(&h.engine.store_of(T1), &h.engine.store_for(&b)),
        format!("{back:?}"),
    );
    // A private view for the tab ignores the key: its own non-persistent store, not in the map.
    h.open_on(T1, "/p5", true, a.clone());
    let private_cookie = h.eval(T1, "document.cookie");
    // SAFETY: a property read of a live store on the main thread.
    let persistent = h
        .engine
        .store_of(T1)
        .is_some_and(|s| unsafe { s.isPersistent() });
    r.check(
        "a private tab ignores the key: a store of its own, empty, and not one of the engine's",
        !persistent
            && private_cookie.as_deref() == Ok("")
            && !same_store(&h.engine.store_of(T1), &h.engine.store_for(&a))
            && h.engine.stores_held() == 3,
        format!("{private_cookie:?}, stores {}", h.engine.stores_held()),
    );
    drop(h);
    scrub_world(&world, &[a, b]);
}

/// How many cookies `store` holds, asked of WebKit (`None` when it does not answer in 5 s).
fn cookies_in(store: &Retained<WKWebsiteDataStore>) -> Option<usize> {
    let answer: Rc<RefCell<Option<usize>>> = Rc::new(RefCell::new(None));
    let slot = Rc::clone(&answer);
    let done = RcBlock::new(move |cookies: std::ptr::NonNull<NSArray<NSHTTPCookie>>| {
        wk::guard(|| {
            // SAFETY: WebKit passes a valid array, alive for the call.
            *slot.borrow_mut() = Some(unsafe { cookies.as_ref() }.len());
        })
    });
    // SAFETY: a live store and block on the main thread; WebKit copies the handler and calls it
    // once.
    unsafe { store.httpCookieStore().getAllCookies(&done) };
    let until = Instant::now() + Duration::from_secs(5);
    while answer.borrow().is_none() && Instant::now() < until {
        spin_ms(20);
    }
    *answer.borrow()
}

fn erase_empties_the_data_at_once_and_keeps_the_store_listed(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let name = s2_world_name();
    let Some(mut h) = H::in_world(mtm, port, &name, r) else {
        return;
    };
    let Ok(world) = World::parse(&name) else {
        return;
    };
    let a = s2_key("personal", Some(2));
    h.open_on(T1, "/p", false, a.clone());
    let set = h.eval(T1, SET_COOKIE_A);
    // The test keeps the store to look into it after the erase (the engine lets go of its own).
    let held = h.engine.store_for(&a);
    let before = held.as_ref().and_then(cookies_in);
    let file = h.dir.join(emblem_web_wk::erase::PENDING_FILE);
    // The engine destroys the views first, then erases.
    let destroyed = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    let started = h.apply(Effect::EraseStore { key: a.clone() });
    r.check(
        "the key is listed in pending-erase.txt at once, WebKit asked, the engine lets go of the store",
        set.as_deref() == Ok("k=a")
            && before == Some(1)
            && destroyed == Ok(None)
            && started == Ok(None)
            && h.engine.erase_pending() == [a.clone()]
            && std::fs::read_to_string(&file).ok().as_deref() == Some("space:personal:2\n")
            && h.engine.erase_counts().tries == 1
            && h.engine.store_for(&a).is_none()
            && h.engine.stores_held() == 1,
        format!("{started:?} {:?} {:?}", h.engine.erase_pending(), h.engine.erase_counts()),
    );
    let emptied = h.until(10_000, |h| h.engine.erase_counts().emptied >= 1);
    let after = held.as_ref().and_then(cookies_in);
    r.check(
        "the cookie is gone at once, before the store can be removed",
        emptied && after == Some(0),
        format!(
            "cookies {before:?} -> {after:?}, {:?}",
            h.engine.erase_counts()
        ),
    );
    // Three tries at 0, 3 and 15 s. WebKit keeps a store a view used for the rest of the run
    // ("Data store is in use"), so the key stays listed for the next launch; a WebKit that does
    // remove it ends with the key unlisted and the file gone. Either way both agree.
    drop(held);
    let began = Instant::now();
    let tried = h.until(25_000, |h| h.engine.erase_counts().tries >= 3);
    h.spin(1500);
    let counts = h.engine.erase_counts();
    let pending = h.engine.erase_pending();
    let kept = pending == [a.clone()] && file.exists() && counts.erased == 0;
    let removed = pending.is_empty() && !file.exists() && counts.erased == 1;
    r.check(
        "the tries end after 15 s: the store is removed, or stays listed for the next launch",
        tried && (kept || removed) && began.elapsed() >= Duration::from_secs(14),
        format!(
            "{counts:?} {pending:?} after {} ms",
            began.elapsed().as_millis()
        ),
    );
    drop(h);
    scrub_world(&world, &[a]);
}

fn erase_refuses_the_world_and_removes_an_unused_store_at_once(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let name = s2_world_name();
    let Some(mut h) = H::in_world(mtm, port, &name, r) else {
        return;
    };
    let Ok(world) = World::parse(&name) else {
        return;
    };
    let never_made = s2_key("p9", None);
    h.open_on(T2, "/p", false, StoreKey::World);
    let set_w = h.eval(T2, "document.cookie = 'k=w; path=/'; document.cookie");
    let world_refused = h.apply(Effect::EraseStore {
        key: StoreKey::World,
    });
    let in_world = h.eval(T2, "document.cookie");
    r.check(
        "the world's store is never erased this way: refused, not listed, its cookie kept",
        world_refused.is_err()
            && h.engine.erase_pending().is_empty()
            && !h.dir.join(emblem_web_wk::erase::PENDING_FILE).exists()
            && h.engine.stores_held() == 1
            && set_w.as_deref() == Ok("k=w")
            && in_world.as_deref() == Ok("k=w"),
        format!("{world_refused:?} {in_world:?}"),
    );
    // A key no view of this run used: WebKit removes it by identifier at once.
    let none = h.apply(Effect::EraseStore {
        key: never_made.clone(),
    });
    let cleared = h.until(10_000, |h| h.engine.erase_pending().is_empty());
    let counts = h.engine.erase_counts();
    r.check(
        "a key no view used is removed at the first try and is not left listed",
        none == Ok(None)
            && cleared
            && counts.tries == 1
            && counts.erased == 1
            && counts.emptied == 0
            && !h.dir.join(emblem_web_wk::erase::PENDING_FILE).exists(),
        format!("{none:?} {counts:?}"),
    );
    drop(h);
    scrub_world(&world, &[never_made]);
}

fn an_erase_is_cancelled_when_its_key_is_wanted_again(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let name = s2_world_name();
    let Some(mut h) = H::in_world(mtm, port, &name, r) else {
        return;
    };
    let Ok(world) = World::parse(&name) else {
        return;
    };
    let a = s2_key("personal", Some(2));
    h.open_on(T1, "/p", false, a.clone());
    let _set = h.eval(T1, SET_COOKIE_A);
    let file = h.dir.join(emblem_web_wk::erase::PENDING_FILE);
    let _ = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    let started = h.apply(Effect::EraseStore { key: a.clone() });
    let listed = h.engine.erase_pending() == [a.clone()] && file.exists();
    // A space with the same key is made before the erase went through (ids can be reused).
    h.open_on(T2, "/p", false, a.clone());
    r.check(
        "a view made on the key cancels its erase: not listed, no file",
        started == Ok(None) && listed && h.engine.erase_pending().is_empty() && !file.exists(),
        format!("{:?}", h.engine.erase_pending()),
    );
    // Past the 3 s and 15 s tries WebKit is not asked again: the store is in use and wanted.
    h.spin(4500);
    let works = h.eval(T2, SET_COOKIE_A);
    r.check(
        "the later tries do nothing: no further ask of WebKit, the new view works",
        h.engine.erase_counts().tries == 1 && works.as_deref() == Ok("k=a"),
        format!("{:?} {works:?}", h.engine.erase_counts()),
    );
    drop(h);
    scrub_world(&world, &[a]);
}

fn an_erase_left_in_the_file_is_retried_at_the_next_launch(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let name = s2_world_name();
    let Ok(world) = World::parse(&name) else {
        return;
    };
    let Ok(dir) = tempfile::tempdir() else {
        return;
    };
    let profile = dir.path().to_path_buf();
    let a = s2_key("personal", Some(2));
    let file = profile.join(emblem_web_wk::erase::PENDING_FILE);
    // This run: the store has a cookie, its view is gone, the data is erased, and WebKit will
    // not remove the store in this run. The run ends (here: the engine is dropped) with the key
    // still listed, and a file with lines no run of ours wrote.
    {
        let Some(mut h) = H::at_world(mtm, port, &name, profile.clone(), None, r) else {
            return;
        };
        h.open_on(T1, "/p", false, a.clone());
        let set = h.eval(T1, SET_COOKIE_A);
        let _ = h.apply(Effect::DestroyView {
            tab: T1,
            snapshot: false,
        });
        let _ = h.apply(Effect::EraseStore { key: a.clone() });
        h.until(10_000, |h| h.engine.erase_counts().emptied >= 1);
        r.check(
            "the first run set the cookie and the erase listed the key",
            set.as_deref() == Ok("k=a") && h.engine.erase_pending() == [a.clone()],
            format!("{set:?}"),
        );
    }
    let wrote = std::fs::write(
        &file,
        "garbage\nspace:personal:2\nworld\nspace:personal:2\n",
    );
    r.check("the file has junk lines too", wrote.is_ok(), "");
    // The store is on disk (WebKit lists it: this is what the next launch has to remove).
    let id = config::key_store_id(&world, &a).map(|b| config::uuid_text(&b));
    let listed = listed_store_ids(mtm);
    r.check(
        "WebKit lists the store the run left",
        id.as_ref().is_some_and(|id| listed.contains(id)),
        format!("{id:?} in {} stores", listed.len()),
    );
    // The next launch is a fresh process (WebKit there holds none of this process's stores).
    let child = run_child(&["launch", &name, &profile.to_string_lossy()], r);
    r.check("the next launch's checks passed", child, "");
    scrub_world(&world, &[a]);
}

/// R5: a file of well-formed keys whose stores never existed, and junk, at a launch: the fresh
/// process comes through, tries each key once and empties the file.
fn a_launch_with_a_file_of_unknown_keys_comes_through(
    _mtm: MainThreadMarker,
    _port: u16,
    r: &mut Report,
) {
    let Ok(dir) = tempfile::tempdir() else {
        return;
    };
    let mut text = String::from("garbage\nworld\n\u{0}\nspace:ghost:03\n");
    let mut count = 0_u64;
    for n in 0..128_u64 {
        text.push_str(&format!("space:ghost{n}:{n}\nprofile:ghost{n}\n"));
        count += 2;
    }
    let wrote = std::fs::write(dir.path().join(emblem_web_wk::erase::PENDING_FILE), text);
    r.check("a file of 256 unknown keys and junk", wrote.is_ok(), "");
    let name = s2_world_name();
    let child = run_child(
        &[
            "launch-unknown",
            &name,
            &dir.path().to_string_lossy(),
            &count.to_string(),
        ],
        r,
    );
    r.check("the launch came through", child, "");
    // The world's own store is left behind by the child (its engine made it).
    if let Ok(world) = World::parse(&name) {
        scrub_world(&world, &[]);
    }
}

/// P5 W2: a deleted space's running downloads are cancelled (a download holds its store).
fn erase_cancels_the_downloads_of_the_store(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let name = s2_world_name();
    let Some(mut h) = H::in_world(mtm, port, &name, r) else {
        return;
    };
    let Ok(world) = World::parse(&name) else {
        return;
    };
    let a = s2_key("personal", Some(2));
    h.open_on(T1, "/page", false, a.clone());
    h.open_on(T2, "/page", false, StoreKey::World);
    // A slow download from the view on space A, another from the world's view.
    let mut started = Vec::new();
    for tab in [T1, T2] {
        let url = h.url("/slow-file");
        let asked = h.apply(Effect::StartDownload { tab, url });
        let event = h.wait(
            5000,
            |e| matches!(e, WebEvent::DownloadStarted { tab: t, .. } if *t == tab),
        );
        started.push((asked.is_ok(), event));
    }
    let ids: Vec<Option<DownloadId>> = started
        .iter()
        .map(|(_, e)| e.as_ref().and_then(started_id))
        .collect();
    let paths: Vec<Option<String>> = started
        .iter()
        .map(|(_, e)| match e {
            Some(WebEvent::DownloadStarted { path, .. }) => Some(path.clone()),
            _ => None,
        })
        .collect();
    let (Some(id_a), Some(id_b)) = (
        ids.first().copied().flatten(),
        ids.get(1).copied().flatten(),
    ) else {
        r.check("both downloads start", false, format!("{started:?}"));
        return;
    };
    h.spin(600);
    let path_a = paths.first().cloned().flatten().unwrap_or_default();
    let partial_a = std::path::Path::new(&path_a).exists();
    r.check(
        "two downloads run, one on each store, A's has a partial file",
        h.engine.downloads_held() == 2 && partial_a,
        format!(
            "held {}, {path_a:?} exists {partial_a}",
            h.engine.downloads_held()
        ),
    );
    // The tab of the space goes, then the space is deleted: its download must not outlive it.
    let _ = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    let erased = h.apply(Effect::EraseStore { key: a.clone() });
    // Well inside the 4 s the world's download takes, so it is still held (one left).
    h.until(1500, |h| h.engine.downloads_held() <= 1);
    let failed_a = h.wait(
        500,
        |e| matches!(e, WebEvent::DownloadFailed { id, resumable: false } if *id == id_a),
    );
    r.check(
        "EraseStore cancels the space's download: a failure that cannot resume, no partial file",
        erased == Ok(None)
            && failed_a.is_some()
            && !std::path::Path::new(&path_a).exists()
            && h.engine.downloads_held() == 1,
        format!(
            "{erased:?} {failed_a:?} held {} exists {}",
            h.engine.downloads_held(),
            std::path::Path::new(&path_a).exists()
        ),
    );
    // The world's download is not a space's: it goes on and finishes, and A's never does.
    let done_b = h.wait(15_000, |e| *e == WebEvent::DownloadFinished { id: id_b });
    let done_a = h.count(|e| *e == WebEvent::DownloadFinished { id: id_a });
    r.check(
        "the other store's download finishes; the erased one's never does",
        done_b.is_some() && done_a == 0 && h.engine.downloads_held() == 0,
        format!("{done_b:?} {done_a} held {}", h.engine.downloads_held()),
    );
    drop(h);
    scrub_world(&world, &[a]);
}

/// P5 W2: `seed_download_ids` raises the next download id and never lowers it.
fn download_ids_are_seeded_and_never_lowered(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/page", false);
    let mut ids: Vec<Option<DownloadId>> = Vec::new();
    // `H::new` numbers from 1.
    for seed in [None, Some(500), Some(3), Some(0), Some(600), None] {
        if let Some(next) = seed {
            h.engine.seed_download_ids(next);
        }
        let url = h.url("/attach");
        let asked = h.apply(Effect::StartDownload { tab: T1, url });
        let started = h.wait(5000, |e| started_id(e).is_some());
        let id = started.as_ref().and_then(started_id);
        let done = h.wait(5000, |e| {
            id.is_some_and(|id| *e == WebEvent::DownloadFinished { id })
        });
        r.check(
            &format!("seed {seed:?}: a download starts and finishes"),
            asked.is_ok() && done.is_some(),
            format!("{asked:?} {started:?}"),
        );
        ids.push(id);
    }
    let want = [1, 500, 501, 502, 600, 601].map(|n| Some(DownloadId(n)));
    r.check(
        "ids number from the seed, a lower seed changes nothing",
        ids == want,
        format!("{ids:?}"),
    );
}

fn run(name: &str, mtm: MainThreadMarker, port: u16, r: &mut Report) {
    match name {
        "erase_cancels_the_downloads_of_the_store" => {
            erase_cancels_the_downloads_of_the_store(mtm, port, r)
        }
        "download_ids_are_seeded_and_never_lowered" => {
            download_ids_are_seeded_and_never_lowered(mtm, port, r)
        }
        "a_launch_with_a_file_of_unknown_keys_comes_through" => {
            a_launch_with_a_file_of_unknown_keys_comes_through(mtm, port, r)
        }
        "stores_keep_cookies_apart" => stores_keep_cookies_apart(mtm, port, r),
        "a_slept_tab_wakes_on_its_own_store" => a_slept_tab_wakes_on_its_own_store(mtm, port, r),
        "a_popup_opens_on_its_openers_store" => a_popup_opens_on_its_openers_store(mtm, port, r),
        "a_second_create_view_replaces_the_first" => {
            a_second_create_view_replaces_the_first(mtm, port, r)
        }
        "erase_empties_the_data_at_once_and_keeps_the_store_listed" => {
            erase_empties_the_data_at_once_and_keeps_the_store_listed(mtm, port, r)
        }
        "erase_refuses_the_world_and_removes_an_unused_store_at_once" => {
            erase_refuses_the_world_and_removes_an_unused_store_at_once(mtm, port, r)
        }
        "an_erase_is_cancelled_when_its_key_is_wanted_again" => {
            an_erase_is_cancelled_when_its_key_is_wanted_again(mtm, port, r)
        }
        "an_erase_left_in_the_file_is_retried_at_the_next_launch" => {
            an_erase_left_in_the_file_is_retried_at_the_next_launch(mtm, port, r)
        }
        "pip_starts_for_playing_video" => pip_starts_for_playing_video(mtm, port, r),
        "pip_gesture_question" => pip_gesture_question(mtm, port, r),
        "pip_chooses_the_largest_playing_video" => {
            pip_chooses_the_largest_playing_video(mtm, port, r)
        }
        "pip_second_request_stops_and_only_start_never_stops" => {
            pip_second_request_stops_and_only_start_never_stops(mtm, port, r)
        }
        "pip_script_leaves_nothing_behind" => pip_script_leaves_nothing_behind(mtm, port, r),
        "pip_is_bounded_and_ignores_a_hostile_page" => {
            pip_is_bounded_and_ignores_a_hostile_page(mtm, port, r)
        }
        "page_cannot_post_to_pip_handler" => page_cannot_post_to_pip_handler(mtm, port, r),
        "pip_handler_checks_shape" => pip_handler_checks_shape(mtm, port, r),
        "pip_is_allowed_on_normal_views_only" => pip_is_allowed_on_normal_views_only(mtm, port, r),
        "pip_native_state_follows_the_window" => pip_native_state_follows_the_window(mtm, port, r),
        "pip_requests_to_a_floating_video_add_one_leave_listener" => {
            pip_requests_to_a_floating_video_add_one_leave_listener(mtm, port, r)
        }
        "pip_a_real_leave_event_is_untrusted_and_the_video_is_out" => {
            pip_a_real_leave_event_is_untrusted_and_the_video_is_out(mtm, port, r)
        }
        "media_and_location_are_denied_by_the_delegate" => {
            media_and_location_are_denied_by_the_delegate(mtm, port, r)
        }
        "pip_a_page_that_swallows_the_leave_event_is_seen_by_the_native_check" => {
            pip_a_page_that_swallows_the_leave_event_is_seen_by_the_native_check(mtm, port, r)
        }
        "pip_a_forged_leave_event_is_ignored_and_the_native_check_still_says_floating" => {
            pip_a_forged_leave_event_is_ignored_and_the_native_check_still_says_floating(
                mtm, port, r,
            )
        }
        "pip_survives_a_navigation_that_is_not_a_commit" => {
            pip_survives_a_navigation_that_is_not_a_commit(mtm, port, r)
        }
        "pip_ignores_boxes_that_are_not_positive_and_finite" => {
            pip_ignores_boxes_that_are_not_positive_and_finite(mtm, port, r)
        }
        "pip_starts_for_a_tab_that_was_just_left" => {
            pip_starts_for_a_tab_that_was_just_left(mtm, port, r)
        }
        "ua_contains_safari_token" => ua_contains_safari_token(mtm, port, r),
        "save_page_writes_a_pdf_and_a_web_archive" => {
            save_page_writes_a_pdf_and_a_web_archive(mtm, port, r)
        }
        "save_page_refuses_a_link_a_folder_and_a_missing_folder" => {
            save_page_refuses_a_link_a_folder_and_a_missing_folder(mtm, port, r)
        }
        "stop_loading_ends_the_load_once" => stop_loading_ends_the_load_once(mtm, port, r),
        "reload_from_origin_ends_its_load" => reload_from_origin_ends_its_load(mtm, port, r),
        "pause_media_pauses_a_playing_tone" => pause_media_pauses_a_playing_tone(mtm, port, r),
        "print_runs_as_a_sheet_on_the_window" => print_runs_as_a_sheet_on_the_window(mtm, port, r),
        "inspector_capability_matches_the_runtime" => {
            inspector_capability_matches_the_runtime(mtm, port, r)
        }
        "inspector_opens_for_one_view_and_never_for_a_private_one" => {
            inspector_opens_for_one_view_and_never_for_a_private_one(mtm, port, r)
        }
        "isolated_eval_not_visible_to_page" => isolated_eval_not_visible_to_page(mtm, port, r),
        "private_store_is_non_persistent" => private_store_is_non_persistent(mtm, port, r),
        "rules_compile_once_then_cache_hit" => rules_compile_once_then_cache_hit(mtm, port, r),
        "default_shield_rules_compile" => default_shield_rules_compile(mtm, port, r),
        "crash_then_reload_same_view" => crash_then_reload_same_view(mtm, port, r),
        "page_editing_tells_a_field_from_a_page" => {
            page_editing_tells_a_field_from_a_page(mtm, port, r)
        }
        "page_zoom_scales_the_page_and_follows_the_level" => {
            page_zoom_scales_the_page_and_follows_the_level(mtm, port, r);
        }
        "every_load_ends" => every_load_ends(mtm, port, r),
        "an_address_over_two_mib_is_refused_by_the_policy" => {
            an_address_over_two_mib_is_refused_by_the_policy(mtm, port, r)
        }
        #[cfg(debug_assertions)]
        "an_address_over_two_mib_that_commits_is_reported_as_its_site" => {
            an_address_over_two_mib_that_commits_is_reported_as_its_site(mtm, port, r)
        }
        "same_document_and_empty_history_loads_end" => {
            same_document_and_empty_history_loads_end(mtm, port, r)
        }
        "screenshot_refuses_symlink" => screenshot_refuses_symlink(mtm, port, r),
        "sleep_and_restore" => sleep_and_restore(mtm, port, r),
        "dialogs_answer_once" => dialogs_answer_once(mtm, port, r),
        "page_strings_with_a_lone_surrogate_do_not_abort" => {
            page_strings_with_a_lone_surrogate_do_not_abort(mtm, port, r)
        }
        "alert_in_background_tab_waits" => alert_in_background_tab_waits(mtm, port, r),
        "handlers_answered_on_view_destroy" => handlers_answered_on_view_destroy(mtm, port, r),
        "basic_auth_round_trip" => basic_auth_round_trip(mtm, port, r),
        "opaque_frame_prompt_is_not_shown" => opaque_frame_prompt_is_not_shown(mtm, port, r),
        "restore_blank_tab_ends_load_and_uncovers" => {
            restore_blank_tab_ends_load_and_uncovers(mtm, port, r)
        }
        "restore_after_failed_first_load_ends" => {
            restore_after_failed_first_load_ends(mtm, port, r)
        }
        "a_refused_load_says_why_before_it_ends" => {
            a_refused_load_says_why_before_it_ends(mtm, port, r)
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
        "window_open_on_load_is_rejected" => window_open_on_load_is_rejected(mtm, port, r),
        "window_open_with_click_is_adopted" => window_open_with_click_is_adopted(mtm, port, r),
        "context_menu_new_tab_and_download_are_the_persons" => {
            context_menu_new_tab_and_download_are_the_persons(mtm, port, r)
        }
        "an_allowed_site_gets_a_live_window" => an_allowed_site_gets_a_live_window(mtm, port, r),
        "page_cannot_post_to_gesture_handler" => page_cannot_post_to_gesture_handler(mtm, port, r),
        "private_popup_shares_opener_store" => private_popup_shares_opener_store(mtm, port, r),
        "popup_flood_bounded" => popup_flood_bounded(mtm, port, r),
        "download_fixture_file_lands_in_dir" => download_fixture_file_lands_in_dir(mtm, port, r),
        "navigation_that_becomes_download_ends_its_load" => {
            navigation_that_becomes_download_ends_its_load(mtm, port, r)
        }
        "download_progress_pause_resume" => download_progress_pause_resume(mtm, port, r),
        "download_without_ranges_is_never_paused" => {
            download_without_ranges_is_never_paused(mtm, port, r)
        }
        "download_cancel_removes_partial_file" => {
            download_cancel_removes_partial_file(mtm, port, r)
        }
        "concurrent_same_name_downloads" => concurrent_same_name_downloads(mtm, port, r),
        "popup_download_lands_under_its_tab" => popup_download_lands_under_its_tab(mtm, port, r),
        "gestureless_download_asks_first" => gestureless_download_asks_first(mtm, port, r),
        "one_click_is_one_trusted_download" => one_click_is_one_trusted_download(mtm, port, r),
        "a_fragment_change_does_not_spend_the_download_gesture" => {
            a_fragment_change_does_not_spend_the_download_gesture(mtm, port, r)
        }
        "blank_popup_delayed_download_asks" => blank_popup_delayed_download_asks(mtm, port, r),
        "stalled_popup_script_navigation_asks" => {
            stalled_popup_script_navigation_asks(mtm, port, r)
        }
        "gestured_download_and_redirect_need_no_question" => {
            gestured_download_and_redirect_need_no_question(mtm, port, r)
        }
        "pending_popup_download_dies_with_its_opener" => {
            pending_popup_download_dies_with_its_opener(mtm, port, r)
        }
        "pause_races_keep_or_drop_resume_data" => {
            pause_races_keep_or_drop_resume_data(mtm, port, r)
        }
        "one_popup_per_gesture" => one_popup_per_gesture(mtm, port, r),
        "window_open_mailto_is_external" => window_open_mailto_is_external(mtm, port, r),
        "popup_window_close_closes_tab" => popup_window_close_closes_tab(mtm, port, r),
        "find_counts_and_steps" => find_counts_and_steps(mtm, port, r),
        "find_isolated_from_page" => find_isolated_from_page(mtm, port, r),
        "find_skips_hidden_and_script_text" => find_skips_hidden_and_script_text(mtm, port, r),
        "find_word_and_case_modes" => find_word_and_case_modes(mtm, port, r),
        "find_caps_report_capped" => find_caps_report_capped(mtm, port, r),
        "find_query_is_not_a_pattern" => find_query_is_not_a_pattern(mtm, port, r),
        "find_state_resets_on_navigation" => find_state_resets_on_navigation(mtm, port, r),
        "find_highlights_are_painted" => find_highlights_are_painted(mtm, port, r),
        "find_without_highlight_api_or_segmenter_still_works" => {
            find_without_highlight_api_or_segmenter_still_works(mtm, port, r)
        }
        "find_does_not_scroll_for_a_fixed_or_an_empty_match" => {
            find_does_not_scroll_for_a_fixed_or_an_empty_match(mtm, port, r)
        }
        "find_scrolls_to_match_inside_tall_block" => {
            find_scrolls_to_match_inside_tall_block(mtm, port, r)
        }
        "find_white_space_is_javascripts" => find_white_space_is_javascripts(mtm, port, r),
        "find_query_with_quotes_and_line_separators" => {
            find_query_with_quotes_and_line_separators(mtm, port, r)
        }
        "find_whole_words_with_pattern_characters" => {
            find_whole_words_with_pattern_characters(mtm, port, r)
        }
        "find_without_the_style_sheet_spi_still_counts" => {
            find_without_the_style_sheet_spi_still_counts(mtm, port, r)
        }
        "find_on_a_popup_tab" => find_on_a_popup_tab(mtm, port, r),
        "reader_view_has_js_off" => reader_view_has_js_off(mtm, port, r),
        "reader_view_is_locked_down_and_silent" => {
            reader_view_is_locked_down_and_silent(mtm, port, r)
        }
        "reader_view_keeps_its_own_cookies_and_gets_the_rules" => {
            reader_view_keeps_its_own_cookies_and_gets_the_rules(mtm, port, r)
        }
        "reader_view_sleeps_without_a_nap_and_wakes_from_its_page" => {
            reader_view_sleeps_without_a_nap_and_wakes_from_its_page(mtm, port, r)
        }
        "reader_view_can_be_searched" => reader_view_can_be_searched(mtm, port, r),
        "reader_page_script_stops_at_its_caps" => {
            reader_page_script_stops_at_its_caps(mtm, port, r)
        }
        "page_text_script_cuts_one_unit_past_the_cap" => {
            page_text_script_cuts_one_unit_past_the_cap(mtm, port, r)
        }
        "hidden_before_first_paint" => hidden_before_first_paint(mtm, port, r),
        "hidden_beats_the_pages_own_important" => {
            hidden_beats_the_pages_own_important(mtm, port, r)
        }
        "hidden_follows_the_host" => hidden_follows_the_host(mtm, port, r),
        "hidden_follows_a_redirect" => hidden_follows_a_redirect(mtm, port, r),
        "hidden_follows_between_hosts_with_the_same_sheet" => {
            hidden_follows_between_hosts_with_the_same_sheet(mtm, port, r)
        }
        "hidden_for_a_tab_is_its_own" => hidden_for_a_tab_is_its_own(mtm, port, r),
        "hidden_in_a_popup_leaves_its_opener_alone" => {
            hidden_in_a_popup_leaves_its_opener_alone(mtm, port, r)
        }
        "hidden_survives_sleep_and_wake" => hidden_survives_sleep_and_wake(mtm, port, r),
        "picker_returns_unique_in_grammar_selectors" => {
            picker_returns_unique_in_grammar_selectors(mtm, port, r)
        }
        "picker_ignores_the_pages_synthetic_events_and_the_page_never_sees_the_click" => {
            picker_ignores_the_pages_synthetic_events_and_the_page_never_sees_the_click(
                mtm, port, r,
            )
        }
        "picker_labels_never_split_a_character" => {
            picker_labels_never_split_a_character(mtm, port, r)
        }
        "picker_esc_cancels_and_leaves_nothing" => {
            picker_esc_cancels_and_leaves_nothing(mtm, port, r)
        }
        "picker_outlines_what_is_under_the_pointer" => {
            picker_outlines_what_is_under_the_pointer(mtm, port, r)
        }
        "picker_is_taken_out_by_end_pick" => picker_is_taken_out_by_end_pick(mtm, port, r),
        "page_cannot_post_to_curtain_handler" => page_cannot_post_to_curtain_handler(mtm, port, r),
        "curtain_handler_checks_lengths" => curtain_handler_checks_lengths(mtm, port, r),
        "forms_handler_is_not_in_the_page_world" => {
            forms_handler_is_not_in_the_page_world(mtm, port, r)
        }
        "forms_verdicts_match_search" => forms_verdicts_match_search(mtm, port, r),
        "forms_fill_writes_and_checks_the_origin" => {
            forms_fill_writes_and_checks_the_origin(mtm, port, r)
        }
        "forms_nothing_in_a_private_view_or_with_the_flag_off" => {
            forms_nothing_in_a_private_view_or_with_the_flag_off(mtm, port, r)
        }
        "forms_sent_then_checked" => forms_sent_then_checked(mtm, port, r),
        "forms_focus_says_where_the_field_is" => forms_focus_says_where_the_field_is(mtm, port, r),
        "forms_gone_in_place" => forms_gone_in_place(mtm, port, r),
        "forms_a_refusal_in_place_is_told_when_the_person_moves_on" => {
            forms_a_refusal_in_place_is_told_when_the_person_moves_on(mtm, port, r)
        }
        "forms_frame_gives_no_events" => forms_frame_gives_no_events(mtm, port, r),
        "forms_a_same_origin_frame_is_not_heard" => {
            forms_a_same_origin_frame_is_not_heard(mtm, port, r)
        }
        "forms_first_step_gives_its_name" => forms_first_step_gives_its_name(mtm, port, r),
        "forms_a_leaving_page_is_named_by_its_own_address" => {
            forms_a_leaving_page_is_named_by_its_own_address(mtm, port, r)
        }
        "forms_caps_what_it_posts" => forms_caps_what_it_posts(mtm, port, r),
        "forms_holds_go_on_their_own_timer" => forms_holds_go_on_their_own_timer(mtm, port, r),
        "forms_streaming_page_costs_under_a_second" => {
            forms_streaming_page_costs_under_a_second(mtm, port, r)
        }
        "forms_handler_drops_floods_and_malformed_messages" => {
            forms_handler_drops_floods_and_malformed_messages(mtm, port, r)
        }
        "agent_snapshot_form_refs_and_truncation" => {
            agent_snapshot_form_refs_and_truncation(mtm, port, r)
        }
        "agent_snapshot_same_and_cross_origin_iframes" => {
            agent_snapshot_same_and_cross_origin_iframes(mtm, port, r)
        }
        "agent_act_js_path_form_combobox_shadow_and_payment_mask" => {
            agent_act_js_path_form_combobox_shadow_and_payment_mask(mtm, port, r)
        }
        "agent_trusted_input_offscreen_spike" => agent_trusted_input_offscreen_spike(mtm, port, r),
        "agent_slice_1e_obscured_fill_form_wait_dialog_and_find_refs" => {
            agent_slice_1e_obscured_fill_form_wait_dialog_and_find_refs(mtm, port, r)
        }
        "agent_never_clicks_what_a_person_could_not" => {
            agent_never_clicks_what_a_person_could_not(mtm, port, r)
        }
        "agent_never_clicks_through_what_covers_a_frame" => {
            agent_never_clicks_through_what_covers_a_frame(mtm, port, r)
        }
        "agent_screenshot_host_marks_pixel_test" => {
            agent_screenshot_host_marks_pixel_test(mtm, port, r)
        }
        "agent_element_facts_read_twice_agree" => {
            agent_element_facts_read_twice_agree(mtm, port, r)
        }
        _ if live_work::run(name, mtm, port, r) => {}
        _ if clear_data::run(name, mtm, port, r) => {}
        _ if files::run(name, mtm, port, r) => {}
        _ => r.check(name, false, "unknown test"),
    }
}

/// MCP 3e-i: the element facts a held call is asked about, read twice in real WebKit through
/// `Effect::AgentElementFacts` (the classifier's read, then the check after Allow, with the view
/// taken out of the window and put back between), parse and agree, so a static page never answers
/// "the page changed".
fn agent_element_facts_read_twice_agree(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    use emblem_engine::cmds::{
        AgentSnapshotOutput, DEFAULT_SNAPSHOT_CHARS, SnapshotMode, agent_snapshot_script,
    };
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let Some(surface) = h.open(T1, "/agent/confirm", false) else {
        r.check("the shop loads", false, "no load");
        return;
    };
    let snap = h
        .eval(
            T1,
            &agent_snapshot_script(SnapshotMode::Interactive, None, DEFAULT_SNAPSHOT_CHARS),
        )
        .and_then(|s| {
            serde_json::from_str::<AgentSnapshotOutput>(&s).map_err(|e| format!("{e}: {s}"))
        });
    let tree = match snap {
        Ok(s) => s.tree,
        Err(e) => {
            r.check("snapshot of the shop", false, e);
            return;
        }
    };
    let ref_of = |name: &str| -> Option<String> {
        let line = tree.lines().find(|l| l.contains(&format!("\"{name}\"")))?;
        let at = line.find("[ref=")?;
        Some(line[at + 5..].split(']').next()?.to_owned())
    };
    let refs: Vec<String> = [
        "Place order",
        "Password",
        "Get report",
        "Continue to partner",
    ]
    .iter()
    .filter_map(|n| ref_of(n))
    .collect();
    r.check("four refs found", refs.len() == 4, &tree);
    let read = |h: &mut H| -> Result<String, String> {
        h.next_reply += 1;
        let reply = ReplyId(h.next_reply);
        h.apply(Effect::AgentElementFacts {
            tab: T1,
            refs: refs.clone(),
            reply,
            max_units: TEST_EVAL_UNITS,
        })?;
        match h.wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply: got, .. } if *got == reply),
        ) {
            Some(WebEvent::EvalResult { value, .. }) => value,
            _ => Err("no EvalResult in 5 s".to_owned()),
        }
    };
    let first = read(&mut h);
    if let Some(view) = h.engine.native_view(surface) {
        view.removeFromSuperview();
    }
    h.spin(1500);
    let hidden = read(&mut h);
    h.show(surface);
    h.spin(500);
    let shown = read(&mut h);
    r.check(
        "the first read answers",
        first.is_ok(),
        format!("{first:?}"),
    );
    r.check(
        "a read of a hidden view agrees",
        hidden == first,
        format!("{hidden:?}"),
    );
    r.check(
        "a read after showing agrees",
        shown == first,
        format!("{shown:?}"),
    );
}

/// ADR-009 Slice 1a: live WebKit verification of `agent_snapshot_script` in `WKContentWorld`
/// "Emblem" against `emblem_testkit::agent_fixtures` (`FORM_FIXTURE`, `DYNAMIC_FIXTURE`,
/// `large_fixture`).
fn agent_snapshot_form_refs_and_truncation(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    use emblem_engine::cmds::{
        AgentSnapshotOutput, DEFAULT_SNAPSHOT_CHARS, SnapshotMode, agent_snapshot_script,
    };

    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    r.check(
        "WkEngine reports agent_snapshot capability",
        h.engine.capabilities().agent_snapshot,
        format!("{:?}", h.engine.capabilities()),
    );

    // 1. Rich form fixture: role/name, select value, checkbox, password masking, 1-char buttons,
    //    ARIA combobox, Shadow DOM radio group, hidden exclusion, isolated-world invisibility.
    h.open(T1, "/agent/form", false);
    let raw = h.eval(
        T1,
        &agent_snapshot_script(SnapshotMode::Interactive, None, DEFAULT_SNAPSHOT_CHARS),
    );
    let parsed: Result<AgentSnapshotOutput, String> =
        raw.and_then(|s| serde_json::from_str(&s).map_err(|e| format!("parse error: {e} ({s})")));
    match parsed {
        Ok(snap) => {
            r.check(
                "interactive snapshot has snapshot_id s1",
                snap.snapshot_id == "s1",
                format!("{snap:?}"),
            );
            r.check(
                "heading Checkout with level=1",
                snap.tree.contains(r#"heading "Checkout" [level=1]"#),
                snap.tree.clone(),
            );
            r.check(
                "email textbox labelled via <label for> with value & required",
                snap.tree.contains(r#"textbox "Email address""#)
                    && snap.tree.contains("[required]")
                    && snap.tree.contains(r#"[value="ada@example.test"]"#),
                snap.tree.clone(),
            );
            r.check(
                "password field is masked as ••• and never leaks plaintext",
                snap.tree.contains(r#"textbox "Password""#)
                    && snap.tree.contains(r#"[value="•••"]"#)
                    && !snap.tree.contains("super-secret-password"),
                snap.tree.clone(),
            );
            r.check(
                "select combobox preserves selected option text",
                snap.tree.contains(r#"combobox "Country""#)
                    && snap.tree.contains(r#"[value="Thailand"]"#)
                    && snap.tree.contains(r#"option "Thailand""#)
                    && snap.tree.contains("[selected]"),
                snap.tree.clone(),
            );
            r.check(
                "checkbox preserves checked state",
                snap.tree.contains(r#"checkbox "Agree to terms""#)
                    && snap.tree.contains("[checked]"),
                snap.tree.clone(),
            );
            r.check(
                "ARIA combobox preserves expanded & valuetext",
                snap.tree.contains(r#"combobox "Delivery speed""#)
                    && snap.tree.contains("[expanded=false]")
                    && snap.tree.contains(r#"[value="Express"]"#),
                snap.tree.clone(),
            );
            r.check(
                "single-character buttons + and - are preserved",
                snap.tree.contains(r#"button "-""#) && snap.tree.contains(r#"button "+""#),
                snap.tree.clone(),
            );
            r.check(
                "open Shadow DOM radio group is traversed",
                snap.tree.contains(r#"radiogroup "Gift wrap""#)
                    && snap.tree.contains(r#"radio "No wrap""#)
                    && snap.tree.contains(r#"radio "Ribbon wrap""#),
                snap.tree.clone(),
            );
            r.check(
                "hidden and aria-hidden text are excluded",
                !snap.tree.contains("Hidden aria-hidden secret")
                    && !snap.tree.contains("Hidden display-none secret"),
                snap.tree.clone(),
            );
            r.check(
                "interactive mode prunes plain paragraph text",
                !snap.tree.contains("Enter your shipping details."),
                snap.tree.clone(),
            );
        }
        Err(e) => r.check("interactive snapshot succeeded", false, e),
    }

    // Full mode includes paragraph text and 1-char text ("1").
    let full_raw = h.eval(
        T1,
        &agent_snapshot_script(SnapshotMode::Full, None, DEFAULT_SNAPSHOT_CHARS),
    );
    let full_parsed: Result<AgentSnapshotOutput, String> =
        full_raw.and_then(|s| serde_json::from_str(&s).map_err(|e| format!("parse error: {e}")));
    match full_parsed {
        Ok(snap) => {
            r.check(
                "full mode includes paragraph text and single-character text",
                snap.tree.contains("Enter your shipping details.")
                    && snap.tree.contains(r#"- text: "1""#),
                snap.tree,
            );
        }
        Err(e) => r.check("full snapshot succeeded", false, e),
    }

    // 2. Dynamic fixture: ref stability, subtree snapshot, and stale-ref detection.
    h.open(T1, "/agent/dynamic", false);
    let d1_raw = h.eval(
        T1,
        &agent_snapshot_script(SnapshotMode::Interactive, None, DEFAULT_SNAPSHOT_CHARS),
    );
    let d2_raw = h.eval(
        T1,
        &agent_snapshot_script(SnapshotMode::Interactive, None, DEFAULT_SNAPSHOT_CHARS),
    );
    let d1: Result<AgentSnapshotOutput, String> =
        d1_raw.and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()));
    let d2: Result<AgentSnapshotOutput, String> =
        d2_raw.and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()));
    if let (Ok(s1), Ok(s2)) = (d1, d2) {
        r.check(
            "refs stay identical across repeated snapshots when role+name are unchanged",
            s1.tree == s2.tree
                && s1.tree.contains(r#"button "Keep me" [ref=e1]"#)
                && s1.tree.contains(r#"button "Drop me" [ref=e2]"#),
            format!("s1:\n{}\ns2:\n{}", s1.tree, s2.tree),
        );
    } else {
        r.check("dynamic snapshots parsed", false, "parse failed");
    }

    // Subtree snapshot for e1 returns only that button.
    let sub_raw = h.eval(
        T1,
        &agent_snapshot_script(
            SnapshotMode::Interactive,
            Some("e1"),
            DEFAULT_SNAPSHOT_CHARS,
        ),
    );
    let sub: Result<AgentSnapshotOutput, String> =
        sub_raw.and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()));
    match sub {
        Ok(s) => r.check(
            "subtree snapshot for e1 includes Keep me and excludes Drop me",
            s.tree.contains(r#"button "Keep me" [ref=e1]"#) && !s.tree.contains("Drop me"),
            s.tree,
        ),
        Err(e) => r.check("subtree snapshot succeeded", false, e),
    }

    // Removing #drop makes e2 a stale ref.
    let _ = h.eval(T1, "document.getElementById('drop').remove(); 'ok'");
    let stale_raw = h.eval(
        T1,
        &agent_snapshot_script(
            SnapshotMode::Interactive,
            Some("e2"),
            DEFAULT_SNAPSHOT_CHARS,
        ),
    );
    r.check(
        "removed element ref answers stale-ref",
        stale_raw
            .as_deref()
            .is_ok_and(|s| s.contains("stale-ref: take a new snapshot")),
        format!("{stale_raw:?}"),
    );

    // 3. Large fixture: max_chars truncation + explicit truncation marker.
    h.open(T1, "/agent/large", false);
    let trunc_raw = h.eval(
        T1,
        &agent_snapshot_script(SnapshotMode::Interactive, None, 400),
    );
    let trunc: Result<AgentSnapshotOutput, String> =
        trunc_raw.and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()));
    match trunc {
        Ok(s) => {
            r.check(
                "large fixture truncates at max_chars with explicit marker",
                s.truncated
                    && s.tree.contains("truncated at 400 chars")
                    && s.tree.contains("Action item number 1"),
                s.tree,
            );
        }
        Err(e) => r.check("large truncated snapshot succeeded", false, e),
    }
}

/// ADR-009 Slice 1b: live WebKit verification of `WKFrameInfo` tracking and `Effect::AgentSnapshot`
/// across both a same-origin (`127.0.0.1`) and a cross-origin (`localhost`) iframe.
fn agent_snapshot_same_and_cross_origin_iframes(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    use emblem_engine::cmds::{
        AgentSnapshotOutput, DEFAULT_SNAPSHOT_CHARS, FRAME_NOT_FOUND_MESSAGE,
        MAX_SNAPSHOT_EVAL_UNITS, SnapshotMode,
    };

    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    r.check(
        "WkEngine reports agent_frames capability in test world",
        h.engine.capabilities().agent_frames,
        format!("{:?}", h.engine.capabilities()),
    );

    h.open(T1, "/agent/iframes", false);
    // Give the two child iframes a brief run-loop slice to finish their document-end registration.
    let _ = h.wait(400, |_| false);

    // Control: main-frame JS cannot read cross-origin iframe's DOM (SecurityError).
    let cross_blocked = h.eval(
        T1,
        "(() => { try { return document.getElementById('cross').contentDocument.title; } catch (e) { return 'blocked'; } })()",
    );
    r.check(
        "main-frame JS is blocked from reading cross-origin iframe (control)",
        cross_blocked.as_deref() == Ok("blocked"),
        format!("{cross_blocked:?}"),
    );

    let run_snap = |h: &mut H, frame: Option<&str>| -> Result<String, String> {
        h.next_reply += 1;
        let reply = ReplyId(h.next_reply);
        h.apply(Effect::AgentSnapshot {
            tab: T1,
            mode: SnapshotMode::Interactive,
            ref_id: None,
            frame: frame.map(str::to_owned),
            max_chars: DEFAULT_SNAPSHOT_CHARS,
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        })?;
        match h.wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
        ) {
            Some(WebEvent::EvalResult { value, .. }) => value,
            _ => Err("no EvalResult in 5 s".to_owned()),
        }
    };

    // 1. Multi-frame snapshot (frame: None) captures main + same-origin + cross-origin iframes.
    let raw = run_snap(&mut h, None);
    match raw.and_then(|s| {
        serde_json::from_str::<serde_json::Value>(&s).map_err(|e| format!("parse: {e} ({s})"))
    }) {
        Ok(val) => {
            let main_tree = val["main"]["tree"].as_str().unwrap_or_default();
            r.check(
                "main frame includes Main continue button",
                main_tree.contains(r#"button "Main continue" [ref=e1]"#),
                main_tree.to_owned(),
            );
            let frames = val["frames"].as_array();
            let count = frames.map_or(0, Vec::len);
            r.check(
                "both same-origin and cross-origin iframes are captured",
                count == 2,
                format!("frames={count}: {val}"),
            );
            let all_frames_text = val["frames"].to_string();
            r.check(
                "same-origin iframe Street textbox & Save address button captured with frame prefix",
                all_frames_text.contains("Street")
                    && all_frames_text.contains("Save address")
                    && all_frames_text.contains(":e1"),
                all_frames_text.clone(),
            );
            r.check(
                "cross-origin iframe Card PIN masked as ••• and Authorize button captured",
                all_frames_text.contains("Card PIN")
                    && all_frames_text.contains("•••")
                    && !all_frames_text.contains("4242")
                    && all_frames_text.contains("Authorize"),
                all_frames_text,
            );
        }
        Err(e) => r.check("multi-frame snapshot succeeded", false, e),
    }

    // 2. Single-frame filter (`frame: Some("f1")`) returns only that frame's snapshot.
    let f1_raw = run_snap(&mut h, Some("f1"));
    let f1_parsed: Result<AgentSnapshotOutput, String> =
        f1_raw.and_then(|s| serde_json::from_str(&s).map_err(|e| format!("parse: {e} ({s})")));
    match f1_parsed {
        Ok(snap) => {
            r.check(
                "frame f1 snapshot returns child frame content with f1: ref prefix",
                snap.tree.contains("[ref=f1:e1]") && !snap.tree.contains("Main continue"),
                snap.tree,
            );
        }
        Err(e) => r.check("single-frame f1 snapshot succeeded", false, e),
    }

    // 3. Unknown frame (`frame: Some("f99")`) answers frame-not-found.
    let bad_raw = run_snap(&mut h, Some("f99"));
    r.check(
        "unknown frame answers frame-not-found",
        bad_raw
            .as_deref()
            .is_ok_and(|s| s.contains(FRAME_NOT_FOUND_MESSAGE)),
        format!("{bad_raw:?}"),
    );
}

/// ADR-009 Slice 1c: live WebKit verification of `Effect::AgentAct` (JS path, `is_trusted: false`)
/// on ARIA combobox, Shadow DOM radio group, `<select>` state, 1-char counter (`"+"`), and payment
/// fields (`cc-number`, `cc-csc`, `cc-exp`) masked as `"•••"`.
fn agent_act_js_path_form_combobox_shadow_and_payment_mask(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    use emblem_engine::cmds::{
        AgentAction, AgentSnapshotOutput, DEFAULT_SNAPSHOT_CHARS, MAX_SNAPSHOT_EVAL_UNITS,
        STALE_REF_MESSAGE, SnapshotMode, agent_snapshot_script,
    };

    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    r.check(
        "WkEngine reports agent_js_input=true and agent_trusted_input=true",
        h.engine.capabilities().agent_js_input && h.engine.capabilities().agent_trusted_input,
        format!("{:?}", h.engine.capabilities()),
    );

    h.open(T1, "/agent/act", false);

    // Initial snapshot to populate isolated-world refs and verify payment masking.
    let init_raw = h.eval(
        T1,
        &agent_snapshot_script(SnapshotMode::Interactive, None, DEFAULT_SNAPSHOT_CHARS),
    );
    let init: Result<AgentSnapshotOutput, String> =
        init_raw.and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()));
    let Ok(snap0) = init else {
        r.check("initial act fixture snapshot parsed", false, "parse failed");
        return;
    };
    r.check(
        "cc-number, cc-csc and cc-exp are masked as ••• in initial snapshot",
        snap0
            .tree
            .contains(r#"textbox "Card number" [ref=e2] [value="•••"]"#)
            && snap0
                .tree
                .contains(r#"textbox "Security code" [ref=e3] [value="•••"]"#)
            && snap0
                .tree
                .contains(r#"textbox "Expiration" [ref=e4] [value="•••"]"#)
            && !snap0.tree.contains("4000111122223333")
            && !snap0.tree.contains("987")
            && !snap0.tree.contains("12/29"),
        snap0.tree.clone(),
    );

    let run_act = |h: &mut H,
                   ref_id: &str,
                   action: AgentAction,
                   value: Option<&str>,
                   keys: Option<&str>,
                   checked: Option<bool>|
     -> Result<serde_json::Value, String> {
        h.next_reply += 1;
        let reply = ReplyId(h.next_reply);
        h.apply(Effect::AgentAct {
            tab: T1,
            ref_id: ref_id.to_owned(),
            action,
            value: value.map(str::to_owned),
            keys: keys.map(str::to_owned),
            checked,
            max_chars: DEFAULT_SNAPSHOT_CHARS,
            reply,
            max_units: MAX_SNAPSHOT_EVAL_UNITS,
        })?;
        match h.wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
        ) {
            Some(WebEvent::EvalResult { value: Ok(s), .. }) => {
                serde_json::from_str(&s).map_err(|e| format!("parse: {e} ({s})"))
            }
            Some(WebEvent::EvalResult { value: Err(e), .. }) => Err(e),
            _ => Err("no EvalResult in 5 s".to_owned()),
        }
    };

    // 1. Fill payment cc-number: never echoes plaintext in summary or post-action snapshot.
    let fill_cc = run_act(
        &mut h,
        "e2",
        AgentAction::Fill,
        Some("4111222233334444"),
        None,
        None,
    );
    match fill_cc {
        Ok(v) => {
            let summary = v["act"]["summary"].as_str().unwrap_or_default();
            let is_trusted = v["act"]["is_trusted"].as_bool().unwrap_or(true);
            let snap_tree = v["snapshot"]["tree"].as_str().unwrap_or_default();
            r.check(
                "fill on cc-number masks value in summary & snapshot and sets is_trusted=false",
                !is_trusted
                    && summary.contains("•••")
                    && !summary.contains("4111222233334444")
                    && !snap_tree.contains("4111222233334444"),
                v.to_string(),
            );
        }
        Err(e) => r.check("fill cc-number succeeded", false, e),
    }

    // 2. Select "Japan" in Country <select> (e5): post-action snapshot shows [value="Japan"].
    let sel = run_act(&mut h, "e5", AgentAction::Select, Some("Japan"), None, None);
    match sel {
        Ok(v) => {
            let snap_tree = v["snapshot"]["tree"].as_str().unwrap_or_default();
            r.check(
                "select updates <select> value and selected option",
                snap_tree.contains(r#"combobox "Country" [ref=e5] [value="Japan"]"#)
                    && snap_tree.contains(r#"option "Japan" [ref=e6] [selected]"#),
                snap_tree.to_owned(),
            );
        }
        Err(e) => r.check("select Country succeeded", false, e),
    }

    // 3. Check "Agree" checkbox (e9).
    let chk = run_act(&mut h, "e9", AgentAction::Check, None, None, Some(true));
    match chk {
        Ok(v) => {
            let snap_tree = v["snapshot"]["tree"].as_str().unwrap_or_default();
            r.check(
                "check sets checkbox [checked]",
                snap_tree.contains(r#"checkbox "Agree" [ref=e9] [checked]"#),
                snap_tree.to_owned(),
            );
        }
        Err(e) => r.check("check Agree succeeded", false, e),
    }

    // 4. ARIA combobox "Delivery speed" (e10): click to open, select "Express".
    let _ = run_act(&mut h, "e10", AgentAction::Click, None, None, None);
    let combo = run_act(
        &mut h,
        "e10",
        AgentAction::Select,
        Some("Express"),
        None,
        None,
    );
    match combo {
        Ok(v) => {
            let snap_tree = v["snapshot"]["tree"].as_str().unwrap_or_default();
            r.check(
                "ARIA combobox selects Express",
                snap_tree.contains(
                    r#"combobox "Delivery speed" [ref=e10] [expanded=false] [value="Express"]"#,
                ),
                snap_tree.to_owned(),
            );
        }
        Err(e) => r.check("ARIA combobox select succeeded", false, e),
    }

    // 5. Click "+" button (e12) and verify 1-char counter becomes "2" in full snapshot.
    let _ = run_act(&mut h, "e12", AgentAction::Click, None, None, None);
    let full_after = h.eval(
        T1,
        &agent_snapshot_script(SnapshotMode::Full, None, DEFAULT_SNAPSHOT_CHARS),
    );
    r.check(
        "clicking + button increments one-character counter to 2",
        full_after
            .as_deref()
            .is_ok_and(|s| s.contains(r#"- text: \"2\""#)),
        format!("{full_after:?}"),
    );

    // 6. Shadow DOM radio "Ribbon wrap" (e14): check moves [checked] onto e14.
    let radio = run_act(&mut h, "e14", AgentAction::Check, None, None, Some(true));
    match radio {
        Ok(v) => {
            let snap_tree = v["snapshot"]["tree"].as_str().unwrap_or_default();
            r.check(
                "Shadow DOM radio Ribbon wrap becomes [checked]",
                snap_tree.contains(r#"radio "Ribbon wrap" [ref=e14] [checked]"#),
                snap_tree.to_owned(),
            );
        }
        Err(e) => r.check("Shadow DOM radio check succeeded", false, e),
    }

    // 7. Stale ref answers stale-ref.
    let stale = run_act(&mut h, "e999", AgentAction::Click, None, None, None);
    r.check(
        "stale ref on agent.act answers stale-ref",
        stale
            .as_ref()
            .is_ok_and(|v| v["error"].as_str() == Some(STALE_REF_MESSAGE)),
        format!("{stale:?}"),
    );
}

const TRUSTED_SPIKE_HTML: &str = r#"<!doctype html>
<html>
<head><meta charset="utf-8"><title>Trusted Input Spike</title></head>
<body style="margin:0;padding:0;">
  <button id="btn" style="position:fixed;left:20px;top:20px;width:200px;height:80px;">Tap</button>
  <input id="box" type="text" style="position:fixed;left:20px;top:140px;width:240px;height:40px;" />
  <script>
    const log = {
      clicks: 0,
      clickTrusted: [],
      keydowns: 0,
      keyTrusted: [],
      keys: [],
      inputs: 0,
      inputTrusted: [],
    };
    function sync() {
      document.body.dataset.spike = JSON.stringify(log);
    }
    document.body.addEventListener('spike-reset', () => {
      log.clicks = 0;
      log.clickTrusted = [];
      log.keydowns = 0;
      log.keyTrusted = [];
      log.keys = [];
      log.inputs = 0;
      log.inputTrusted = [];
      document.getElementById('box').value = '';
      document.getElementById('box').blur();
      sync();
    });
    const btn = document.getElementById('btn');
    btn.addEventListener('click', (e) => {
      log.clicks += 1;
      log.clickTrusted.push(Boolean(e.isTrusted));
      sync();
    });
    const box = document.getElementById('box');
    box.addEventListener('keydown', (e) => {
      log.keydowns += 1;
      log.keyTrusted.push(Boolean(e.isTrusted));
      log.keys.push(e.key);
      sync();
    });
    box.addEventListener('input', (e) => {
      log.inputs += 1;
      log.inputTrusted.push(Boolean(e.isTrusted));
      sync();
    });
    sync();
  </script>
</body>
</html>
"#;

fn spike_probe(
    h: &mut H,
    tab: TabId,
    label: &str,
    window_num: isize,
) -> Result<serde_json::Value, String> {
    let _ = h.eval(
        tab,
        r#"(() => {
            document.body.dispatchEvent(new CustomEvent('spike-reset'));
            return 'reset';
        })()"#,
    );
    let Some(web) = h.web(tab) else {
        return Err(format!("{label}: no webview"));
    };
    let bounds = web.bounds();
    let height = bounds.size.height;
    let uptime = NSProcessInfo::processInfo().systemUptime();
    let send_click = |css_x: f64, css_y: f64| {
        let pt = NSPoint::new(css_x, height - css_y);
        let mk = |kind| {
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind,
                pt,
                NSEventModifierFlags::empty(),
                uptime,
                window_num,
                None,
                0,
                1,
                1.0,
            )
        };
        if let (Some(down), Some(up)) =
            (mk(NSEventType::LeftMouseDown), mk(NSEventType::LeftMouseUp))
        {
            web.mouseDown(&down);
            web.mouseUp(&up);
        }
    };
    let send_key_a = || {
        let chars = NSString::from_str("a");
        let mk = |kind| {
            NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind,
                NSPoint::new(0.0, 0.0),
                NSEventModifierFlags::empty(),
                uptime,
                window_num,
                None,
                &chars,
                &chars,
                false,
                0, // kVK_ANSI_A
            )
        };
        if let (Some(down), Some(up)) = (mk(NSEventType::KeyDown), mk(NSEventType::KeyUp)) {
            web.keyDown(&down);
            web.keyUp(&up);
        }
    };

    // Click button at CSS (120, 60)
    send_click(120.0, 60.0);
    // Test immediate eval (0 ms spin) to see if WebKit IPC orders mouse events before eval:
    let immediate = h.eval(
        tab,
        r#"JSON.parse(document.body.dataset.spike || '{}').clicks"#,
    );
    h.spin(80);
    // Click input at CSS (140, 160), then send key 'a'
    send_click(140.0, 160.0);
    h.spin(80);
    send_key_a();
    h.spin(80);

    let raw = h.eval(
        tab,
        r#"JSON.stringify({
            log: JSON.parse(document.body.dataset.spike || '{}'),
            value: document.getElementById('box').value,
            active: document.activeElement ? document.activeElement.id : null,
            w: window.innerWidth,
            h: window.innerHeight
        })"#,
    )?;
    let mut val: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("{label}: json err {e}: {raw}"))?;
    val["immediateClicks"] = serde_json::json!(immediate.ok());
    val["isFlipped"] = serde_json::json!(web.isFlipped());
    Ok(val)
}

/// ADR-009 Slice 1d spike: empirically measure whether AppKit `NSEvent`s (`mouseDown:`/`mouseUp:`,
/// `keyDown:`/`keyUp:`) reach a `WKWebView` with `event.isTrusted === true` across all view
/// hosting states without selecting the person's tab or activating the app.
fn agent_trusted_input_offscreen_spike(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    if h.open(T1, "/agent/trusted-spike", false).is_none() {
        r.check("open /agent/trusted-spike", false, "load timed out");
        return;
    }
    h.spin(150);

    // State A: visible in H.window (ordered front)
    let win_num = h.window.windowNumber();
    let state_a = spike_probe(&mut h, T1, "A_visible_in_window", win_num);
    println!("  [spike] A (visible in window):        {state_a:?}");

    // State B: hidden in H.window (setHidden(true)) — Emblem's previously-selected background tab
    if let Some(web) = h.web(T1) {
        web.setHidden(true);
    }
    h.spin(80);
    let state_b = spike_probe(&mut h, T1, "B_hidden_in_window", win_num);
    println!("  [spike] B (hidden in window):         {state_b:?}");

    // State C: detached from superview (no NSWindow), non-zero frame — Emblem's never-selected tab
    if let Some(web) = h.web(T1) {
        web.setHidden(false);
        web.removeFromSuperview();
        web.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(800.0, 600.0),
        ));
    }
    h.spin(80);
    let state_c = spike_probe(&mut h, T1, "C_detached_no_window", 0);
    println!("  [spike] C (detached, no NSWindow):    {state_c:?}");

    // State D: attached to an offscreen, never-ordered-front helper NSWindow
    let off_rect = NSRect::new(NSPoint::new(-20000.0, -20000.0), NSSize::new(800.0, 600.0));
    // SAFETY: NSWindow's designated initializer on the main thread; retained here and not
    // released when closed.
    let off_win = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            off_rect,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: Retained here, so AppKit must not release on close.
    unsafe { off_win.setReleasedWhenClosed(false) };
    if let (Some(web), Some(content)) = (h.web(T1), off_win.contentView()) {
        web.setFrame(content.bounds());
        content.addSubview(&web);
    }
    h.spin(100);
    let off_num = off_win.windowNumber();
    let state_d = spike_probe(&mut h, T1, "D_offscreen_never_ordered", off_num);
    println!("  [spike] D (offscreen never ordered):  {state_d:?}");

    // State E: offscreen helper NSWindow ordered back (alpha 0, never key/front)
    off_win.setAlphaValue(0.0);
    off_win.orderBack(None);
    h.spin(100);
    let off_num_e = off_win.windowNumber();
    let state_e = spike_probe(&mut h, T1, "E_offscreen_order_back", off_num_e);
    println!("  [spike] E (offscreen orderBack a=0):  {state_e:?}");

    off_win.orderOut(None);
    off_win.close();

    // State F: brand-new tab NEVER attached to any NSWindow (CreateView only, no self.show)
    let url = h.url("/agent/trusted-spike");
    let created = h.apply(Effect::CreateView {
        tab: T2,
        url: Some(url),
        private: false,
        share_store_with: None,
        store: StoreKey::World,
    });
    let _ = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    if let Some(web2) = h.web(T2) {
        web2.setFrame(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(800.0, 600.0),
        ));
    }
    h.spin(150);
    let state_f = spike_probe(&mut h, T2, "F_never_attached_nonzero_frame", 0);
    println!(
        "  [spike] F (never attached, 800x600):  {state_f:?} (created={})",
        created.is_ok()
    );

    r.check(
        "all 6 view hosting states deliver trusted click, keydown, and input",
        [&state_a, &state_b, &state_c, &state_d, &state_e, &state_f]
            .iter()
            .all(|s| {
                s.as_ref().is_ok_and(|v| {
                    v["log"]["clicks"].as_u64() == Some(1)
                        && v["log"]["clickTrusted"] == serde_json::json!([true])
                        && v["log"]["keydowns"].as_u64() == Some(1)
                        && v["log"]["keyTrusted"] == serde_json::json!([true])
                        && v["log"]["inputs"].as_u64() == Some(1)
                        && v["log"]["inputTrusted"] == serde_json::json!([true])
                        && v["value"].as_str() == Some("a")
                })
            }),
        format!(
            "A={state_a:?} B={state_b:?} C={state_c:?} D={state_d:?} E={state_e:?} F={state_f:?}"
        ),
    );

    // End-to-end `Effect::AgentAct` on a hidden background tab (never selecting or unhiding it):
    // re-attach T1 to H.window hidden, reset counters, snapshot, then run native trusted click
    // and press via Effect::AgentAct.
    if let (Some(web), Some(content)) = (h.web(T1), h.window.contentView()) {
        web.setFrame(content.bounds());
        content.addSubview(&web);
        web.setHidden(true);
    }
    h.spin(80);
    let _ = h.eval(
        T1,
        r#"(() => { document.body.dispatchEvent(new CustomEvent('spike-reset')); return 'ok'; })()"#,
    );
    // Snapshot T1 to assign refs (e1 = Tap button, e2 = textbox)
    h.next_reply += 1;
    let snap_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentSnapshot {
        tab: T1,
        mode: emblem_engine::cmds::SnapshotMode::Interactive,
        ref_id: None,
        frame: None,
        max_chars: emblem_engine::cmds::DEFAULT_SNAPSHOT_CHARS,
        reply: snap_reply,
        max_units: TEST_EVAL_UNITS,
    });
    let _ = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == snap_reply),
    );

    // 1. Native trusted click on e1 ("Tap" button) while T1 is hidden.
    h.next_reply += 1;
    let click_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentAct {
        tab: T1,
        ref_id: "e1".to_owned(),
        action: emblem_engine::cmds::AgentAction::Click,
        value: None,
        keys: None,
        checked: None,
        max_chars: emblem_engine::cmds::DEFAULT_SNAPSHOT_CHARS,
        reply: click_reply,
        max_units: TEST_EVAL_UNITS,
    });
    let click_ev = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == click_reply),
    );
    let click_json: Option<serde_json::Value> = click_ev.and_then(|e| match e {
        WebEvent::EvalResult { value: Ok(raw), .. } => serde_json::from_str(&raw).ok(),
        _ => None,
    });
    r.check(
        "Effect::AgentAct click on hidden tab reports is_trusted=true",
        click_json
            .as_ref()
            .is_some_and(|v| v["act"]["is_trusted"].as_bool() == Some(true)),
        format!("{click_json:?}"),
    );

    // 2. Native trusted press ("Enter") on e2 (textbox) while T1 is hidden.
    h.next_reply += 1;
    let key_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentAct {
        tab: T1,
        ref_id: "e2".to_owned(),
        action: emblem_engine::cmds::AgentAction::Press,
        value: None,
        keys: Some("Enter".to_owned()),
        checked: None,
        max_chars: emblem_engine::cmds::DEFAULT_SNAPSHOT_CHARS,
        reply: key_reply,
        max_units: TEST_EVAL_UNITS,
    });
    let key_ev = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == key_reply),
    );
    let key_json: Option<serde_json::Value> = key_ev.and_then(|e| match e {
        WebEvent::EvalResult { value: Ok(raw), .. } => serde_json::from_str(&raw).ok(),
        _ => None,
    });
    r.check(
        "Effect::AgentAct press Enter on hidden tab reports is_trusted=true",
        key_json
            .as_ref()
            .is_some_and(|v| v["act"]["is_trusted"].as_bool() == Some(true)),
        format!("{key_json:?}"),
    );

    let after_raw = h.eval(T1, r#"document.body.dataset.spike || '{}'"#);
    let after_val: Option<serde_json::Value> = after_raw
        .as_deref()
        .ok()
        .and_then(|s| serde_json::from_str(s).ok());
    r.check(
        "hidden tab page listeners observed trusted click and trusted Enter keydown",
        after_val.as_ref().is_some_and(|v| {
            v["clicks"].as_u64() == Some(1)
                && v["clickTrusted"] == serde_json::json!([true])
                && v["keydowns"].as_u64() == Some(1)
                && v["keyTrusted"] == serde_json::json!([true])
                && v["keys"] == serde_json::json!(["Enter"])
        }),
        format!("{after_val:?}"),
    );
    r.check(
        "hidden background tab remained hidden throughout",
        h.web(T1).is_some_and(|w| w.isHidden()),
        "web.isHidden()",
    );
    r.check(
        "WkEngine reports agent_trusted_input=true in test world",
        h.engine.capabilities().agent_trusted_input,
        format!("{:?}", h.engine.capabilities()),
    );
}

/// The JSON an agent effect answered `reply` with.
fn agent_answer(h: &mut H, reply: ReplyId) -> serde_json::Value {
    let got = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply: got, .. } if *got == reply),
    );
    match got {
        Some(WebEvent::EvalResult { value: Ok(s), .. }) => {
            serde_json::from_str(&s).unwrap_or(serde_json::Value::Null)
        }
        other => serde_json::json!({ "no_answer": format!("{other:?}") }),
    }
}
/// `Effect::AgentAct` of `action` on `ref_id`, answered.
fn agent_act_on(
    h: &mut H,
    tab: TabId,
    ref_id: &str,
    action: emblem_engine::cmds::AgentAction,
) -> serde_json::Value {
    h.next_reply += 1;
    let reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentAct {
        tab,
        ref_id: ref_id.to_owned(),
        action,
        value: None,
        keys: None,
        checked: None,
        max_chars: emblem_engine::cmds::DEFAULT_SNAPSHOT_CHARS,
        reply,
        max_units: TEST_EVAL_UNITS,
    });
    agent_answer(h, reply)
}

/// The snapshot of `tab`: every frame's tree, one after the other.
fn agent_trees(h: &mut H, tab: TabId) -> String {
    h.next_reply += 1;
    let reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentSnapshot {
        tab,
        mode: emblem_engine::cmds::SnapshotMode::Interactive,
        ref_id: None,
        frame: None,
        max_chars: emblem_engine::cmds::DEFAULT_SNAPSHOT_CHARS,
        reply,
        max_units: TEST_EVAL_UNITS,
    });
    let snap = agent_answer(h, reply);
    let mut tree = snap["main"]["tree"].as_str().unwrap_or_default().to_owned();
    for frame in snap["frames"].as_array().into_iter().flatten() {
        tree.push('\n');
        tree.push_str(frame["snapshot"]["tree"].as_str().unwrap_or_default());
    }
    tree
}

/// The ref of the element called `name` in a tree of [`agent_trees`].
fn ref_in(tree: &str, name: &str) -> String {
    tree.lines()
        .find(|l| l.contains(&format!("\"{name}\"")))
        .and_then(|l| l.split_once("[ref="))
        .and_then(|(_, rest)| rest.split(']').next())
        .unwrap_or_default()
        .to_owned()
}

/// Loads `path` in `tab`: on screen, or as an agent's own tab is (no window, no size).
fn agent_page(h: &mut H, tab: TabId, path: &str, on_screen: bool) {
    if on_screen {
        let _ = h.open(tab, path, false);
    } else {
        let url = h.url(path);
        let _ = h.apply(Effect::CreateView {
            tab,
            url: Some(url),
            private: false,
            share_store_with: None,
            store: StoreKey::World,
        });
        let _ = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab });
    }
    // Each frame says it is ready on its own time.
    h.spin(500);
}

/// #156: what a page draws over a whole frame stops an agent's click in that frame, whatever the
/// origins and however deep the frame is; a clear one is clicked, wherever on the page it is.
fn agent_never_clicks_through_what_covers_a_frame(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    use emblem_engine::cmds::AgentAction;
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    for (tab, place) in [(T1, "on screen"), (T2, "never shown")] {
        agent_page(&mut h, tab, "/agent/framed", tab == T1);
        let tree = agent_trees(&mut h, tab);
        for (name, why) in [
            ("Same-under", Some("Cookies")),
            ("Cross-under", Some("Cookies")),
            ("Deep-under", Some("Cookies")),
            ("Deep-inside-cover", Some("div#over")),
            ("Shadow-under", Some("obscured: div")),
            ("Same-clear", None),
            ("Cross-clear", None),
            ("Deep-clear", None),
            ("Shadow-clear", None),
            ("Below", None),
        ] {
            let ref_id = ref_in(&tree, name);
            let started = Instant::now();
            let got = agent_act_on(&mut h, tab, &ref_id, AgentAction::Click);
            let ms = started.elapsed().as_millis();
            let ok = match why {
                Some(why) => got["error"]
                    .as_str()
                    .is_some_and(|e| e.starts_with("obscured: ") && e.contains(why)),
                None => got["act"]["summary"].is_string(),
            };
            r.check(
                &format!(
                    "{place}: {name} is {}",
                    if why.is_some() { "refused" } else { "clicked" }
                ),
                ok,
                format!("ref={ref_id:?} {ms} ms {} {}", got["error"], got["act"]),
            );
        }
        let after = agent_trees(&mut h, tab);
        let clicked: Vec<&str> = after
            .lines()
            .filter_map(|l| l.split('"').nth(1)?.strip_suffix(" clicked"))
            .collect();
        r.check(
            &format!("{place}: only the clear ones were clicked"),
            clicked.len() == 5
                && clicked
                    .iter()
                    .all(|n| n.ends_with("clear") || *n == "Below"),
            format!("{clicked:?}"),
        );
    }
}

/// #153: an agent's click reaches only what a person could click. A button under a banner, one with
/// no size and one outside the view are refused and never clicked, in the page and in a frame, in
/// a tab on screen and in one never shown (an agent's own tab: no window, no size). What can be
/// clicked still is: a clear button, a checkbox drawn by its label. A custom element that is all
/// button inside is refused by its own ref (#177: the click would press another control than the
/// one named), and clicked by the button's.
fn agent_never_clicks_what_a_person_could_not(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    use emblem_engine::cmds::AgentAction;

    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    for (tab, place) in [(T1, "on screen"), (T2, "never shown")] {
        agent_page(&mut h, tab, "/agent/covered", tab == T1);
        let tree = agent_trees(&mut h, tab);
        let ref_of = |name: &str| ref_in(&tree, name);
        let log = |h: &mut H| {
            h.eval(
                tab,
                "(() => { const s = document.createElement('script'); \
                 s.textContent = \"document.body.dataset.log = log.join() + '|' + \
                 frames[0].log.join()\"; document.body.append(s); s.remove(); \
                 return document.body.dataset.log; })()",
            )
            .unwrap_or_else(|e| e)
        };
        let said = |got: &serde_json::Value| format!("{} {}", got["error"], got["act"]);

        for (name, why) in [
            ("Pay now", "obscured:"),
            ("Ghost", "not visible"),
            ("Parked", "not visible"),
            ("Pay in frame", "obscured:"),
            ("Custom", "another control inside: button \"Inner\""),
        ] {
            for action in [
                AgentAction::Click,
                AgentAction::Dblclick,
                AgentAction::Check,
            ] {
                let ref_id = ref_of(name);
                let got = agent_act_on(&mut h, tab, &ref_id, action);
                r.check(
                    &format!("{place}: {action:?} on {name} is refused"),
                    got["error"].as_str().is_some_and(|e| e.starts_with(why)),
                    format!("ref={ref_id:?} {}", said(&got)),
                );
            }
        }
        let clicked = log(&mut h);
        r.check(
            &format!("{place}: none of them was clicked"),
            clicked == "|",
            clicked,
        );

        for (name, trusted) in [
            ("Go on", true),
            ("Subscribe", true),
            ("OK to all of the terms and more", true),
            ("Boxless", true),
            ("Inner", true),
            ("Go in frame", false),
        ] {
            let ref_id = ref_of(name);
            let got = agent_act_on(&mut h, tab, &ref_id, AgentAction::Click);
            r.check(
                &format!("{place}: {name} is clicked"),
                got["act"]["is_trusted"].as_bool() == Some(trusted),
                format!("ref={ref_id:?} {}", said(&got)),
            );
        }
        let clicked = log(&mut h);
        // WebKit may or may not call the click a label passes on trusted: only the order counts.
        // The host hears the click on the button inside it.
        r.check(
            &format!("{place}: each got one click"),
            clicked.replace("-true", "").replace("-false", "") == "go,sub,terms,boxless,host|go",
            clicked,
        );
    }
}

/// ADR-009 Slice 1e live WebKit verification:
/// - `elementFromPoint` obscured-target rejection (`"obscured: ..."`) before native click, then
///   succeeding after dismissing the overlay;
/// - `Effect::AgentFillForm` multi-field fill (with password/payment masking) + post-action diff;
/// - `Effect::AgentFindRefs` search (never matching password plaintext);
/// - `Effect::AgentWaitFor` (`load`, `network_idle`, `text`, `ref_gone`, `ref_visible`);
/// - JS `alert`, `confirm`, and `prompt` dialogs answered via `Effect::AnswerDialog`.
fn agent_slice_1e_obscured_fill_form_wait_dialog_and_find_refs(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    use emblem_engine::cmds::{
        AgentAction, AgentWaitCondition, DEFAULT_SNAPSHOT_CHARS, SnapshotMode,
    };

    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };

    // 1. Obscured target check (/agent/obscured).
    if h.open(T1, "/agent/obscured", false).is_none() {
        r.check("open /agent/obscured", false, "load timed out");
        return;
    }
    h.spin(100);
    h.next_reply += 1;
    let snap1 = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentSnapshot {
        tab: T1,
        mode: SnapshotMode::Interactive,
        ref_id: None,
        frame: None,
        max_chars: DEFAULT_SNAPSHOT_CHARS,
        reply: snap1,
        max_units: TEST_EVAL_UNITS,
    });
    let _ = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == snap1),
    );

    // Click #pay-btn (e1) while covered by #cookie-banner -> must answer "obscured: ...".
    h.next_reply += 1;
    let obs_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentAct {
        tab: T1,
        ref_id: "e1".to_owned(),
        action: AgentAction::Click,
        value: None,
        keys: None,
        checked: None,
        max_chars: DEFAULT_SNAPSHOT_CHARS,
        reply: obs_reply,
        max_units: TEST_EVAL_UNITS,
    });
    let obs_val: Option<serde_json::Value> = h
        .wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == obs_reply),
        )
        .and_then(|e| match e {
            WebEvent::EvalResult { value: Ok(s), .. } => serde_json::from_str(&s).ok(),
            _ => None,
        });
    r.check(
        "native click on obscured button answers obscured: dialog",
        obs_val.as_ref().is_some_and(|v| {
            v["error"]
                .as_str()
                .is_some_and(|e| e.starts_with("obscured:") && e.contains("Cookie consent"))
        }),
        format!("{obs_val:?}"),
    );
    let status_before = h.eval(T1, "document.getElementById('pay-status').textContent");
    r.check(
        "obscured button was NOT clicked",
        status_before.as_deref() == Ok("pending"),
        format!("{status_before:?}"),
    );

    // Dismiss the banner (e2), then click #pay-btn (e1) -> succeeds with is_trusted: true!
    h.next_reply += 1;
    let dis_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentAct {
        tab: T1,
        ref_id: "e2".to_owned(),
        action: AgentAction::Click,
        value: None,
        keys: None,
        checked: None,
        max_chars: DEFAULT_SNAPSHOT_CHARS,
        reply: dis_reply,
        max_units: TEST_EVAL_UNITS,
    });
    let _ = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == dis_reply),
    );
    h.next_reply += 1;
    let pay_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentAct {
        tab: T1,
        ref_id: "e1".to_owned(),
        action: AgentAction::Click,
        value: None,
        keys: None,
        checked: None,
        max_chars: DEFAULT_SNAPSHOT_CHARS,
        reply: pay_reply,
        max_units: TEST_EVAL_UNITS,
    });
    let pay_val: Option<serde_json::Value> = h
        .wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == pay_reply),
        )
        .and_then(|e| match e {
            WebEvent::EvalResult { value: Ok(s), .. } => serde_json::from_str(&s).ok(),
            _ => None,
        });
    let status_after = h.eval(T1, "document.getElementById('pay-status').textContent");
    r.check(
        "after dismissing overlay, clicking Pay now succeeds with is_trusted=true",
        pay_val
            .as_ref()
            .is_some_and(|v| v["act"]["is_trusted"].as_bool() == Some(true))
            && status_after.as_deref() == Ok("paid"),
        format!("{pay_val:?} status={status_after:?}"),
    );

    // 2. AgentFillForm + AgentFindRefs on /agent/act.
    if h.open(T2, "/agent/act", false).is_none() {
        r.check("open /agent/act", false, "load timed out");
        return;
    }
    h.spin(80);
    h.next_reply += 1;
    let snap2 = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentSnapshot {
        tab: T2,
        mode: SnapshotMode::Interactive,
        ref_id: None,
        frame: None,
        max_chars: DEFAULT_SNAPSHOT_CHARS,
        reply: snap2,
        max_units: TEST_EVAL_UNITS,
    });
    let _ = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == snap2),
    );

    h.next_reply += 1;
    let fill_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentFillForm {
        tab: T2,
        fields: vec![
            ("e1".to_owned(), "grace@example.test".to_owned()),
            ("e2".to_owned(), "4111111111111111".to_owned()),
            ("e5".to_owned(), "Japan".to_owned()),
            ("e9".to_owned(), "true".to_owned()),
            ("e10".to_owned(), "Express".to_owned()),
        ],
        max_chars: DEFAULT_SNAPSHOT_CHARS,
        reply: fill_reply,
        max_units: TEST_EVAL_UNITS,
    });
    let fill_val: Option<serde_json::Value> = h
        .wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == fill_reply),
        )
        .and_then(|e| match e {
            WebEvent::EvalResult { value: Ok(s), .. } => serde_json::from_str(&s).ok(),
            _ => None,
        });
    let fill_str = format!("{fill_val:?}");
    r.check(
        "AgentFillForm fills 5 controls and masks cc-number as •••",
        fill_val.as_ref().is_some_and(|v| {
            let res = v["fill"]["results"].as_array();
            res.is_some_and(|arr| arr.len() == 5 && arr.iter().all(|x| x["ok"] == true))
                && !fill_str.contains("4111111111111111")
                && v["fill"]["results"][1]["summary"]
                    .as_str()
                    .is_some_and(|s| s.contains("•••"))
                && v["snapshot"]["tree"]
                    .as_str()
                    .is_some_and(|t| t.contains("grace@example.test") && t.contains("Japan"))
        }),
        fill_str,
    );

    h.next_reply += 1;
    let find_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentFindRefs {
        tab: T2,
        query: "delivery".to_owned(),
        max_results: 10,
        reply: find_reply,
        max_units: TEST_EVAL_UNITS,
    });
    let find_val: Option<serde_json::Value> = h
        .wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == find_reply),
        )
        .and_then(|e| match e {
            WebEvent::EvalResult { value: Ok(s), .. } => serde_json::from_str(&s).ok(),
            _ => None,
        });
    r.check(
        "AgentFindRefs locates Delivery speed combobox",
        find_val.as_ref().is_some_and(|v| {
            v["count"].as_u64() == Some(1)
                && v["matches"][0]["name"].as_str() == Some("Delivery speed")
        }),
        format!("{find_val:?}"),
    );

    h.next_reply += 1;
    let secret_find = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentFindRefs {
        tab: T2,
        query: "4111111111111111".to_owned(),
        max_results: 10,
        reply: secret_find,
        max_units: TEST_EVAL_UNITS,
    });
    let secret_val: Option<serde_json::Value> = h
        .wait(
            5000,
            |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == secret_find),
        )
        .and_then(|e| match e {
            WebEvent::EvalResult { value: Ok(s), .. } => serde_json::from_str(&s).ok(),
            _ => None,
        });
    r.check(
        "AgentFindRefs never matches secret/payment field plaintext",
        secret_val
            .as_ref()
            .is_some_and(|v| v["count"].as_u64() == Some(0)),
        format!("{secret_val:?}"),
    );

    // 3. AgentWaitFor + dialogs on /agent/wait-dialog.
    if h.open(T3, "/agent/wait-dialog", false).is_none() {
        r.check("open /agent/wait-dialog", false, "load timed out");
        return;
    }
    h.spin(80);
    h.next_reply += 1;
    let snap3 = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentSnapshot {
        tab: T3,
        mode: SnapshotMode::Full,
        ref_id: None,
        frame: None,
        max_chars: DEFAULT_SNAPSHOT_CHARS,
        reply: snap3,
        max_units: TEST_EVAL_UNITS,
    });
    let _ = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == snap3),
    );

    // Load + network_idle both succeed.
    let run_wait =
        |h: &mut H, cond: AgentWaitCondition, val: Option<&str>| -> Option<serde_json::Value> {
            h.next_reply += 1;
            let rep = ReplyId(h.next_reply);
            let _ = h.apply(Effect::AgentWaitFor {
                tab: T3,
                condition: cond,
                value: val.map(str::to_owned),
                timeout_ms: 3000,
                reply: rep,
                max_units: TEST_EVAL_UNITS,
            });
            h.wait(
                5000,
                |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == rep),
            )
            .and_then(|e| match e {
                WebEvent::EvalResult { value: Ok(s), .. } => serde_json::from_str(&s).ok(),
                _ => None,
            })
        };

    let w_load = run_wait(&mut h, AgentWaitCondition::Load, None);
    r.check(
        "AgentWaitFor load succeeds",
        w_load.as_ref().is_some_and(|v| v["met"] == true),
        format!("{w_load:?}"),
    );
    let w_idle = run_wait(&mut h, AgentWaitCondition::NetworkIdle, None);
    r.check(
        "AgentWaitFor network_idle succeeds",
        w_idle.as_ref().is_some_and(|v| v["met"] == true),
        format!("{w_idle:?}"),
    );

    // Trigger async update (120 ms) and wait for text + ref_gone (spinner e2).
    let _ = h.eval(T3, "document.getElementById('trigger-async').click(); 'ok'");
    let w_text = run_wait(
        &mut h,
        AgentWaitCondition::Text,
        Some("Order confirmed #42"),
    );
    r.check(
        "AgentWaitFor text waits for delayed DOM text",
        w_text.as_ref().is_some_and(|v| v["met"] == true),
        format!("{w_text:?}"),
    );
    let w_gone = run_wait(&mut h, AgentWaitCondition::RefGone, Some("e2"));
    r.check(
        "AgentWaitFor ref_gone sees spinner hidden",
        w_gone.as_ref().is_some_and(|v| v["met"] == true),
        format!("{w_gone:?}"),
    );
    let w_vis = run_wait(&mut h, AgentWaitCondition::RefVisible, Some("e3"));
    r.check(
        "AgentWaitFor ref_visible sees visible button",
        w_vis.as_ref().is_some_and(|v| v["met"] == true),
        format!("{w_vis:?}"),
    );

    // Prompt dialog: click #btn-prompt, catch WebEvent::Dialog, answer with DialogAnswer::Text.
    let _ = h.eval(
        T3,
        "setTimeout(() => document.getElementById('btn-prompt').click(), 10); 'ok'",
    );
    let dlg = h.wait(
        5000,
        |e| matches!(e, WebEvent::Dialog { tab, .. } if *tab == T3),
    );
    if let Some(WebEvent::Dialog {
        id: dlg_id,
        kind: DialogKind::Prompt { .. },
        ..
    }) = dlg
    {
        let _ = h.apply(Effect::AnswerDialog {
            id: dlg_id,
            answer: DialogAnswer::Text("Grace".to_owned()),
        });
        h.spin(80);
        let res = h.eval(T3, "document.getElementById('dialog-result').textContent");
        r.check(
            "prompt dialog answered with custom text updates page",
            res.as_deref() == Ok("prompt:Grace"),
            format!("{res:?}"),
        );
    } else {
        r.check("prompt dialog received", false, format!("{dlg:?}"));
    }
}

/// ADR-009 Slice 1f live WebKit pixel test: host-drawn set-of-marks boxes + ref labels on
/// `Effect::AgentScreenshot` are rendered in Rust directly onto the PNG bytes (never injected into
/// the DOM), and `ref_id` crops the PNG to the element's bounding box.
fn agent_screenshot_host_marks_pixel_test(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    use emblem_engine::cmds::{DEFAULT_SNAPSHOT_CHARS, SnapshotMode};

    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    r.check(
        "WkEngine reports agent_screenshot_marks=true in test world",
        h.engine.capabilities().agent_screenshot_marks,
        format!("{:?}", h.engine.capabilities()),
    );
    if h.open(T1, "/agent/act", false).is_none() {
        r.check("open /agent/act", false, "load timed out");
        return;
    }
    h.spin(100);

    // 1. Take snapshot so refs exist, and record DOM node count before any screenshot.
    h.next_reply += 1;
    let snap_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentSnapshot {
        tab: T1,
        mode: SnapshotMode::Interactive,
        ref_id: None,
        frame: None,
        max_chars: DEFAULT_SNAPSHOT_CHARS,
        reply: snap_reply,
        max_units: TEST_EVAL_UNITS,
    });
    let _ = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply, .. } if *reply == snap_reply),
    );
    let dom_before = h.eval(T1, "String(document.querySelectorAll('*').length)");

    // 2. Plain screenshot (no marks).
    h.next_reply += 1;
    let plain_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::Screenshot {
        tab: T1,
        name: "plain.png".to_owned(),
        reply: plain_reply,
    });
    let plain_done = h.wait(
        5000,
        |e| matches!(e, WebEvent::ScreenshotDone { reply, .. } if *reply == plain_reply),
    );
    r.check(
        "plain screenshot succeeded",
        matches!(plain_done, Some(WebEvent::ScreenshotDone { ok: true, .. })),
        format!("{plain_done:?}"),
    );

    // 3. Marked screenshot (marks: true, ref_id: None).
    h.next_reply += 1;
    let marked_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentScreenshot {
        tab: T1,
        name: "marked.png".to_owned(),
        marks: true,
        ref_id: None,
        reply: marked_reply,
    });
    let marked_done = h.wait(
        5000,
        |e| matches!(e, WebEvent::ScreenshotDone { reply, .. } if *reply == marked_reply),
    );
    r.check(
        "marked screenshot succeeded",
        matches!(marked_done, Some(WebEvent::ScreenshotDone { ok: true, .. })),
        format!("{marked_done:?}"),
    );

    // 4. DOM node count must be unchanged (marks are drawn in Rust on PNG, never in DOM).
    let dom_after = h.eval(T1, "String(document.querySelectorAll('*').length)");
    r.check(
        "DOM node count unchanged after marked screenshot (zero DOM injection)",
        dom_before.is_ok() && dom_before == dom_after,
        format!("before={dom_before:?} after={dom_after:?}"),
    );

    // 5. Pixel comparison: marked.png contains red MARK_COLOR pixels where plain.png has none.
    let shots_dir = h.dir.join(emblem_web_wk::snapshot::SCREENSHOTS);
    let plain_img = image::open(shots_dir.join("plain.png"))
        .ok()
        .map(|i| i.to_rgba8());
    let marked_img = image::open(shots_dir.join("marked.png"))
        .ok()
        .map(|i| i.to_rgba8());
    let count_red = |img: &image::RgbaImage| -> usize {
        img.pixels()
            .filter(|p| p[0] > 200 && p[1] < 60 && p[2] < 60 && p[3] == 255)
            .count()
    };
    let (plain_red, marked_red, same_dims) = match (&plain_img, &marked_img) {
        (Some(p), Some(m)) => (count_red(p), count_red(m), p.dimensions() == m.dimensions()),
        _ => (0, 0, false),
    };
    r.check(
        "marked PNG has same dimensions and host-drawn red mark pixels (plain has 0)",
        same_dims && plain_red == 0 && marked_red > 500,
        format!("same_dims={same_dims} plain_red={plain_red} marked_red={marked_red}"),
    );

    // 6. Element crop screenshot (ref_id: Some("e1")).
    h.next_reply += 1;
    let crop_reply = ReplyId(h.next_reply);
    let _ = h.apply(Effect::AgentScreenshot {
        tab: T1,
        name: "crop-e1.png".to_owned(),
        marks: false,
        ref_id: Some("e1".to_owned()),
        reply: crop_reply,
    });
    let crop_done = h.wait(
        5000,
        |e| matches!(e, WebEvent::ScreenshotDone { reply, .. } if *reply == crop_reply),
    );
    let crop_img = image::open(shots_dir.join("crop-e1.png"))
        .ok()
        .map(|i| i.to_rgba8());
    let crop_smaller = match (&plain_img, &crop_img) {
        (Some(p), Some(c)) => {
            c.width() > 0 && c.height() > 0 && c.width() < p.width() && c.height() < p.height()
        }
        _ => false,
    };
    r.check(
        "ref_id crop screenshot produces smaller element-bounded PNG",
        matches!(crop_done, Some(WebEvent::ScreenshotDone { ok: true, .. })) && crop_smaller,
        format!(
            "done={crop_done:?} plain={:?} crop={:?}",
            plain_img.as_ref().map(image::RgbaImage::dimensions),
            crop_img.as_ref().map(image::RgbaImage::dimensions)
        ),
    );
}

// ---- the page's context menu (0.1.0 F-B, F-C) and allowed sites (F-G) ------------------------

/// A stand-in for WebKit's own menu target: its action records which item sent it and, as
/// WebKit's "Open … in New Window" does, asks the page for a window on `url`.
mod menu_probe {
    use std::cell::RefCell;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSMenuItem, NSUserInterfaceItemIdentification};
    use objc2_foundation::NSString;
    use objc2_web_kit::WKWebView;

    pub struct Ivars {
        web: Retained<WKWebView>,
        url: String,
        senders: RefCell<Vec<String>>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; main thread only.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "EmblemWkTestMenuProbe"]
        #[ivars = Ivars]
        pub struct Probe;

        // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
        unsafe impl NSObjectProtocol for Probe {}

        impl Probe {
            // SAFETY: an action method, `- (void)go:(id)sender`.
            #[unsafe(method(go:))]
            fn go(&self, sender: Option<&AnyObject>) {
                let id = sender
                    .and_then(|s| s.downcast_ref::<NSMenuItem>())
                    .and_then(|i| i.identifier())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                if let Ok(mut senders) = self.ivars().senders.try_borrow_mut() {
                    senders.push(id);
                }
                let script = NSString::from_str(&format!("window.open('{}'); 1", self.ivars().url));
                // SAFETY: a live view on the main thread; no completion handler.
                unsafe {
                    self.ivars()
                        .web
                        .evaluateJavaScript_completionHandler(&script, None)
                };
            }
        }
    );

    impl Probe {
        pub fn new(mtm: MainThreadMarker, web: Retained<WKWebView>, url: &str) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(Ivars {
                web,
                url: url.to_owned(),
                senders: RefCell::new(Vec::new()),
            });
            // SAFETY: NSObject's `init` on a fresh allocation whose ivars are set.
            unsafe { msg_send![super(this), init] }
        }

        pub fn senders(&self) -> Vec<String> {
            self.ivars()
                .senders
                .try_borrow()
                .map(|s| s.clone())
                .unwrap_or_default()
        }
    }
}

/// F-B and F-C: the page view adjusts the context menu before it shows (`willOpenMenu:`), and a
/// pick of "Open Link in New Tab" or "Download Linked File" is the person's own: a background
/// tab and a download, never a blocked pop-up or nothing. The page's own `window.open` right after
/// is still blocked. (WebKit's real menu needs a real right click; its items are stood in for here
/// by items with WebKit's identifiers and a target that does what WebKit's does: ask for a window.)
fn context_menu_new_tab_and_download_are_the_persons(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    use objc2_app_kit::{NSMenu, NSMenuItem, NSUserInterfaceItemIdentification};
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup", false);
    let Some(web) = h.web(T1) else {
        r.check("T1 has a view", false, "none");
        return;
    };
    let probe = menu_probe::Probe::new(mtm, web.clone(), "/attach");
    let menu = NSMenu::new(mtm);
    let add = |id: &str, title: &str| {
        let item = NSMenuItem::new(mtm);
        item.setTitle(&NSString::from_str(title));
        item.setIdentifier(Some(&NSString::from_str(id)));
        // SAFETY: the probe outlives the menu's use of it; `go:` is its action method.
        unsafe {
            item.setTarget(Some(&probe));
            item.setAction(Some(objc2::sel!(go:)));
        }
        menu.addItem(&item);
        item
    };
    let _open = add(
        "WKMenuItemIdentifierOpenLinkInNewWindow",
        "Open Link in New Window",
    );
    let _download = add(
        "WKMenuItemIdentifierDownloadLinkedFile",
        "Download Linked File",
    );
    let copy = add("WKMenuItemIdentifierCopyLink", "Copy Link");
    let _lone = add("WKMenuItemIdentifierDownloadImage", "Download Image");
    let number = h.window.windowNumber();
    let uptime = NSProcessInfo::processInfo().systemUptime();
    let Some(event) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::RightMouseDown,
        NSPoint::new(200.0, 300.0),
        NSEventModifierFlags::empty(),
        uptime,
        number,
        None,
        0,
        1,
        1.0,
    ) else {
        r.check("a right-click event", false, "none");
        return;
    };
    web.willOpenMenu_withEvent(&menu, &event);
    let titles: Vec<String> = menu
        .itemArray()
        .iter()
        .map(|i| i.title().to_string())
        .collect();
    r.check(
        "the new-window item says New Tab, a download with nothing to carry it is gone, the rest stay",
        titles == ["Open Link in New Tab", "Download Linked File", "Copy Link"],
        format!("{titles:?}"),
    );
    let probe_obj: &objc2::runtime::AnyObject = &probe;
    let copy_kept = copy.action() == Some(objc2::sel!(go:))
        && copy.target().is_some_and(|t| std::ptr::eq(&*t, probe_obj));
    r.check("Copy Link is left as it was", copy_kept, "changed");

    // "Open Link in New Tab": WebKit's action asks for a window; it is a background tab, the
    // person's own, with no view made for WebKit.
    h.seen.clear();
    menu.performActionForItemAtIndex(0);
    let got = h.opened(3000).as_ref().and_then(parts);
    let attach = h.url("/attach").as_str().to_owned();
    r.check(
        "Open Link in New Tab: Opened with a gesture, in the background, no view",
        got == Some((T1, None, Some(attach), true, true)) && h.engine.pending_surfaces().is_empty(),
        format!("{got:?}"),
    );
    // The page's own window.open right after has no pick to use: blocked as before.
    let _ = h.eval(T1, "window.open('/attach?again'); 1");
    let script = h.opened(3000).as_ref().and_then(parts);
    r.check(
        "then the page's own window.open has no gesture and no view",
        matches!(&script, Some((o, None, _, false, false)) if *o == T1),
        format!("{script:?}"),
    );

    // "Download Linked File": the Open Link item's action runs, and its window is a download.
    h.seen.clear();
    menu.performActionForItemAtIndex(1);
    let started = h.wait(5000, |e| started_id(e).is_some());
    r.check(
        "Download Linked File: a download under T1",
        matches!(&started, Some(WebEvent::DownloadStarted { tab, .. }) if *tab == T1),
        format!("{started:?} {:?}", h.seen),
    );
    let asked = h.count(|e| matches!(e, WebEvent::Dialog { .. }));
    let opened = h.count(|e| matches!(e, WebEvent::Opened { .. }));
    r.check(
        "no question, no window",
        asked == 0 && opened == 0,
        format!("{:?}", h.seen),
    );
    let senders = probe.senders();
    r.check(
        "both picks ran WebKit's action of the Open Link item",
        senders
            == [
                "WKMenuItemIdentifierOpenLinkInNewWindow",
                "WKMenuItemIdentifierOpenLinkInNewWindow",
            ],
        format!("{senders:?}"),
    );
    let done = h.wait(5000, |e| matches!(e, WebEvent::DownloadFinished { .. }));
    r.check(
        "it finishes in the downloads folder",
        done.is_some() && h.dir.join("Downloads").join("x.bin").exists(),
        format!("{done:?}"),
    );
}

/// F-G: a page on a site the person allowed gets a live window for its `window.open` (a pending
/// view the engine adopts), not null; off the list again, null and no view.
fn an_allowed_site_gets_a_live_window(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup", false);
    h.engine
        .set_popup_sites(&BTreeSet::from(["127.0.0.1".to_owned()]));
    let live = h.eval(T1, "String(window.open('/allowed-child') !== null)");
    let got = h.opened(3000).as_ref().and_then(parts);
    r.check(
        "an allowed site's window.open returns a window: a pending view, no gesture",
        live.as_deref() == Ok("true")
            && matches!(&got, Some((o, Some(_), _, false, false)) if *o == T1),
        format!("{live:?} {got:?}"),
    );
    h.engine.set_popup_sites(&BTreeSet::new());
    let none = h.eval(T1, "String(window.open('/blocked-child') !== null)");
    let got = h.opened(3000).as_ref().and_then(parts);
    r.check(
        "off the list: null, and no view",
        none.as_deref() == Ok("false")
            && matches!(&got, Some((o, None, _, false, false)) if *o == T1),
        format!("{none:?} {got:?}"),
    );
}

// ---- downloads (P3 Task 5) ---------------------------------------------------------------------

fn started_id(e: &WebEvent) -> Option<DownloadId> {
    match e {
        WebEvent::DownloadStarted { id, .. } => Some(*id),
        _ => None,
    }
}

fn download_fixture_file_lands_in_dir(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let downloads = h.dir.join("Downloads");
    h.open(T1, "/page", false);
    // A navigation to the attachment: the server says `filename="../../x.bin"`.
    let url = h.url("/attach");
    let nav = h.apply(Effect::Navigate { tab: T1, url });
    r.check("navigate accepted", nav.is_ok(), format!("{nav:?}"));
    let first = h.wait(5000, |e| started_id(e).is_some());
    let path_ok = matches!(&first, Some(WebEvent::DownloadStarted { tab, name, path, .. })
        if *tab == T1 && name == "x.bin" && *path == downloads.join("x.bin").to_string_lossy());
    r.check(
        "the first lands as x.bin in the test downloads dir",
        path_ok,
        format!("{first:?}"),
    );
    let id1 = first.as_ref().and_then(started_id);
    let done1 = h.wait(5000, |e| {
        id1.is_some_and(|id| *e == WebEvent::DownloadFinished { id })
    });
    r.check("the first finishes", done1.is_some(), format!("{done1:?}"));
    let bytes = std::fs::read(downloads.join("x.bin"));
    r.check(
        "x.bin holds the fixture's bytes",
        bytes.as_deref().ok() == Some(ATTACHMENT),
        format!("{:?}", bytes.map(|b| b.len())),
    );
    // macOS warns before the file is first opened: it carries `com.apple.quarantine`.
    let xattr = std::process::Command::new("/usr/bin/xattr")
        .args(["-p", "com.apple.quarantine"])
        .arg(downloads.join("x.bin"))
        .output();
    let value = xattr
        .as_ref()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    r.check(
        "the finished file carries com.apple.quarantine",
        value.starts_with("0081;") || value.contains(';'),
        format!(
            "{value:?}, set by Emblem: {}",
            h.engine.downloads_quarantined()
        ),
    );
    // Nothing was written outside the folder the name pointed at.
    for outside in [h.dir.join("x.bin"), h.dir.join("..").join("x.bin")] {
        r.check(
            "nothing outside the downloads dir",
            !outside.exists(),
            outside.display(),
        );
    }
    // The same name again (a download the engine starts): x (2).bin, x.bin untouched.
    h.apply(Effect::WatchDownloads { on: true }).ok();
    let url = h.url("/attach");
    let start = h.apply(Effect::StartDownload { tab: T1, url });
    r.check(
        "startDownload accepted",
        start.is_ok(),
        format!("{start:?}"),
    );
    let second = h.wait(5000, |e| started_id(e).is_some());
    let second_ok =
        matches!(&second, Some(WebEvent::DownloadStarted { name, .. }) if name == "x (2).bin");
    r.check(
        "the second lands as x (2).bin",
        second_ok,
        format!("{second:?}"),
    );
    let id2 = second.as_ref().and_then(started_id);
    r.check(
        "a new id",
        id2.is_some() && id2 != id1,
        format!("{id1:?} {id2:?}"),
    );
    let done2 = h.wait(5000, |e| {
        id2.is_some_and(|id| *e == WebEvent::DownloadFinished { id })
    });
    r.check("the second finishes", done2.is_some(), format!("{done2:?}"));
    r.check(
        "both files are there",
        downloads.join("x.bin").exists() && downloads.join("x (2).bin").exists(),
        downloads.display(),
    );
    // no_timer_when_idle: watched, but nothing runs: no timer, and none fires.
    h.spin(200);
    let polls = h.engine.download_polls();
    h.spin(1500);
    r.check(
        "no progress timer once every download is over",
        !h.engine.download_polling() && h.engine.download_polls() == polls,
        format!(
            "polling {} polls {polls} -> {}",
            h.engine.download_polling(),
            h.engine.download_polls()
        ),
    );
}

fn navigation_that_becomes_download_ends_its_load(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/page", false);
    h.seen.clear();
    let url = h.url("/attach");
    let nav = h.apply(Effect::Navigate { tab: T1, url });
    r.check("navigate accepted", nav.is_ok(), format!("{nav:?}"));
    let ended = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "the load that became a download ends",
        ended.is_some(),
        format!("{ended:?}"),
    );
    h.spin(1500);
    let again = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "and ends once",
        again == 0,
        format!("{again} more LoadFinished"),
    );
    let started = h.count(|e| started_id(e).is_some());
    r.check("it is a download", started == 1, format!("{:?}", h.seen));
    let committed = h.count(|e| matches!(e, WebEvent::Committed { .. }));
    r.check(
        "the tab stays on its page (no commit)",
        committed == 0,
        format!("{:?}", h.seen),
    );
    // The page is still there and loads again.
    let url = h.url("/after");
    h.apply(Effect::Navigate { tab: T1, url }).ok();
    let next = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "the next load ends as usual",
        next.is_some(),
        format!("{next:?}"),
    );
}

fn download_progress_pause_resume(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/page", false);
    r.check(
        "no timer before anything runs",
        !h.engine.download_polling(),
        "idle",
    );
    let url = h.url("/slow-file");
    h.apply(Effect::StartDownload { tab: T1, url }).ok();
    let started = h.wait(5000, |e| started_id(e).is_some());
    let Some(id) = started.as_ref().and_then(started_id) else {
        r.check("the slow download starts", false, format!("{:?}", h.seen));
        return;
    };
    // Not watched: no timer, no progress.
    h.spin(800);
    let unwatched = h.count(|e| matches!(e, WebEvent::DownloadProgress { .. }));
    r.check(
        "no progress and no timer while not watched",
        unwatched == 0 && !h.engine.download_polling(),
        format!("{unwatched} progress events"),
    );
    h.apply(Effect::WatchDownloads { on: true }).ok();
    r.check(
        "watched and running: the timer runs",
        h.engine.download_polling(),
        "polling",
    );
    let progress = h.wait(
        3000,
        |e| matches!(e, WebEvent::DownloadProgress { id: i, .. } if *i == id),
    );
    r.check(
        "progress arrives while watched",
        progress.is_some(),
        format!("{progress:?}"),
    );
    // Pause: the timer stops (nothing runs), and the resume data is kept (the server sends an
    // ETag and takes ranges): no failure.
    h.apply(Effect::PauseDownload { id }).ok();
    h.spin(800);
    r.check("paused: no timer", !h.engine.download_polling(), "paused");
    let failed = h.count(|e| matches!(e, WebEvent::DownloadFailed { id: i, .. } if *i == id));
    r.check(
        "the pause kept its resume data",
        failed == 0,
        format!("{:?}", h.seen),
    );
    h.apply(Effect::ResumeDownload { id }).ok();
    let done = h.wait(15_000, |e| *e == WebEvent::DownloadFinished { id });
    r.check(
        "resumed, it finishes",
        done.is_some(),
        format!("{:?}", h.seen),
    );
    let size = std::fs::metadata(h.dir.join("Downloads").join("slow.bin")).map(|m| m.len());
    r.check(
        "the whole file is there, once",
        size.as_ref().ok() == u64::try_from(SLOW_SIZE).ok().as_ref(),
        format!("{size:?}"),
    );
    r.check(
        "a finished download is dropped by web-wk",
        h.engine.downloads_held() == 0,
        h.engine.downloads_held(),
    );
    h.spin(300);
    r.check("over: no timer", !h.engine.download_polling(), "over");
}

/// QA 0.1.0 (downloads 1): the paused-without-resume-data path. A server that says nothing of
/// ranges or of the file's version gets `DownloadStarted {no_pause: true}`, and a pause of its
/// download (which WebKit would answer with no resume data, ending it) leaves it running to its
/// end: never a failure. One with ranges and an `ETag` is `no_pause: false`.
fn download_without_ranges_is_never_paused(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/page", false);
    let url = h.url("/slow-norange");
    h.apply(Effect::StartDownload { tab: T1, url }).ok();
    let started = h.wait(5000, |e| started_id(e).is_some());
    let Some(id) = started.as_ref().and_then(started_id) else {
        r.check("the download starts", false, format!("{:?}", h.seen));
        return;
    };
    r.check(
        "a server with no ranges and no version: no pause",
        matches!(
            &started,
            Some(WebEvent::DownloadStarted { no_pause: true, .. })
        ),
        format!("{started:?}"),
    );
    h.spin(400);
    h.apply(Effect::PauseDownload { id }).ok();
    let done = h.wait(15_000, |e| {
        matches!(e, WebEvent::DownloadFinished { id: i } | WebEvent::DownloadFailed { id: i, .. } if *i == id)
    });
    r.check(
        "the pause is ignored: it runs on to its end, never a failure",
        done == Some(WebEvent::DownloadFinished { id }),
        format!("{:?}", h.seen),
    );
    let size = std::fs::metadata(h.dir.join("Downloads").join("norange.bin")).map(|m| m.len());
    r.check(
        "the whole file is there",
        size.as_ref().ok() == u64::try_from(SLOW_SIZE).ok().as_ref(),
        format!("{size:?}"),
    );
    // A server that takes ranges and names the version: Pause is offered.
    let url = h.url("/slow-file");
    h.apply(Effect::StartDownload { tab: T1, url }).ok();
    let ranged = h.wait(5000, |e| started_id(e).is_some_and(|i| i != id));
    r.check(
        "a server with ranges and an ETag: it can pause",
        matches!(
            &ranged,
            Some(WebEvent::DownloadStarted {
                no_pause: false,
                ..
            })
        ),
        format!("{ranged:?}"),
    );
    if let Some(other) = ranged.as_ref().and_then(started_id) {
        h.apply(Effect::CancelDownload { id: other }).ok();
    }
}

fn download_cancel_removes_partial_file(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/page", false);
    let file = h.dir.join("Downloads").join("slow.bin");
    // Running, then cancelled: its partial file goes.
    let url = h.url("/slow-file");
    h.apply(Effect::StartDownload { tab: T1, url }).ok();
    let id = h
        .wait(5000, |e| started_id(e).is_some())
        .as_ref()
        .and_then(started_id);
    h.spin(600);
    let partial = file.exists();
    if let Some(id) = id {
        h.apply(Effect::CancelDownload { id }).ok();
    }
    h.spin(800);
    r.check(
        "cancel while running deletes slow.bin",
        id.is_some() && !file.exists(),
        format!("partial before {partial}, after {}", file.exists()),
    );
    // Paused, then cancelled: the same.
    let url = h.url("/slow-file");
    h.apply(Effect::StartDownload { tab: T1, url }).ok();
    let id = h
        .wait(5000, |e| started_id(e).is_some())
        .as_ref()
        .and_then(started_id);
    h.spin(600);
    if let Some(id) = id {
        h.apply(Effect::PauseDownload { id }).ok();
        h.spin(500);
        h.apply(Effect::CancelDownload { id }).ok();
    }
    h.spin(800);
    let leftovers: Vec<String> = std::fs::read_dir(h.dir.join("Downloads"))
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    r.check(
        "cancel after a pause deletes its partial file too",
        id.is_some() && leftovers.is_empty(),
        format!("{leftovers:?}"),
    );
    r.check(
        "nothing held after a cancel",
        h.engine.downloads_held() == 0 && !h.engine.download_polling(),
        h.engine.downloads_held(),
    );
}

fn concurrent_same_name_downloads(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/page", false);
    for _ in 0..2 {
        let url = h.url("/slow-x");
        h.apply(Effect::StartDownload { tab: T1, url }).ok();
    }
    let mut names = Vec::new();
    for _ in 0..2 {
        if let Some(WebEvent::DownloadStarted { name, .. }) =
            h.wait(5000, |e| started_id(e).is_some())
        {
            names.push(name);
        }
    }
    names.sort();
    r.check(
        "two x.bin at once land as x.bin and x (2).bin",
        names == ["x (2).bin", "x.bin"],
        format!("{names:?}"),
    );
    let mut done = 0;
    for _ in 0..2 {
        if h.wait(15_000, |e| matches!(e, WebEvent::DownloadFinished { .. }))
            .is_some()
        {
            done += 1;
        }
    }
    let dir = h.dir.join("Downloads");
    let sizes: Vec<Option<u64>> = ["x.bin", "x (2).bin"]
        .iter()
        .map(|n| std::fs::metadata(dir.join(n)).ok().map(|m| m.len()))
        .collect();
    let whole = u64::try_from(SLOW_SIZE).ok();
    r.check(
        "both finish whole, neither over the other",
        done == 2 && sizes.iter().all(|s| *s == whole),
        format!("{done} done, sizes {sizes:?}"),
    );
}

fn popup_download_lands_under_its_tab(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/dlpopup", false);
    let clicked = h.click(T1, 400.0, 300.0, NSEventModifierFlags::empty());
    let surface = match h.opened(5000) {
        Some(WebEvent::Opened {
            surface: Some(s), ..
        }) => Some(s),
        _ => None,
    };
    r.check(
        "a click opens a pending window",
        clicked && surface.is_some(),
        format!("{surface:?}"),
    );
    let Some(surface) = surface else {
        return;
    };
    h.spin(800); // its navigation becomes a download while it is pending
    let early = h.count(|e| started_id(e).is_some());
    r.check(
        "nothing is sent while it is pending",
        early == 0,
        format!("{:?}", h.seen),
    );
    let adopted = h.apply(Effect::AdoptView { tab: T2, surface });
    r.check(
        "adopted",
        adopted == Ok(Some(surface)),
        format!("{adopted:?}"),
    );
    let started = h.wait(5000, |e| started_id(e).is_some());
    r.check(
        "the download comes under the pop-up's tab, not tab 0",
        matches!(&started, Some(WebEvent::DownloadStarted { tab, name, .. }) if *tab == T2 && name == "x.bin"),
        format!("{started:?}"),
    );
    let close = h.wait(5000, |e| *e == WebEvent::CloseRequested { tab: T2 });
    r.check(
        "its blank tab asks to close",
        close.is_some(),
        format!("{:?}", h.seen),
    );
    // The engine closes it: the download goes on without its view.
    h.apply(Effect::DestroyView {
        tab: T2,
        snapshot: false,
    })
    .ok();
    let done = h.wait(5000, |e| matches!(e, WebEvent::DownloadFinished { .. }));
    r.check(
        "it finishes, and the file is there",
        done.is_some() && h.dir.join("Downloads").join("x.bin").exists(),
        format!("{done:?}"),
    );
}

fn gestureless_download_asks_first(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let file = h.dir.join("Downloads").join("x.bin");
    let ask = |e: &WebEvent| {
        matches!(
            e,
            WebEvent::Dialog {
                kind: DialogKind::Download { .. },
                ..
            }
        )
    };
    // A page's own `location = …` to an attachment, with no click: a question, no file yet.
    h.open(T1, "/autodl", false);
    let asked = h.wait(5000, ask);
    let named = matches!(&asked, Some(WebEvent::Dialog { tab, kind: DialogKind::Download { site, name }, .. })
        if *tab == T1 && name == "x.bin" && site == "127.0.0.1");
    r.check(
        "it asks, naming the site and the file",
        named,
        format!("{asked:?}"),
    );
    h.spin(500);
    r.check(
        "nothing starts while it asks",
        h.count(|e| started_id(e).is_some()) == 0 && !file.exists(),
        format!("{:?}", h.seen),
    );
    // Cancel: no file, nothing held.
    if let Some(WebEvent::Dialog { id, .. }) = &asked {
        h.apply(Effect::AnswerDialog {
            id: *id,
            answer: DialogAnswer::Cancel,
        })
        .ok();
    }
    h.spin(800);
    r.check(
        "cancelled: no download, no file, nothing held",
        h.count(|e| started_id(e).is_some()) == 0
            && !file.exists()
            && h.engine.downloads_held() == 0
            && h.engine.pending_dialogs().is_empty(),
        format!("held {} {:?}", h.engine.downloads_held(), h.seen),
    );
    // Again, and Download: it goes ahead.
    let url = h.url("/autodl");
    h.apply(Effect::Navigate { tab: T1, url }).ok();
    let asked = h.wait(5000, ask);
    if let Some(WebEvent::Dialog { id, .. }) = &asked {
        h.apply(Effect::AnswerDialog {
            id: *id,
            answer: DialogAnswer::Accept,
        })
        .ok();
    }
    let done = h.wait(5000, |e| matches!(e, WebEvent::DownloadFinished { .. }));
    r.check(
        "Download: it lands",
        asked.is_some() && done.is_some() && file.exists(),
        format!("{asked:?} {done:?}"),
    );
    // The site is let through for the run: no question the third time.
    h.seen.clear();
    let url = h.url("/autodl");
    h.apply(Effect::Navigate { tab: T1, url }).ok();
    let third = h.wait(5000, |e| started_id(e).is_some());
    r.check(
        "allowed for the run: no question",
        third.is_some() && h.count(ask) == 0,
        format!("{third:?} {:?}", h.seen),
    );
    // A private view of the same site still asks (allows are per privacy).
    h.open(T3, "/autodl", true);
    let private = h.wait(5000, ask);
    r.check(
        "a private tab still asks",
        private.is_some(),
        format!("{:?}", h.seen),
    );
}

/// Whole-branch review F-2: one real click, whose script clicks 200 `<a download>` links, starts
/// one download without a question (the click is the person's word for one file); the others are
/// questions, at most `Desk::MAX_PER_VIEW` of them, and the web engine holds no more than that many
/// downloads for the view, cancelling the rest.
fn one_click_is_one_trusted_download(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    /// `dialog::Desk`'s `MAX_PER_VIEW`.
    const MAX_QUESTIONS_PER_VIEW: usize = 16;
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/dlflood", false);
    h.seen.clear();
    let clicked = h.click(T1, 400.0, 300.0, NSEventModifierFlags::empty());
    // Everything the 200 links do has come by now.
    h.spin(4000);
    let started = h.count(|e| started_id(e).is_some());
    let ask = |e: &WebEvent| {
        matches!(
            e,
            WebEvent::Dialog {
                kind: DialogKind::Download { .. },
                ..
            }
        )
    };
    let questions = h.count(ask);
    r.check(
        "one click, 200 download links: one download starts, with no question",
        clicked && started == 1,
        format!("clicked {clicked}, started {started}, questions {questions}"),
    );
    r.check(
        "the others are questions, and no more than the desk holds per view",
        (1..=MAX_QUESTIONS_PER_VIEW).contains(&questions),
        format!("{questions} questions"),
    );
    // How many of the 200 WebKit hands over as downloads varies from run to run (it lets some
    // through and not others), so the cap is checked as a bound, and its count is only reported.
    r.check(
        "the web engine holds at most 16 downloads for the view",
        h.engine.downloads_held() <= 16,
        format!(
            "held {}, refused {}",
            h.engine.downloads_held(),
            h.engine.downloads_refused()
        ),
    );
    // Cancelling every question, until the questions stop coming (answering one makes room for
    // the next held download's), leaves nothing running and one download in all.
    let mut answered = 0;
    let quiet = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < quiet {
        let ids: Vec<DialogId> = h.engine.pending_dialogs();
        for id in &ids {
            h.apply(Effect::AnswerDialog {
                id: *id,
                answer: DialogAnswer::Cancel,
            })
            .ok();
        }
        answered += ids.len();
        h.spin(100);
    }
    h.spin(500);
    r.check(
        "all cancelled: still one download in all, nothing held",
        h.count(|e| started_id(e).is_some()) == 1 && h.engine.downloads_held() == 0,
        format!(
            "answered {answered}, started {}, held {}",
            h.count(|e| started_id(e).is_some()),
            h.engine.downloads_held()
        ),
    );
}

/// Bench check 2 (a regression of A5): the harness marks a gesture (`GestureForTest`) and sends the page
/// to `#go-<n>`, a change of its FRAGMENT only (the page stays; nothing loads), and the page answers by
/// clicking its own `<a download>` link. A fragment change is no navigation of the click's: it must not
/// spend the gesture's one trusted download, or the page's click right after it is a question and nothing
/// is saved. Two such rounds start two downloads, each with no question, the second under a name of its
/// own.
fn a_fragment_change_does_not_spend_the_download_gesture(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/dlfrag", false);
    let ask = |e: &WebEvent| {
        matches!(
            e,
            WebEvent::Dialog {
                kind: DialogKind::Download { .. },
                ..
            }
        )
    };
    for (n, name) in [(1, "x.bin"), (2, "x (2).bin")] {
        h.seen.clear();
        let _ = h.apply(Effect::GestureForTest { tab: T1 });
        let url = h.url(&format!("/dlfrag#go-{n}"));
        let _ = h.apply(Effect::Navigate { tab: T1, url });
        let started = h.wait(5000, |e| started_id(e).is_some());
        let done = h.wait(5000, |e| matches!(e, WebEvent::DownloadFinished { .. }));
        let right = matches!(&started, Some(WebEvent::DownloadStarted { tab, name: got, .. })
            if *tab == T1 && got == name);
        r.check(
            &format!("round {n}: a gesture, then a fragment change, then the page's click: {name} is saved with no question"),
            right && done.is_some() && h.count(ask) == 0,
            format!("{started:?} {:?}", h.seen),
        );
    }
    // The property of A5 stays: a gesture still vouches for ONE download. The page clicks its link
    // three times (spread over the window); the first is saved, the others are questions.
    h.seen.clear();
    let _ = h.eval(
        T1,
        "window.addEventListener('hashchange', function () { \
           if (location.hash === '#three') { for (let i = 0; i < 3; i++) { \
             setTimeout(function () { document.getElementById('get').click(); }, 20 * i); } } }); 1",
    );
    let _ = h.apply(Effect::GestureForTest { tab: T1 });
    let url = h.url("/dlfrag#three");
    let _ = h.apply(Effect::Navigate { tab: T1, url });
    h.spin(1500);
    let questions = h.count(ask);
    // `#three` starts with `#t`, not `#go`: only the added listener clicks, three times.
    r.check(
        "a gesture still vouches for one download: of three clicks one is saved, the others ask",
        h.count(|e| started_id(e).is_some()) == 1 && (1..=2).contains(&questions),
        format!("{questions} questions, {:?}", h.seen),
    );
}

/// A click opens the window `path` makes (`window.open`) and, 1.5 s later, the page sends it to
/// the attachment by script (`w.location = '/attach'`). The click vouched for the window, not
/// for what a script does with it afterwards: the download asks first, naming the file, under the
/// window's tab `tab`, and nothing is started or closed while it asks. Cancelling leaves no file.
/// `false` when the window did not open (the test cannot go on).
fn script_sends_window_to_file(
    h: &mut H,
    r: &mut Report,
    path: &str,
    tab: TabId,
    what: &str,
) -> bool {
    let file = h.dir.join("Downloads").join("x.bin");
    h.seen.clear();
    h.open(T1, path, false);
    let clicked = h.click(T1, 400.0, 300.0, NSEventModifierFlags::empty());
    let surface = match h.opened(5000) {
        Some(WebEvent::Opened {
            surface: Some(s), ..
        }) => Some(s),
        _ => None,
    };
    r.check(
        &format!("{what}: a click opens a pending window"),
        clicked && surface.is_some(),
        format!("{surface:?}"),
    );
    let Some(surface) = surface else {
        return false;
    };
    let adopted = h.apply(Effect::AdoptView { tab, surface });
    r.check(
        &format!("{what}: adopted"),
        adopted == Ok(Some(surface)),
        format!("{adopted:?}"),
    );
    // Before the script's navigation: nothing. After it: the question, under the window's tab.
    let asked = h.wait(6000, |e| {
        matches!(
            e,
            WebEvent::Dialog {
                kind: DialogKind::Download { .. },
                ..
            }
        )
    });
    let named = matches!(&asked, Some(WebEvent::Dialog { tab: t, kind: DialogKind::Download { name, .. }, .. })
        if *t == tab && name == "x.bin");
    r.check(
        &format!("{what}: a later script navigation to a file asks first"),
        named,
        format!("{asked:?} {:?}", h.seen),
    );
    h.spin(500);
    r.check(
        &format!("{what}: nothing starts while it asks, and the tab is not asked to close"),
        h.count(|e| started_id(e).is_some()) == 0
            && !file.exists()
            && h.count(|e| *e == WebEvent::CloseRequested { tab }) == 0,
        format!("{:?}", h.seen),
    );
    if let Some(WebEvent::Dialog { id, .. }) = &asked {
        h.apply(Effect::AnswerDialog {
            id: *id,
            answer: DialogAnswer::Cancel,
        })
        .ok();
    }
    h.spin(500);
    r.check(
        &format!("{what}: cancelled, no file, nothing held"),
        !file.exists() && h.engine.downloads_held() == 0,
        format!("held {}", h.engine.downloads_held()),
    );
    true
}

/// Two windows a click opened, each sent to a file by script 1.5 s later: a blank one (WebKit
/// commits `about:blank` at once, measured), and one whose first page failed to load, so that it
/// never committed anything.
fn blank_popup_delayed_download_asks(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let _ = script_sends_window_to_file(&mut h, r, "/blankpopup", T2, "a blank window")
        && script_sends_window_to_file(
            &mut h,
            r,
            "/failpopup",
            T3,
            "a window whose first page failed",
        );
}

/// A window a click opened shows its first page, but the load never ends (a subresource hangs),
/// so WebKit still has a navigation in flight; a script sends the window to a file 1.5 s later.
/// The click's word was for the first navigation, not for this one: it asks.
fn stalled_popup_script_navigation_asks(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let _ = script_sends_window_to_file(
        &mut h,
        r,
        "/stalledopen",
        T2,
        "a window that is still loading",
    );
}

/// The person's own downloads, on a normal tab, need no question: a click on a link to a file,
/// and a click whose script sends the page to an address that redirects to the file (the redirect
/// belongs to the navigation the click started).
fn gestured_download_and_redirect_need_no_question(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let file = h.dir.join("Downloads").join("x.bin");
    for (path, name, what) in [
        ("/dllink", "x.bin", "a click on a link to a file"),
        (
            "/redirbtn",
            "x (2).bin",
            "a click whose script goes to a redirect to a file",
        ),
    ] {
        h.seen.clear();
        h.open(T1, path, false);
        let clicked = h.click(T1, 400.0, 300.0, NSEventModifierFlags::empty());
        let started = h.wait(5000, |e| started_id(e).is_some());
        let done = h.wait(5000, |e| matches!(e, WebEvent::DownloadFinished { .. }));
        let right = matches!(&started, Some(WebEvent::DownloadStarted { tab, name: n, .. })
            if *tab == T1 && n == name);
        r.check(
            &format!("{what}: downloads as {name}, with no question"),
            clicked
                && right
                && done.is_some()
                && h.count(|e| matches!(e, WebEvent::Dialog { .. })) == 0
                && file.exists(),
            format!("{started:?} {:?}", h.seen),
        );
    }
}

/// A pop-up the engine never adopted has a download running; its opener closes. The download
/// stops with the pending view (`Popups::drop_of` calls `Downloads::view_rejected`).
fn pending_popup_download_dies_with_its_opener(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/pendingdl", false);
    let clicked = h.click(T1, 400.0, 300.0, NSEventModifierFlags::empty());
    let opened = h.opened(5000);
    h.spin(800);
    r.check(
        "a pending pop-up holds a running download",
        clicked
            && matches!(
                opened,
                Some(WebEvent::Opened {
                    surface: Some(_),
                    ..
                })
            )
            && h.engine.downloads_held() == 1
            && h.engine.pending_surfaces().len() == 1,
        format!(
            "{opened:?} held {} pending {:?}",
            h.engine.downloads_held(),
            h.engine.pending_surfaces()
        ),
    );
    h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    })
    .ok();
    h.spin(500);
    r.check(
        "its opener closes: the pending view and its download are gone",
        h.engine.downloads_held() == 0 && h.engine.pending_surfaces().is_empty(),
        format!(
            "held {} pending {:?}",
            h.engine.downloads_held(),
            h.engine.pending_surfaces()
        ),
    );
}

fn pause_races_keep_or_drop_resume_data(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/page", false);
    let file = h.dir.join("Downloads").join("slow.bin");
    // A cancel right after a pause, before its resume-data handler: the cancel wins.
    let url = h.url("/slow-file");
    h.apply(Effect::StartDownload { tab: T1, url }).ok();
    let id = h
        .wait(5000, |e| started_id(e).is_some())
        .as_ref()
        .and_then(started_id);
    h.spin(400);
    if let Some(id) = id {
        h.apply(Effect::PauseDownload { id }).ok();
        h.apply(Effect::CancelDownload { id }).ok();
    }
    h.spin(1000);
    r.check(
        "pause then cancel at once: nothing held, no file",
        id.is_some() && h.engine.downloads_held() == 0 && !file.exists(),
        format!("held {}, file {}", h.engine.downloads_held(), file.exists()),
    );
    // A pause while a resume is in flight keeps the data: a later resume still finishes.
    let url = h.url("/slow-file");
    h.apply(Effect::StartDownload { tab: T1, url }).ok();
    let id = h
        .wait(5000, |e| started_id(e).is_some())
        .as_ref()
        .and_then(started_id);
    let Some(id) = id else {
        r.check("second download starts", false, "no DownloadStarted");
        return;
    };
    h.spin(400);
    h.apply(Effect::PauseDownload { id }).ok();
    h.spin(500);
    h.apply(Effect::ResumeDownload { id }).ok();
    h.apply(Effect::PauseDownload { id }).ok();
    h.spin(800);
    let failed = h.count(|e| matches!(e, WebEvent::DownloadFailed { id: i, .. } if *i == id));
    r.check(
        "paused during its resume: still resumable",
        failed == 0 && h.engine.downloads_held() == 1 && !h.engine.download_polling(),
        format!("failed {failed}, held {}", h.engine.downloads_held()),
    );
    h.apply(Effect::ResumeDownload { id }).ok();
    let done = h.wait(15_000, |e| *e == WebEvent::DownloadFinished { id });
    let size = std::fs::metadata(&file).map(|m| m.len()).ok();
    r.check(
        "and the next resume finishes the whole file",
        done.is_some() && size == u64::try_from(SLOW_SIZE).ok(),
        format!("{done:?} {size:?}"),
    );
}

// ---- find on page (P3 Task 9) ------------------------------------------------------------------

/// What the hostile page runs first: it replaces what a search written in the page's own world
/// would use (`RegExp`, the tree walker, `Range`, `indexOf`, `toLowerCase`, `push`, `Map`, `Set`,
/// `getComputedStyle`, `Highlight`), and answers an `emblem-peek` event (which the isolated world
/// sends) by writing into the DOM what the page can see of Emblem: whether a `__emblemFind` is
/// on its `window`, how many `window` names mention Emblem, the style sheets it has and the
/// children of its `<head>`.
const FIND_HOSTILE: &str = r#"<script>
(function () {
  // Copies taken before anything is replaced: what the peek below reads the page with.
  var lower = String.prototype.toLowerCase, index = String.prototype.indexOf;
  var join = Array.prototype.join, realPush = Array.prototype.push;
  var realNext = TreeWalker.prototype.nextNode;
  window.emblemDecoy = 1; // a name the detector must see: so "none found" means something
  var peek = function () {
    var names = 0;
    for (var k in window) { if (index.call(lower.call(String(k)), 'emblem') >= 0) names++; }
    var registry = (typeof CSS !== 'undefined' && CSS.highlights) ? CSS.highlights : null;
    var ovr = [], add = function (x) { realPush.call(ovr, x); };
    try { new window.RegExp('a'); add('regexp:ok'); } catch (e) { add('regexp:threw'); }
    add('indexOf:' + String(String.prototype.indexOf.call('abc', 'a')));
    add('toLowerCase:' + (String.prototype.toLowerCase.call('AB') === '' ? 'empty' : 'ok'));
    try { [].push(1); add('push:ok'); } catch (e) { add('push:threw'); }
    add('walker:' + (TreeWalker.prototype.nextNode === realNext ? 'real' : 'replaced'));
    try { document.createTreeWalker(document.body); add('create:ok'); }
    catch (e) { add('create:threw'); }
    document.body.setAttribute('data-peek', join.call([typeof window.__emblemFind, names,
      document.styleSheets.length, document.head.children.length,
      document.adoptedStyleSheets ? document.adoptedStyleSheets.length : 0], '|'));
    document.body.setAttribute('data-hl', registry ? String(registry.size) : '-1');
    document.body.setAttribute('data-has', registry ? String(registry.has('emblem-find')) : 'none');
    document.body.setAttribute('data-ovr', join.call(ovr, ','));
  };
  document.addEventListener('emblem-peek', peek);
  window.RegExp = function () { throw new Error('page RegExp'); };
  TreeWalker.prototype.nextNode = function () { return null; };
  TreeWalker.prototype.nextSibling = function () { return null; };
  Document.prototype.createTreeWalker = function () { throw new Error('page createTreeWalker'); };
  Document.prototype.createRange = function () { throw new Error('page createRange'); };
  window.Range = function () { throw new Error('page Range'); };
  window.Highlight = function () { throw new Error('page Highlight'); };
  window.getComputedStyle = function () { throw new Error('page getComputedStyle'); };
  String.prototype.indexOf = function () { return -1; };
  String.prototype.toLowerCase = function () { return ''; };
  Array.prototype.push = function () { throw new Error('page push'); };
  window.Map = function () { throw new Error('page Map'); };
  window.Set = function () { throw new Error('page Set'); };
})();
</script>"#;

/// The fixture `find.html`: 17 paragraphs of 300 points, each with one match of `needle`, 12 of
/// them `needle` and 5 `Needle` (every third from the third).
fn find_fixture(head: &str) -> String {
    let mut body = String::new();
    for i in 0..17 {
        let word = if i % 3 == 2 { "Needle" } else { "needle" };
        body.push_str(&format!(
            "<p style=\"margin:0;height:300px\">row {i}: a {word} in a line</p>"
        ));
    }
    format!(
        "<!doctype html><html><head><title>find</title>{head}</head>\
         <body style=\"margin:0\">{body}</body></html>"
    )
}

/// `/find…`: the pages of the find tests.
/// - `/find.html`: `find_fixture`; `/find-iso`: the same under `FIND_HOSTILE`;
/// - `/find-hidden`: matches in text a search must skip (a script, a style, a `noscript`, hidden
///   boxes, a closed shadow root, a `template`) and in text it must find (two lines, a visible
///   child of a hidden one, an open shadow root): 4 in all for `needle`;
/// - `/find-modes`: case, whole words, white space, inline elements, block ends, Unicode case;
/// - `/find-literal`: text full of pattern characters;
/// - `/find-many?n=N`: `N` times `<i>x </i>`; `/find-nodes?n=N`: `N` times `<i>.</i>`.
fn find_page(path: &str) -> String {
    let (name, query) = path.split_once('?').unwrap_or((path, ""));
    let n: usize = query
        .strip_prefix("n=")
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let page = |body: &str| {
        format!(
            "<!doctype html><html><head><title>find</title></head>\
             <body style=\"margin:0\">{body}</body></html>"
        )
    };
    match name {
        "/find-iso" => find_fixture(FIND_HOSTILE),
        "/find-hidden" => page(
            "<p>visible one needle</p>\
             <script>var s = 'needle in a script';</script>\
             <style>.needle { color: red }</style>\
             <noscript>needle in a noscript</noscript>\
             <div style=\"display:none\">needle in a hidden box <span>needle inside</span></div>\
             <p style=\"visibility:hidden\">needle invisible</p>\
             <p style=\"visibility:hidden\">x <span style=\"visibility:visible\">needle shown</span></p>\
             <template><p>needle in a template</p></template>\
             <div hidden>needle in a hidden attribute</div>\
             <p>visible two NEEDLE</p>\
             <div id=\"open\"></div><div id=\"closed\"></div>\
             <script>\
             document.getElementById('open').attachShadow({mode:'open'}).innerHTML = \
               '<p>needle in an open shadow root</p><style>p { color: blue }</style>';\
             document.getElementById('closed').attachShadow({mode:'closed'}).innerHTML = \
               '<p>needle in a closed shadow root</p>';\
             </script>",
        ),
        "/find-modes" => page(
            "<p>cat Cat CAT concat cats cat's cat-like cat.</p>\
             <p>the quick brown\n     fox jumps</p>\
             <p>foo<b>bar</b> baz</p>\
             <div>end</div><div>start</div>\
             <p>\u{dc}n\u{ef} Stra\u{df}e \u{c4}\u{d6}</p>",
        ),
        "/find-pre" => page(&format!(
            "<pre style=\"margin:0\">{}</pre>",
            find_long_text()
        )),
        "/find-scroller" => page(&format!(
            "<div style=\"height:300px;overflow:auto;margin:0\"><pre style=\"margin:0\">{}</pre></div>\
             <p>after the box</p>",
            find_long_text()
        )),
        "/find-quotes" => page(
            "<p>say \"hi\" and 'there' with a \\ backslash</p>\
             <p>x&#x2028;y&#x2029;z</p>\
             <p>a `tick` and {{ braces }} and ${dollar} and &lt;/script&gt; and %s</p>",
        ),
        "/find-space" => {
            // `a<c>b` for each white space character, then for some that are not: "a b" is the
            // query, and only the first set may match.
            let mut body = String::new();
            for cp in emblem_domain::find::SPACE_CODE_POINTS {
                body.push_str(&format!("<p>a&#x{cp:x};b</p>"));
            }
            for cp in [0x200b_u32, 0x180e, 0x2060, 0xad] {
                body.push_str(&format!("<p>a&#x{cp:x};b</p>"));
            }
            page(&body)
        }
        "/find-literal" => page("<p>a.*b aXXb a(b) [x] \\d 1 $5.00 ^up+ x|y</p>"),
        // A match in a box that does not scroll with the page, at the bottom of the view, on a
        // page that can scroll; and a match in a textarea far down (its text has no box).
        "/find-fixed" => page(
            "<div style=\"height:5000px\">top</div>\
             <div style=\"position:fixed;bottom:0;left:0\">needle fixed</div>",
        ),
        "/find-empty" => page(
            "<div style=\"height:3000px\">top</div>\
             <textarea id=\"t\">needle typed</textarea>\
             <div style=\"height:3000px\">bottom</div>",
        ),
        "/find-many" => page(&"<i>x </i>".repeat(n)),
        "/find-nodes" => page(&"<i>.</i>".repeat(n)),
        _ => find_fixture(""),
    }
}

/// 4,000 lines of filler with a match on every 500th, from the 250th: 8 matches of `needle`, the
/// first about 4,000 points down. One text node: what a `<pre>` or a `text/plain` page is.
fn find_long_text() -> String {
    let mut text = String::new();
    for i in 0..4000 {
        let extra = if i % 500 == 250 { " needle here" } else { "" };
        text.push_str(&format!("line {i} lorem ipsum dolor sit amet{extra}\n"));
    }
    text
}

/// Searches `tab`'s page and waits for the answer.
fn find(
    h: &mut H,
    tab: TabId,
    query: &str,
    case: bool,
    word: bool,
    step: FindStep,
) -> Result<FindStatus, String> {
    h.next_reply += 1;
    let reply = ReplyId(h.next_reply);
    let query = FindQuery::parse(query)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "an empty query".to_owned())?;
    h.apply(Effect::Find {
        tab,
        query,
        case,
        word,
        step,
        reply,
    })?;
    match h.wait(
        6000,
        |e| matches!(e, WebEvent::FindResult { reply: r, .. } if *r == reply),
    ) {
        Some(WebEvent::FindResult { value, .. }) => value,
        _ => Err("no FindResult in 6 s".to_owned()),
    }
}

/// A new search for `query` (case does not count, any part of a word).
fn find_start(h: &mut H, tab: TabId, query: &str) -> Result<FindStatus, String> {
    find(h, tab, query, false, false, FindStep::Start)
}

fn status(index: u32, total: u32, capped: bool) -> Result<FindStatus, String> {
    Ok(FindStatus {
        index,
        total,
        capped,
    })
}

fn find_counts_and_steps(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find.html", false);
    let first = find_start(&mut h, T1, "needle");
    r.check(
        "a new search: the first of 17",
        first == status(1, 17, false),
        format!("{first:?}"),
    );
    let mut walked = Vec::new();
    for _ in 0..16 {
        walked.push(find(&mut h, T1, "needle", false, false, FindStep::Next).map(|s| s.index));
    }
    r.check(
        "Next goes 2, 3, ... 17",
        walked == (2..=17).map(Ok).collect::<Vec<_>>(),
        format!("{walked:?}"),
    );
    let wrap = find(&mut h, T1, "needle", false, false, FindStep::Next);
    r.check(
        "Next after the last goes round to 1",
        wrap == status(1, 17, false),
        format!("{wrap:?}"),
    );
    let back = find(&mut h, T1, "needle", false, false, FindStep::Prev);
    r.check(
        "Prev before the first goes round to 17",
        back == status(17, 17, false),
        format!("{back:?}"),
    );
    let back = find(&mut h, T1, "needle", false, false, FindStep::Prev);
    r.check(
        "Prev goes 16",
        back == status(16, 17, false),
        format!("{back:?}"),
    );

    // The current match is in view (it was scrolled to), and the highlights are the document's.
    let in_view = h.eval(
        T1,
        "(() => { const h = CSS.highlights.get('emblem-find-current'); \
         if (!h) return 'no highlight'; const rect = [...h][0].getBoundingClientRect(); \
         return String(rect.top >= 0 && rect.bottom <= window.innerHeight && window.scrollY > 0) })()",
    );
    r.check(
        "the current match is scrolled into view",
        in_view.as_deref() == Ok("true"),
        format!("{in_view:?}"),
    );
    let sizes = h.eval(
        T1,
        "CSS.highlights.get('emblem-find').size + ',' + CSS.highlights.get('emblem-find-current').size",
    );
    r.check(
        "17 matches are highlighted and one is current",
        sizes.as_deref() == Ok("17,1"),
        format!("{sizes:?}"),
    );

    // Case counts only when asked.
    let lower = find(&mut h, T1, "needle", true, false, FindStep::Start);
    let upper = find(&mut h, T1, "Needle", true, false, FindStep::Start);
    r.check(
        "case on: 12 `needle`, 5 `Needle`",
        lower.as_ref().map(|s| s.total) == Ok(12) && upper.as_ref().map(|s| s.total) == Ok(5),
        format!("{lower:?} {upper:?}"),
    );

    // A new search starts at the first match at or after the viewport: scrolled to 1000 points,
    // the rows 0 to 3 are above it and the row 4 is the fifth match.
    let _scrolled = h.eval(T1, "window.scrollTo(0, 1000); window.scrollY");
    let from_view = find_start(&mut h, T1, "needle");
    r.check(
        "Start begins at the viewport: 5 of 17",
        from_view == status(5, 17, false),
        format!("{from_view:?}"),
    );
    // And at the very end of the page there is nothing after it: it goes round to 1.
    let _scrolled = h.eval(
        T1,
        "window.scrollTo(0, document.body.scrollHeight); window.scrollY",
    );
    let past_all = find_start(&mut h, T1, "needle");
    r.check(
        "a viewport past the last match: round to 1",
        past_all.as_ref().map(|s| (s.total, s.index >= 1)) == Ok((17, true)),
        format!("{past_all:?}"),
    );

    // No match: 0 of 0, and no highlights.
    let none = find_start(&mut h, T1, "absent");
    let hl = h.eval(T1, "String(CSS.highlights.size)");
    r.check(
        "no match: index 0, total 0, no highlights",
        none == status(0, 0, false) && hl.as_deref() == Ok("0"),
        format!("{none:?} {hl:?}"),
    );
    // A next after no match is a new search (there is nothing to go on from).
    let again = find(&mut h, T1, "needle", false, false, FindStep::Next);
    r.check(
        "Next with a different query is a new search",
        again.as_ref().map(|s| s.total) == Ok(17),
        format!("{again:?}"),
    );

    // The end: the highlights go, and the page forgets the search.
    let ended = h.apply(Effect::FindEnd { tab: T1 });
    h.spin(200);
    let gone = h.eval(
        T1,
        "String(CSS.highlights.size) + ',' + typeof globalThis.__emblemFind",
    );
    r.check(
        "FindEnd clears the highlights and the stored search",
        ended == Ok(None) && gone.as_deref() == Ok("0,undefined"),
        format!("{ended:?} {gone:?}"),
    );
    // Next after the end starts again, from the viewport.
    let restart = find(&mut h, T1, "needle", false, false, FindStep::Next);
    r.check(
        "Next after FindEnd is a new search",
        restart.as_ref().map(|s| s.total) == Ok(17),
        format!("{restart:?}"),
    );

    // A tab with no view cannot be searched or cleared.
    let no_view = h.apply(Effect::FindEnd { tab: T2 });
    r.check(
        "no view: FindEnd is an error",
        no_view.is_err(),
        format!("{no_view:?}"),
    );
    let no_view = find_start(&mut h, T2, "needle");
    r.check(
        "no view: Find is an error",
        no_view.is_err(),
        format!("{no_view:?}"),
    );
}

fn find_isolated_from_page(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find-iso", false);
    // What the page's own world says of itself, read by the page's own listener with copies of
    // the functions it took before it replaced them: `peek|registry size|has|overrides`.
    let peek = |h: &mut H| {
        h.eval(
            T1,
            "document.dispatchEvent(new Event('emblem-peek')); \
             ['data-peek', 'data-hl', 'data-has', 'data-ovr'] \
               .map((a) => document.body.getAttribute(a)).join('/')",
        )
    };
    let before = peek(&mut h);
    // The control: the page's overrides are in force in its own world (the peek proves it
    // there), and the isolated world has its own RegExp and Highlight.
    let overridden =
        "regexp:threw,indexOf:-1,toLowerCase:empty,push:threw,walker:replaced,create:threw";
    let ovr = before
        .as_ref()
        .ok()
        .and_then(|b| b.rsplit('/').next())
        .map(str::to_owned);
    r.check(
        "the page's replacements are in force in its own world",
        ovr.as_deref() == Some(overridden),
        format!("{before:?}"),
    );
    let hostile = h.eval(
        T1,
        "String(typeof Highlight === 'function') + ',' + String(new RegExp('a').test('a'))",
    );
    r.check(
        "the isolated world has its own RegExp and Highlight",
        hostile.as_deref() == Ok("true,true"),
        format!("{hostile:?}"),
    );
    let first = find_start(&mut h, T1, "needle");
    r.check(
        "the page replaced RegExp, the tree walker, Range, indexOf: the count is still 17",
        first == status(1, 17, false),
        format!("{first:?}"),
    );
    let next = find(&mut h, T1, "needle", false, false, FindStep::Next);
    r.check(
        "and it steps",
        next == status(2, 17, false),
        format!("{next:?}"),
    );
    // The search is on: the isolated world's registry holds both highlights...
    let mine = h.eval(
        T1,
        "String(CSS.highlights.size) + ',' + String(CSS.highlights.has('emblem-find'))",
    );
    r.check(
        "(control) the isolated world's registry has the two highlights",
        mine.as_deref() == Ok("2,true"),
        format!("{mine:?}"),
    );
    let after = peek(&mut h);
    // ... and the page sees the same of itself as before: no `__emblemFind`, the one name with
    // "emblem" in it that it made itself (so the detector works), no new style sheet or
    // `<style>`, no adopted sheet, and an EMPTY highlight registry: nothing of the search is
    // readable. Measured on this machine's WebKit; another version is not promised the same.
    let parts: Vec<String> = after
        .as_ref()
        .map(|a| a.split('/').map(str::to_owned).collect())
        .unwrap_or_default();
    let page_side = |at: usize| parts.get(at).map(String::as_str);
    r.check(
        "the page sees no state, one name (its own), no style sheet of Emblem's",
        before == after && page_side(0).is_some_and(|p| p.starts_with("undefined|1|")),
        format!("before {before:?}, after {after:?}"),
    );
    r.check(
        "the page's CSS.highlights is empty: nothing of the search can be read",
        matches!(page_side(1), Some("0" | "-1")) && matches!(page_side(2), Some("false" | "none")),
        format!(
            "size {:?}, has emblem-find {:?}",
            page_side(1),
            page_side(2)
        ),
    );
    let ended = h.apply(Effect::FindEnd { tab: T1 });
    h.spin(100);
    let cleared = peek(&mut h);
    let mine = h.eval(T1, "String(CSS.highlights.size)");
    r.check(
        "after FindEnd the registry is empty and the page sees the same",
        ended == Ok(None) && mine.as_deref() == Ok("0") && cleared == before,
        format!("{ended:?} {mine:?} {cleared:?}"),
    );
}

fn find_skips_hidden_and_script_text(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find-hidden", false);
    let found = find_start(&mut h, T1, "needle");
    r.check(
        "4 matches: two lines, a visible child of a hidden one, an open shadow root",
        found.as_ref().map(|s| s.total) == Ok(4),
        format!("{found:?}"),
    );
    let sizes = h.eval(T1, "String(CSS.highlights.get('emblem-find').size)");
    r.check(
        "the same four are highlighted",
        sizes.as_deref() == Ok("4"),
        format!("{sizes:?}"),
    );
    for (query, want, what) in [
        ("in a script", 0, "script text"),
        ("in a noscript", 0, "noscript text"),
        ("hidden box", 0, "display:none"),
        ("invisible", 0, "visibility:hidden"),
        ("a template", 0, "a template's content"),
        ("hidden attribute", 0, "the hidden attribute"),
        ("closed shadow", 0, "a closed shadow root"),
        ("needle shown", 1, "a visible child of a hidden box"),
        ("open shadow", 1, "an open shadow root"),
        ("color: red", 0, "style text"),
    ] {
        let got = find_start(&mut h, T1, query);
        r.check(
            &format!("{what}: {want}"),
            got.as_ref().map(|s| s.total) == Ok(want),
            format!("{query:?} {got:?}"),
        );
    }
}

fn find_word_and_case_modes(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find-modes", false);
    let total = |h: &mut H, query: &str, case: bool, word: bool| {
        find(h, T1, query, case, word, FindStep::Start).map(|s| s.total)
    };
    // `cat Cat CAT concat cats cat's cat-like cat.`
    for (query, case, word, want, what) in [
        ("cat", false, false, 8, "case off, any part of a word"),
        ("cat", true, false, 6, "case on"),
        (
            "cat",
            false,
            true,
            5,
            "whole words (cat's is one word, cat-like is two)",
        ),
        ("cat", true, true, 3, "case on and whole words"),
        (
            "brown fox",
            false,
            false,
            1,
            "white space collapses (a line break and spaces)",
        ),
        (
            "foobar",
            false,
            false,
            1,
            "a match across an inline element",
        ),
        (
            "obar b",
            false,
            false,
            1,
            "a match across an inline element and a space",
        ),
        (
            "endstart",
            false,
            false,
            0,
            "no match across the end of a block",
        ),
        ("end start", false, false, 0, "no match across two blocks"),
        (
            "\u{fc}n\u{ef}",
            false,
            false,
            1,
            "Unicode case folds (\u{dc}n\u{ef})",
        ),
        ("\u{fc}n\u{ef}", true, false, 0, "Unicode case on"),
        ("\u{c4}\u{d6}", true, false, 1, "Unicode case on, exact"),
        (
            "\u{e4}\u{f6}",
            false,
            false,
            1,
            "Unicode case folds (\u{c4}\u{d6})",
        ),
        ("stra\u{df}e", false, true, 1, "a whole word with a sharp s"),
    ] {
        let got = total(&mut h, query, case, word);
        r.check(
            &format!("{what}: {want}"),
            got == Ok(want),
            format!("{query:?} case {case} word {word}: {got:?}"),
        );
    }
}

fn find_caps_report_capped(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find-many?n=10500", false);
    let started = Instant::now();
    let many = find_start(&mut h, T1, "x");
    let start_took = started.elapsed();
    r.check(
        "10,500 matches: 10,000 counted, capped",
        many.as_ref()
            .is_ok_and(|s| s.total == 10_000 && s.capped && s.index >= 1),
        format!("{many:?} in {} ms", start_took.as_millis()),
    );
    // Stepping on a capped page works and stays capped, and does not stall the page: WebKit
    // took about 5 s to paint 10,000 highlights (a search with a search already on), so no more
    // than 1,000 are registered, round the current match.
    let started = Instant::now();
    let next = find(&mut h, T1, "x", false, false, FindStep::Next);
    let step_took = started.elapsed();
    r.check(
        "Next on a capped page goes on, in under 2 s",
        next.as_ref()
            .is_ok_and(|s| s.total == 10_000 && s.capped && s.index >= 1)
            && step_took < Duration::from_secs(2),
        format!("{next:?} in {} ms", step_took.as_millis()),
    );
    let painted = h.eval(
        T1,
        "CSS.highlights.get('emblem-find').size + ',' + CSS.highlights.get('emblem-find-current').size",
    );
    r.check(
        "10,000 matches are counted, 1,000 of them highlighted, and one is current",
        painted.as_deref() == Ok("1000,1"),
        format!("{painted:?}"),
    );
    h.open(T1, "/find-many?n=10000", false);
    let exact = find_start(&mut h, T1, "x");
    r.check(
        "exactly 10,000 matches is not capped",
        exact.as_ref().is_ok_and(|s| s.total == 10_000 && !s.capped),
        format!("{exact:?}"),
    );
    // 210,000 text nodes and no match: the scan stops at its limit (or its time) and says so.
    h.open(T1, "/find-nodes?n=210000", false);
    let started = Instant::now();
    let huge = find_start(&mut h, T1, "zzz");
    let took = started.elapsed();
    r.check(
        "210,000 text nodes: capped, nothing found",
        huge.as_ref().is_ok_and(|s| s.total == 0 && s.capped),
        format!("{huge:?}"),
    );
    r.check(
        "and the answer does not stall the page for long (under 3 s)",
        took < Duration::from_secs(3),
        format!("{} ms", took.as_millis()),
    );
}

fn find_query_is_not_a_pattern(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find-literal", false);
    // `a.*b aXXb a(b) [x] \d 1 $5.00 ^up+ x|y`
    for (query, want) in [
        ("a.*b", 1),
        ("a.b", 0),
        ("(", 1),
        (")", 1),
        ("[x]", 1),
        ("[", 1),
        ("\\d", 1),
        ("\\", 1),
        ("$5.00", 1),
        ("^up+", 1),
        ("x|y", 1),
        (".*", 1),
        ("+", 1),
        ("?", 0),
        ("(?:", 0),
    ] {
        let got = find_start(&mut h, T1, query);
        r.check(
            &format!("{query:?} is matched as text: {want}"),
            got.as_ref().map(|s| s.total) == Ok(want),
            format!("{got:?}"),
        );
    }
}

fn find_state_resets_on_navigation(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find.html", false);
    let first = find_start(&mut h, T1, "needle");
    r.check(
        "a search on the first page",
        first == status(1, 17, false),
        format!("{first:?}"),
    );
    let url = h.url("/other-page");
    let _nav = h.apply(Effect::Navigate { tab: T1, url });
    let loaded = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "the next page loads",
        loaded.is_some(),
        format!("{loaded:?}"),
    );
    let gone = h.eval(
        T1,
        "String(CSS.highlights.size) + ',' + typeof globalThis.__emblemFind",
    );
    r.check(
        "a new page has no highlights and no stored search",
        gone.as_deref() == Ok("0,undefined"),
        format!("{gone:?}"),
    );
    // A Next with nothing stored is a new search (and finds nothing on this page).
    let next = find(&mut h, T1, "needle", false, false, FindStep::Next);
    r.check(
        "and a Next there is a new search",
        next == status(0, 0, false),
        format!("{next:?}"),
    );
}

/// An old WebKit has no `CSS.highlights` (and may have no `Intl.Segmenter`): the search still
/// counts, scrolls and answers, only the colours are missing. Both are taken away from the
/// isolated world here (its own `CSS` and `Intl`, which the page cannot see), so the script finds
/// the way an old WebKit would.
fn find_without_highlight_api_or_segmenter_still_works(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find.html", false);
    let removed = h.eval(
        T1,
        "Object.defineProperty(CSS, 'highlights', { value: undefined, configurable: true }); \
         Object.defineProperty(Intl, 'Segmenter', { value: undefined, configurable: true }); \
         String(CSS.highlights) + ',' + String(Intl.Segmenter)",
    );
    r.check(
        "the isolated world has neither the registry nor the segmenter now",
        removed.as_deref() == Ok("undefined,undefined"),
        format!("{removed:?}"),
    );
    let first = find_start(&mut h, T1, "needle");
    r.check(
        "it still counts: 1 of 17",
        first == status(1, 17, false),
        format!("{first:?}"),
    );
    let mut last = Ok(FindStatus::NONE);
    for _ in 0..16 {
        last = find(&mut h, T1, "needle", false, false, FindStep::Next);
    }
    let scrolled = h.eval(T1, "String(window.scrollY > 4000)");
    r.check(
        "it still steps and scrolls to the 17th",
        last == status(17, 17, false) && scrolled.as_deref() == Ok("true"),
        format!("{last:?} scrollY>4000: {scrolled:?}"),
    );
    // Whole words without the segmenter: no letter, digit or mark touches the match, so `cat's`
    // counts (the segmenter would call it one word).
    h.open(T1, "/find-modes", false);
    let _gone = h.eval(
        T1,
        "Object.defineProperty(Intl, 'Segmenter', { value: undefined, configurable: true }); 1",
    );
    let words = find(&mut h, T1, "cat", false, true, FindStep::Start);
    r.check(
        "whole words by the fallback rule: 6 (cat's counts)",
        words.as_ref().map(|s| s.total) == Ok(6),
        format!("{words:?}"),
    );
}

/// How many pixels of the PNG are close to the orange of the current match and to the yellow of
/// the other matches (`find::HIGHLIGHT_CSS`).
fn png_has_colors(png: &[u8]) -> (usize, usize) {
    let Ok(img) = image::load_from_memory(png) else {
        return (0, 0);
    };
    let rgba = img.to_rgba8();
    let near = |p: &image::Rgba<u8>, c: [u8; 3]| (0..3).all(|i| p.0[i].abs_diff(c[i]) <= 24);
    let (mut orange, mut yellow) = (0, 0);
    for p in rgba.pixels() {
        if near(p, [0xff, 0x9a, 0x1f]) {
            orange += 1;
        } else if near(p, [0xff, 0xe1, 0x4a]) {
            yellow += 1;
        }
    }
    (orange, yellow)
}

/// The colours: yellow for every match and orange for the current one, painted by the user style
/// sheet (no `<style>` in the page). The page is snapshotted by the engine's own `Screenshot`.
fn find_highlights_are_painted(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find.html", false);
    let found = find(&mut h, T1, "needle", false, false, FindStep::Start);
    r.check(
        "a search",
        found == status(1, 17, false),
        format!("{found:?}"),
    );
    // The next frame paints the highlights.
    h.spin(400);
    let shot = h.apply(Effect::Screenshot {
        tab: T1,
        name: "find-painted.png".to_owned(),
        reply: ReplyId(777),
    });
    let done = h.wait(
        8000,
        |e| matches!(e, WebEvent::ScreenshotDone { reply, .. } if *reply == ReplyId(777)),
    );
    let png = std::fs::read(h.dir.join("screenshots").join("find-painted.png")).unwrap_or_default();
    r.check(
        "a picture of the page",
        shot == Ok(None) && matches!(done, Some(WebEvent::ScreenshotDone { ok: true, .. })),
        format!("{shot:?} {done:?} {} bytes", png.len()),
    );
    let (orange, yellow) = png_has_colors(&png);
    r.check(
        "the current match is orange and the other matches are yellow",
        orange > 0 && yellow > 0,
        format!("{orange} orange pixels, {yellow} yellow pixels"),
    );
}

/// Where the current match is: its top and bottom in the view, and the view's height.
fn current_rect(h: &mut H, tab: TabId) -> Option<(f64, f64, f64)> {
    let got = h
        .eval(
            tab,
            "(() => { const hl = CSS.highlights.get('emblem-find-current'); if (!hl) return ''; \
             const r = [...hl][0].getBoundingClientRect(); \
             return [r.top, r.bottom, window.innerHeight].join(',') })()",
        )
        .ok()?;
    let mut numbers = got.split(',').map(|n| n.parse::<f64>().ok());
    Some((numbers.next()??, numbers.next()??, numbers.next()??))
}

/// Task 9 carry-over (Task 17): the scroll correction moves nothing for nothing. A match in a
/// `position: fixed` box near the bottom of the view does not scroll the page (scrolling cannot move
/// it: before, the page jumped about 290 points down for nothing); a match whose range has no box (a
/// textarea's text) is not "corrected" away from the textarea `scrollIntoView` brought into view.
/// Both are what the take-back of a scroll that did not move the match gives; the empty-rect skip
/// in `keep` is belt and braces on top of it (an empty range's rectangle never moves), so removing
/// it alone leaves this test green (reviewer's mutation M14).
fn find_does_not_scroll_for_a_fixed_or_an_empty_match(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find-fixed", false);
    let got = find(&mut h, T1, "needle", false, false, FindStep::Start);
    let scrolled = h.eval(T1, "String(window.scrollY)");
    r.check(
        "a fixed match: found, and the page did not scroll",
        got.as_ref().is_ok_and(|s| s.total == 1) && scrolled.as_deref() == Ok("0"),
        format!("{got:?} scrollY {scrolled:?}"),
    );
    h.open(T1, "/find-empty", false);
    let got = find(&mut h, T1, "needle", false, false, FindStep::Start);
    let place = h.eval(
        T1,
        "(() => { const b = document.getElementById('t').getBoundingClientRect(); \
         return [b.top >= 0 && b.bottom <= window.innerHeight, window.scrollY > 0].join(',') })()",
    );
    r.check(
        "a match with no box: the textarea it is in is scrolled into view and stays there",
        got.as_ref().is_ok_and(|s| s.total == 1) && place.as_deref() == Ok("true,true"),
        format!("{got:?} {place:?}"),
    );
}

/// A page that is one very tall text node (a `<pre>`, a `text/plain` page) or has a scrolling
/// box: after each step the current match is in view, near the middle, whatever the size of the
/// block it is in.
fn find_scrolls_to_match_inside_tall_block(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    for (path, what, scroller) in [
        ("/find-pre", "a tall <pre>", None),
        ("/find-plain", "a text/plain page", None),
        ("/find-scroller", "a scrolling box", Some((0.0, 300.0))),
    ] {
        let Some(mut h) = H::new(mtm, port, r) else {
            return;
        };
        h.open(T1, path, false);
        let mut steps = vec![FindStep::Start];
        steps.extend([FindStep::Next; 7]);
        steps.extend([FindStep::Next, FindStep::Prev]);
        let want = [1, 2, 3, 4, 5, 6, 7, 8, 1, 8];
        let mut seen = Vec::new();
        let mut bad = Vec::new();
        for (n, step) in steps.iter().enumerate() {
            let got = find(&mut h, T1, "needle", false, false, *step);
            seen.push(got.as_ref().map(|s| s.index).unwrap_or(0));
            let Some((top, bottom, view)) = current_rect(&mut h, T1) else {
                bad.push(format!("step {n}: no rect"));
                continue;
            };
            let (low, high) = scroller.unwrap_or((0.0, view));
            let centre = (top + bottom) / 2.0;
            let middle = (low + high) / 2.0;
            let inside =
                top >= low && bottom <= high && (centre - middle).abs() <= (high - low) / 4.0;
            if !inside {
                bad.push(format!(
                    "step {n}: {top:.0}..{bottom:.0} of {low:.0}..{high:.0}"
                ));
            }
        }
        r.check(
            &format!("{what}: Start, Next x8, Prev visit 1..8, round to 1, back to 8"),
            seen == want,
            format!("{seen:?}"),
        );
        r.check(
            &format!("{what}: after every step the match is in view, near the middle"),
            bad.is_empty(),
            format!("{bad:?}"),
        );
    }
}

/// The white space a search collapses is exactly what JavaScript's `\s` calls white space
/// (`emblem_domain::find::SPACE_CODE_POINTS` is the list): the script and `FindQuery` agree.
fn find_white_space_is_javascripts(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find-space", false);
    let ours: Vec<String> = emblem_domain::find::SPACE_CODE_POINTS
        .iter()
        .map(u32::to_string)
        .collect();
    let theirs = h.eval(
        T1,
        "(() => { const out = []; \
         for (let c = 0; c <= 0xffff; c++) { if (/\\s/.test(String.fromCharCode(c))) out.push(c); } \
         return out.join(',') })()",
    );
    r.check(
        "the list is what \\s matches on this WebKit",
        theirs.as_deref() == Ok(ours.join(",").as_str()),
        format!("{theirs:?} vs {}", ours.join(",")),
    );
    let found = find_start(&mut h, T1, "a b");
    r.check(
        "`a b` finds `a<c>b` for each of them and for no other character",
        found.as_ref().map(|s| s.total)
            == Ok(emblem_domain::find::SPACE_CODE_POINTS
                .len()
                .try_into()
                .unwrap_or(0)),
        format!("{found:?} for {} white space characters", ours.len()),
    );
    let not_space = find_start(&mut h, T1, "a\u{200b}b");
    r.check(
        "a zero-width space is a character of its own",
        not_space.as_ref().map(|s| s.total) == Ok(1),
        format!("{not_space:?}"),
    );
}

/// Quotes, backslashes, line and paragraph separators, a `</script>`, a template literal and a
/// try at code in the query are only text: the query travels as an argument.
fn find_query_with_quotes_and_line_separators(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find-quotes", false);
    for (query, want, what) in [
        ("\"hi\"", 1, "double quotes"),
        ("'there'", 1, "single quotes"),
        ("a \\ b", 1, "a backslash"),
        ("x\u{2028}y", 1, "a line separator (white space: one space)"),
        ("y\u{2029}z", 1, "a paragraph separator"),
        ("x\u{2028}y\u{2029}z", 1, "both"),
        ("`tick`", 1, "backticks"),
        ("{{ braces }}", 1, "braces"),
        ("${dollar}", 1, "a template placeholder"),
        ("</script>", 1, "a closing script tag"),
        (
            "\"); window.hacked = 1; (\"",
            0,
            "code that closes the string",
        ),
        ("'); throw new Error('x'); ('", 0, "code that throws"),
        ("\\u0041", 0, "a unicode escape is not a character"),
    ] {
        let got = find_start(&mut h, T1, query);
        r.check(
            &format!("{what}: {want}"),
            got.as_ref().map(|s| s.total) == Ok(want),
            format!("{query:?} {got:?}"),
        );
    }
    let hacked = h.eval(T1, "typeof window.hacked");
    r.check(
        "no code of the query ran",
        hacked.as_deref() == Ok("undefined"),
        format!("{hacked:?}"),
    );
}

/// Whole-word search with pattern characters: still plain text, by the word boundaries.
fn find_whole_words_with_pattern_characters(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/find-literal", false);
    // `a.*b aXXb a(b) [x] \d 1 $5.00 ^up+ x|y`
    for (query, want) in [
        ("a.*b", 1),
        ("a.b", 0),
        ("(", 1),
        (")", 1),
        ("[x]", 1),
        ("x|y", 1),
        ("\\d", 1),
        ("$5.00", 1),
        ("(?:", 0),
        // `a.*` ends between `*` and `b`: a word boundary (`\\b` would say the same).
        ("a.*", 1),
    ] {
        let got = find(&mut h, T1, query, false, true, FindStep::Start);
        r.check(
            &format!("{query:?} as a whole word is matched as text: {want}"),
            got.as_ref().map(|s| s.total) == Ok(want),
            format!("{got:?}"),
        );
    }
}

/// As on a WebKit without `_WKUserStyleSheet`: the search counts, steps, scrolls and answers; the
/// matches are just not coloured.
fn find_without_the_style_sheet_spi_still_counts(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.engine.set_style_sheet_spi(false);
    h.open(T1, "/find.html", false);
    let first = find_start(&mut h, T1, "needle");
    let next = find(&mut h, T1, "needle", false, false, FindStep::Next);
    r.check(
        "it counts and steps: 1 of 17, then 2",
        first == status(1, 17, false) && next == status(2, 17, false),
        format!("{first:?} {next:?}"),
    );
    let sizes = h.eval(
        T1,
        "CSS.highlights.get('emblem-find').size + ',' + CSS.highlights.get('emblem-find-current').size",
    );
    r.check(
        "the highlights are registered (nothing paints them)",
        sizes.as_deref() == Ok("17,1"),
        format!("{sizes:?}"),
    );
    let last = (0..15).fold(next, |_, _| {
        find(&mut h, T1, "needle", false, false, FindStep::Next)
    });
    let rect = current_rect(&mut h, T1);
    r.check(
        "it scrolls: the 17th is in view",
        last == status(17, 17, false)
            && rect.is_some_and(|(top, bottom, view)| top >= 0.0 && bottom <= view),
        format!("{last:?} {rect:?}"),
    );
    h.spin(400);
    let shot = h.apply(Effect::Screenshot {
        tab: T1,
        name: "find-plain.png".to_owned(),
        reply: ReplyId(778),
    });
    let done = h.wait(
        8000,
        |e| matches!(e, WebEvent::ScreenshotDone { reply, .. } if *reply == ReplyId(778)),
    );
    let png = std::fs::read(h.dir.join("screenshots").join("find-plain.png")).unwrap_or_default();
    let (orange, yellow) = png_has_colors(&png);
    r.check(
        "and nothing is coloured",
        shot == Ok(None)
            && matches!(done, Some(WebEvent::ScreenshotDone { ok: true, .. }))
            && orange == 0
            && yellow == 0,
        format!("{orange} orange, {yellow} yellow pixels"),
    );
}

/// A tab made from a page's pop-up (a view the engine adopted) is searched like any other, and
/// its matches are coloured: the user style sheet came with the opener's configuration.
fn find_on_a_popup_tab(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup", false);
    let clicked = h.click(T1, 200.0, 500.0, NSEventModifierFlags::empty());
    let got = h.opened(5000).as_ref().and_then(parts);
    let surface = got.and_then(|p| p.1).unwrap_or(SurfaceId(0));
    let adopted = h.apply(Effect::AdoptView { tab: T2, surface });
    let finished = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    r.check(
        "a pop-up was opened and adopted as a tab",
        clicked && adopted == Ok(Some(surface)) && finished.is_some(),
        format!("{adopted:?} {finished:?}"),
    );
    h.show(surface);
    let found = find_start(&mut h, T2, "hello");
    let size = h.eval(T2, "String(CSS.highlights.size)");
    r.check(
        "the pop-up's page is searched: 1 of 1, both highlights registered",
        found == status(1, 1, false) && size.as_deref() == Ok("2"),
        format!("{found:?} {size:?}"),
    );
    h.spin(400);
    let shot = h.apply(Effect::Screenshot {
        tab: T2,
        name: "find-popup.png".to_owned(),
        reply: ReplyId(779),
    });
    let done = h.wait(
        8000,
        |e| matches!(e, WebEvent::ScreenshotDone { reply, .. } if *reply == ReplyId(779)),
    );
    let png = std::fs::read(h.dir.join("screenshots").join("find-popup.png")).unwrap_or_default();
    let (orange, _yellow) = png_has_colors(&png);
    r.check(
        "and its match is coloured (the current one, orange)",
        shot == Ok(None)
            && matches!(done, Some(WebEvent::ScreenshotDone { ok: true, .. }))
            && orange > 0,
        format!("{orange} orange pixels"),
    );
}

// ---- hide anything (the Curtain) ----------------------------------------------------------------

/// What the sheet says for `#target`.
const HIDE_TARGET: &str = "#target{display:none!important}\n";

/// The pages of the Curtain's tests, `/curtain/<name>`:
/// - `basic`: a paragraph, `#target` (300 × 40), a script that records `#target`'s computed display
///   and layout boxes while the page is parsed (`data-early`, before any paint), and a same-host
///   frame with a `#target` of its own;
/// - `important`: `#target` that forces `display: block !important` three ways (a style rule, its
///   `style` attribute, and a script that sets it again at DOMContentLoaded, on a timer and
///   whenever the element changes);
/// - `picker`: the elements the picker's tests click (see `PICK_*`), and listeners that count what
///   the page sees (`data-seen`); with `?fake` the page dispatches its own click and Esc after
///   600 ms; and a main-world attempt to reach the picker's handler (`data-handlers`, `data-posted`);
/// - `opener`: a button that opens `basic` on `localhost` (another host) in a window.
fn curtain_page(path: &str) -> String {
    let rest = path.trim_start_matches("/curtain");
    let (name, query) = rest.split_once('?').unwrap_or((rest, ""));
    let head = "<!doctype html><html><head><title>curtain</title>";
    match name {
        "/basic" => format!(
            "{head}</head><body style=\"margin:0\"><p id=\"before\">before</p>\
             <div id=\"target\" style=\"width:300px;height:40px;background:#c00\">TARGET</div>\
             <script>var el = document.getElementById('target'); \
             document.body.setAttribute('data-early', \
             getComputedStyle(el).display + '|' + el.getClientRects().length);</script>\
             <iframe id=\"frame\" src=\"/curtain/frame\" style=\"width:300px;height:40px;border:0\">\
             </iframe><p id=\"after\">after</p></body></html>"
        ),
        "/frame" => format!(
            "{head}</head><body style=\"margin:0\">\
             <div id=\"target\" style=\"width:100px;height:20px\">FRAME TARGET</div></body></html>"
        ),
        "/important" => format!(
            "{head}<style>#target {{ display: block !important; width: 300px; height: 40px }}\
             </style></head><body style=\"margin:0\">\
             <div id=\"target\" style=\"display: block !important\">TARGET</div>\
             <script>var el = document.getElementById('target');\
             document.body.setAttribute('data-early', \
             getComputedStyle(el).display + '|' + el.getClientRects().length);\
             function force() {{ el.style.setProperty('display', 'block', 'important'); }}\
             force(); document.addEventListener('DOMContentLoaded', force); setInterval(force, 50);\
             new MutationObserver(force).observe(el, {{ attributes: true }});</script></body></html>"
        ),
        "/picker" => {
            let fake = if query.contains("fake") {
                "setTimeout(function () {\
                 document.getElementById('hero').dispatchEvent(new MouseEvent('click', {bubbles: true}));\
                 window.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true}));\
                 document.body.setAttribute('data-fake', 'sent'); }, 600);"
            } else {
                ""
            };
            // Text whose emoji (two UTF-16 units) falls across each place the picker cuts a label:
            // unit 40 of the text, unit 80 of the label, and the same for an aria-label.
            let emoji40 = format!("{}\u{1f600} tail", "a".repeat(39));
            let longtag = "b".repeat(43);
            let emoji80 = format!("{}\u{1f600}dddddd", "c".repeat(33));
            format!(
                "{head}<style>body {{ margin: 0 }} main, section {{ display: block }}\
                 #hero, .promo {{ position: absolute; left: 0; width: 300px; height: 60px }}\
                 #hero {{ top: 0; background: #fcc }} .promo {{ top: 70px; background: #cfc; margin: 0 }}\
                 ul#list {{ position: absolute; left: 0; top: 140px; margin: 0; padding: 0; \
                 list-style: none; width: 300px }}\
                 ul#list li {{ height: 40px; box-sizing: border-box; border-bottom: 1px solid #999 }}\
                 .twin {{ position: absolute; left: 400px; width: 200px; height: 40px; margin: 0 }}\
                 </style></head><body>\
                 <div id=\"hero\">Hero banner</div>\
                 <p class=\"promo\">Buy <b>now</b>\n  and   save</p>\
                 <ul id=\"list\"><li>one</li><li>two</li><li>three</li></ul>\
                 <main><section><div class=\"md:flex w-1/2\" style=\"position:absolute;left:0;top:280px;\
                 width:300px;height:60px;background:#ccf\">Tailwind box</div></section></main>\
                 <p class=\"twin\" style=\"top:0\">twin a</p><p class=\"twin\" style=\"top:50px\">twin b</p>\
                 <x_y style=\"position:absolute;left:400px;top:100px;width:100px;height:40px\">odd tag</x_y>\
                 <div id=\"emoji40\" style=\"position:absolute;left:400px;top:150px;width:300px;height:30px\">{emoji40}</div>\
                 <x-{longtag} id=\"emoji80\" style=\"position:absolute;left:400px;top:190px;width:300px;height:30px\">{emoji80}</x-{longtag}>\
                 <div id=\"emojiaria\" aria-label=\"{emoji40}\" style=\"position:absolute;left:400px;top:230px;width:300px;height:30px\"></div>\
                 <script>var seen = {{}};\
                 ['click','mousedown','mouseup','pointerdown','pointerup'].forEach(function (t) {{\
                   seen[t] = 0;\
                   var note = function () {{ seen[t]++; \
                     document.body.setAttribute('data-seen', JSON.stringify(seen)); }};\
                   document.addEventListener(t, note, true);\
                   document.getElementById('hero').addEventListener(t, note);\
                 }});\
                 try {{ document.body.setAttribute('data-handlers', \
                   Object.keys((window.webkit && window.webkit.messageHandlers) || {{}}).join(','));\
                   window.webkit.messageHandlers.emblemCurtain.postMessage({{t: 1, k: 'picked', s: '#x', l: 'x'}});\
                   document.body.setAttribute('data-posted', 'yes'); }}\
                 catch (e) {{ document.body.setAttribute('data-posted', 'threw'); }}\
                 window.addEventListener('mousemove', function () {{ \
                   document.body.setAttribute('data-moves', String(Number(document.body.getAttribute('data-moves') || 0) + 1)); }}, true);\
                 {fake}</script></body></html>"
            )
        }
        "/opener" => format!(
            "{head}</head><body style=\"margin:0\">\
             <div id=\"target\" style=\"width:300px;height:40px\">OPENER TARGET</div>\
             <button style=\"position:absolute;left:0;top:100px;width:800px;height:500px\" \
             onclick=\"window.open(location.href.replace('127.0.0.1', 'localhost')\
             .replace('/curtain/opener', '/curtain/basic'))\">open</button></body></html>"
        ),
        _ => format!("{head}</head><body>no such curtain page</body></html>"),
    }
}

fn reply_curtain(stream: &mut TcpStream, path: &str) {
    if path.starts_with("/curtain-redirect") {
        // To the same page on another host (`localhost`): a server redirect across hosts.
        let port = SERVER_PORT.load(std::sync::atomic::Ordering::Relaxed);
        let _ = write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: http://localhost:{port}/curtain/basic\r\n\
             Content-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
        );
        return;
    }
    reply(stream, &curtain_page(path));
}

/// The same page, on the host `host` (`127.0.0.1` or `localhost`: the page server answers both).
fn url_on(h: &H, host: &str, path: &str) -> SiteUrl {
    SiteUrl::parse(&format!("http://{host}:{}{path}", h.port))
        .or_else(|_| SiteUrl::parse("about:blank"))
        .unwrap_or_else(|_| std::process::exit(2))
}

fn hide(h: &mut H, tab: Option<TabId>, host: &str, css: &str) -> bool {
    h.apply(Effect::SetHidden {
        tab,
        host: host.to_owned(),
        css: css.to_owned(),
    })
    .is_ok()
}

/// `getComputedStyle(#id).display` and the number of layout boxes, as `display|boxes`.
fn display_of(h: &mut H, tab: TabId, id: &str) -> Result<String, String> {
    h.eval(
        tab,
        &format!(
            "(function () {{ var el = document.getElementById('{id}'); \
             return el ? getComputedStyle(el).display + '|' + el.getClientRects().length : 'missing'; }})()"
        ),
    )
}

/// How many user style sheets the controller of `tab`'s view has (WebKit's own count, through the
/// SPI): find's colours are always one.
fn sheet_count(h: &H, tab: TabId) -> Option<usize> {
    let web = h.web(tab)?;
    // SAFETY: a property read of a live view on the main thread.
    let controller = unsafe { web.configuration().userContentController() };
    // SAFETY: `_userStyleSheets` is the SPI property of the controller (the engine's own code
    // asks for the selector with `respondsToSelector:` too); it answers an array.
    let sheets: Option<Retained<NSArray<objc2::runtime::AnyObject>>> =
        unsafe { objc2::msg_send![&*controller, _userStyleSheets] };
    sheets.map(|a| a.count())
}

/// How many user scripts the controller of `tab`'s view has: the gesture ledger's is the only one
/// the engine puts there (the Curtain adds none).
fn user_script_count(h: &H, tab: TabId) -> Option<usize> {
    let web = h.web(tab)?;
    // SAFETY: a property read of a live view on the main thread.
    let controller = unsafe { web.configuration().userContentController() };
    // SAFETY: a property read of a live controller on the main thread.
    Some(unsafe { controller.userScripts() }.count())
}

/// Makes the view of `tab` with no page, adds an isolated-world user script that records
/// `#target`'s computed display, layout boxes and width at DOMContentLoaded (`window.__probe`), and
/// loads `url`. The probe is the test's, not the engine's: it is how a layout box is looked for at
/// the moment the document is ready, before it is shown.
fn open_probed(h: &mut H, mtm: MainThreadMarker, tab: TabId, host: &str, path: &str) -> bool {
    let url = url_on(h, host, path);
    let Ok(Some(surface)) = h.apply(Effect::CreateView {
        tab,
        url: None,
        private: false,
        share_store_with: None,
        store: StoreKey::World,
    }) else {
        return false;
    };
    h.show(surface);
    let Some(web) = h.web(tab) else {
        return false;
    };
    // SAFETY: a property read of a live view on the main thread.
    let controller = unsafe { web.configuration().userContentController() };
    // SAFETY: a class method on the main thread with a live name: the engine's own world.
    let world = unsafe {
        WKContentWorld::worldWithName(&NSString::from_str(emblem_web_wk::eval::WORLD_NAME), mtm)
    };
    let source = "window.__probe = null; \
        document.addEventListener('DOMContentLoaded', function () { \
          var el = document.getElementById('target'); \
          window.__probe = el ? [getComputedStyle(el).display, el.getClientRects().length, el.offsetWidth].join('|') : 'missing'; });";
    // SAFETY: WKUserScript's initializer on a fresh allocation with live arguments, on the main
    // thread.
    let script = unsafe {
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(source),
            WKUserScriptInjectionTime::AtDocumentStart,
            true,
            &world,
        )
    };
    // SAFETY: live objects on the main thread.
    unsafe { controller.addUserScript(&script) };
    h.apply(Effect::Navigate { tab, url }).is_ok()
        && h.wait(5000, |e| *e == WebEvent::LoadFinished { tab })
            .is_some()
}

fn probe_of(h: &mut H, tab: TabId) -> Result<String, String> {
    h.eval(tab, "String(window.__probe)")
}

fn early_of(h: &mut H, tab: TabId) -> Result<String, String> {
    h.eval(tab, "String(document.body.getAttribute('data-early'))")
}

fn hidden_before_first_paint(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    r.check(
        "this WebKit has the per-host user style sheet SPI, and says so as a capability (what \
         `curtain.pick` is gated on)",
        h.engine.curtain_sheets_supported() && h.engine.capabilities().host_style_sheets,
        format!("{:?}", h.engine.capabilities()),
    );
    // CONTROL: the same page with no rule has a layout box when the document is ready, and was
    // already laid out while it was parsed.
    let control = open_probed(&mut h, mtm, T1, "127.0.0.1", "/curtain/basic");
    let control_early = early_of(&mut h, T1);
    let control_probe = probe_of(&mut h, T1);
    r.check(
        "control: with no rule the element has a layout box (while parsed, and at DOMContentLoaded)",
        control
            && control_early.as_deref() == Ok("block|1")
            && control_probe.as_deref() == Ok("block|1|300"),
        format!("{control_early:?} {control_probe:?}"),
    );

    // What the control's controller holds with nothing hidden: find's colours (one user style sheet)
    // and the gesture ledger, a test world's frame tracker (`agent_frames`) and this test's probe
    // (three user scripts).
    let (base_sheets, base_scripts) = (sheet_count(&h, T1), user_script_count(&h, T1));
    r.check(
        "control: no Curtain sheet and no Curtain script on a tab whose host has no rules",
        base_sheets == Some(1)
            && base_scripts == Some(3)
            && h.engine.curtain_state(T1) == Some((Some("127.0.0.1".to_owned()), false)),
        format!(
            "sheets {base_sheets:?}, scripts {base_scripts:?}, {:?}",
            h.engine.curtain_state(T1)
        ),
    );

    // The same page with a rule for its host, set before the page loads: no box, ever.
    r.check(
        "SetHidden is accepted",
        hide(&mut h, None, "127.0.0.1", HIDE_TARGET),
        "",
    );
    let hidden = open_probed(&mut h, mtm, T2, "127.0.0.1", "/curtain/basic");
    let early = early_of(&mut h, T2);
    let probe = probe_of(&mut h, T2);
    r.check(
        "with the rule the element never has a layout box: not while the page is parsed (before \
         any paint), not at DOMContentLoaded (isolated eval)",
        hidden && early.as_deref() == Ok("none|0") && probe.as_deref() == Ok("none|0|0"),
        format!("{early:?} {probe:?}"),
    );
    let now = display_of(&mut h, T2, "target");
    let others = (
        display_of(&mut h, T2, "before"),
        display_of(&mut h, T2, "after"),
    );
    r.check(
        "and it stays hidden after the load; the rest of the page is untouched",
        now.as_deref() == Ok("none|0")
            && others.0.as_deref() == Ok("block|1")
            && others.1.as_deref() == Ok("block|1"),
        format!("{now:?} {others:?}"),
    );
    // Main frame only: a frame of the same host with its own #target keeps it.
    let frame = h.eval(
        T2,
        "(function () { var f = document.getElementById('frame'); \
         var t = f.contentDocument.getElementById('target'); \
         return f.contentWindow.getComputedStyle(t).display + '|' + t.getClientRects().length; })()",
    );
    r.check(
        "main frame only: the same host's frame is not hidden",
        frame.as_deref() == Ok("block|1"),
        format!("{frame:?}"),
    );
    // Not in the page's DOM or its style sheets, and no script is added for it.
    let dom = h.eval(
        T2,
        "document.querySelectorAll('style').length + '|' + document.styleSheets.length + '|' + \
         document.querySelectorAll('[data-curtain]').length",
    );
    r.check(
        "nothing is in the page's DOM: no <style>, no styleSheets entry",
        dom.as_deref() == Ok("0|0|0"),
        format!("{dom:?}"),
    );
    let (sheets, scripts) = (sheet_count(&h, T2), user_script_count(&h, T2));
    r.check(
        "WebKit's own counts: the tab with rules has exactly one more user style sheet than the \
         control had, and exactly as many user scripts (the Curtain adds none)",
        sheets == base_sheets.map(|n| n + 1) && scripts == base_scripts && scripts.is_some(),
        format!(
            "sheets {sheets:?} (was {base_sheets:?}), scripts {scripts:?} (was {base_scripts:?})"
        ),
    );
    // The control tab is on the same host: the rule reached its live page too, with no reload.
    let live = display_of(&mut h, T1, "target");
    r.check(
        "the control tab, on the same host, took the new rule live (the sheet is replaced; no reload)",
        live.as_deref() == Ok("none|0")
            && h.engine.curtain_state(T1) == Some((Some("127.0.0.1".to_owned()), true))
            && h.engine.curtain_state(T2) == Some((Some("127.0.0.1".to_owned()), true)),
        format!("{live:?} {:?} {:?}", h.engine.curtain_state(T1), h.engine.curtain_state(T2)),
    );
}

fn hidden_beats_the_pages_own_important(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // CONTROL: with no rule the page's `!important` (rule, attribute and script) shows the element.
    let control = open_probed(&mut h, mtm, T1, "127.0.0.1", "/curtain/important");
    h.spin(300);
    let shown = display_of(&mut h, T1, "target");
    r.check(
        "control: the page forces `display: block !important` and the element shows",
        control && shown.as_deref() == Ok("block|1"),
        format!("{shown:?}"),
    );
    // With the rule it stays hidden although the page keeps forcing it, three ways.
    hide(&mut h, None, "127.0.0.1", HIDE_TARGET);
    let hidden = open_probed(&mut h, mtm, T2, "127.0.0.1", "/curtain/important");
    let early = early_of(&mut h, T2);
    let probe = probe_of(&mut h, T2);
    h.spin(400);
    let later = display_of(&mut h, T2, "target");
    r.check(
        "FINDING: the user-level `!important` beats the page's own `!important` (a style rule, the \
         style attribute, and a script that re-forces it on a timer and on every change): the \
         element is hidden while parsed, at DOMContentLoaded and 400 ms later",
        hidden
            && early.as_deref() == Ok("none|0")
            && probe.as_deref() == Ok("none|0|0")
            && later.as_deref() == Ok("none|0"),
        format!("{early:?} {probe:?} {later:?}"),
    );
    // The page's own value is still what it set: the sheet won the cascade, nothing was rewritten.
    let inline = h.eval(
        T2,
        "document.getElementById('target').style.getPropertyValue('display') + '|' + \
         document.getElementById('target').style.getPropertyPriority('display')",
    );
    r.check(
        "the page's own inline value is untouched (the element is hidden by the cascade)",
        inline.as_deref() == Ok("block|important"),
        format!("{inline:?}"),
    );
}

fn hidden_follows_the_host(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    hide(&mut h, None, "127.0.0.1", HIDE_TARGET);
    let opened = open_probed(&mut h, mtm, T1, "127.0.0.1", "/curtain/basic");
    let base = sheet_count(&h, T1).unwrap_or(0);
    let first = early_of(&mut h, T1);
    r.check(
        "a page on a host with rules is hidden at first paint",
        opened
            && first.as_deref() == Ok("none|0")
            && h.engine.curtain_state(T1) == Some((Some("127.0.0.1".to_owned()), true)),
        format!("{first:?}"),
    );

    // To another host that has no rules (the same page on `localhost`): the old host's sheet goes
    // before the new document starts, and the tab carries nothing.
    let nav = h.apply(Effect::Navigate {
        tab: T1,
        url: url_on(&h, "localhost", "/curtain/basic"),
    });
    let done = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let early = early_of(&mut h, T1);
    let probe = probe_of(&mut h, T1);
    let on_new = display_of(&mut h, T1, "target");
    r.check(
        "another host with no rules: the page's element shows (the old sheet is gone before the new \
         document starts), at first paint and after",
        nav.is_ok() && done.is_some() && early.as_deref() == Ok("block|1") && on_new.as_deref() == Ok("block|1"),
        format!("{nav:?} early {early:?} now {on_new:?} probe {probe:?}"),
    );
    r.check(
        "a tab on a host with no rules carries nothing: no sheet on its controller, none in its slot",
        h.engine.curtain_state(T1) == Some((Some("localhost".to_owned()), false))
            && sheet_count(&h, T1) == Some(base.saturating_sub(1)),
        format!("{:?} sheets {:?} (was {base})", h.engine.curtain_state(T1), sheet_count(&h, T1)),
    );

    // A rule arrives for this host while its page is up: the live page takes it, with no reload.
    let before_loads = h.count(|e| matches!(e, WebEvent::LoadFinished { .. }));
    hide(&mut h, None, "localhost", HIDE_TARGET);
    let live = display_of(&mut h, T1, "target");
    r.check(
        "a rule added for the page's host hides it live (the sheet is replaced; no reload)",
        live.as_deref() == Ok("none|0")
            && h.count(|e| matches!(e, WebEvent::LoadFinished { .. })) == before_loads
            && h.engine.curtain_state(T1) == Some((Some("localhost".to_owned()), true)),
        format!("{live:?}"),
    );
    // Taking it off (the last rule of the host) shows the element again, live.
    hide(&mut h, None, "localhost", "");
    let shown = display_of(&mut h, T1, "target");
    r.check(
        "removing the host's rules shows it again, live, and the view carries nothing again",
        shown.as_deref() == Ok("block|1")
            && h.engine.curtain_state(T1) == Some((Some("localhost".to_owned()), false)),
        format!("{shown:?}"),
    );

    // Back to the host with rules: hidden at first paint again.
    let nav = h.apply(Effect::Navigate {
        tab: T1,
        url: url_on(&h, "127.0.0.1", "/curtain/basic"),
    });
    let done = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let early = early_of(&mut h, T1);
    r.check(
        "and back to the host with rules: hidden at first paint again",
        nav.is_ok() && done.is_some() && early.as_deref() == Ok("none|0"),
        format!("{early:?}"),
    );
    // A navigation that never commits (nothing listens on port 1) leaves the page as it was, with
    // its sheet: the destination's sheet must not stay on it.
    let bad = SiteUrl::parse("http://localhost:1/x").unwrap_or_else(|_| std::process::exit(2));
    hide(&mut h, None, "localhost", HIDE_TARGET);
    let nav = h.apply(Effect::Navigate { tab: T1, url: bad });
    let _failed = h.wait(8000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let still = display_of(&mut h, T1, "target");
    r.check(
        "a navigation that fails leaves the old page with its own sheet (the destination's is off)",
        nav.is_ok()
            && still.as_deref() == Ok("none|0")
            && h.engine.curtain_state(T1) == Some((Some("127.0.0.1".to_owned()), true)),
        format!("{still:?} {:?}", h.engine.curtain_state(T1)),
    );
}

/// Two hosts with the same text of sheet (the same `#target` hidden on both): a tab that goes from
/// one to the other must get the second host's own sheet. The sheet is matched to its host
/// (`*://host/*`), so one that is left on the tab from the first host matches nothing on the second,
/// whatever its text says. (The review's real-app case: `#cookie-banner` hidden on `example.com`
/// and `www.example.com`.)
fn hidden_follows_between_hosts_with_the_same_sheet(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    hide(&mut h, None, "127.0.0.1", HIDE_TARGET);
    hide(&mut h, None, "localhost", HIDE_TARGET);
    // CONTROL: a fresh tab straight onto the second host is hidden at first paint.
    let fresh = open_probed(&mut h, mtm, T2, "localhost", "/curtain/basic");
    let fresh_early = early_of(&mut h, T2);
    r.check(
        "control: a tab opened on the second host is hidden at first paint",
        fresh && fresh_early.as_deref() == Ok("none|0"),
        format!("{fresh_early:?}"),
    );
    // The tab goes from the first host to the second: the same sheet text, another host.
    let first = open_probed(&mut h, mtm, T1, "127.0.0.1", "/curtain/basic");
    let first_early = early_of(&mut h, T1);
    let nav = h.apply(Effect::Navigate {
        tab: T1,
        url: url_on(&h, "localhost", "/curtain/basic"),
    });
    let done = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let early = early_of(&mut h, T1);
    let probe = probe_of(&mut h, T1);
    let now = display_of(&mut h, T1, "target");
    r.check(
        "from the first host to the second, with equal sheets: hidden at first paint, at \
         DOMContentLoaded and after",
        first
            && first_early.as_deref() == Ok("none|0")
            && nav.is_ok()
            && done.is_some()
            && early.as_deref() == Ok("none|0")
            && probe.as_deref() == Ok("none|0|0")
            && now.as_deref() == Ok("none|0"),
        format!("{first_early:?} then early {early:?} probe {probe:?} now {now:?}"),
    );
    // A reload keeps it, and the view says it carries a sheet for the second host.
    h.apply(Effect::Reload { tab: T1 }).ok();
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let reloaded = early_of(&mut h, T1);
    r.check(
        "and after a reload; the slot is on the second host with a sheet",
        reloaded.as_deref() == Ok("none|0")
            && h.engine.curtain_state(T1) == Some((Some("localhost".to_owned()), true)),
        format!("{reloaded:?} {:?}", h.engine.curtain_state(T1)),
    );
    // And back again, the other way round.
    h.apply(Effect::Navigate {
        tab: T1,
        url: url_on(&h, "127.0.0.1", "/curtain/basic"),
    })
    .ok();
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let back = early_of(&mut h, T1);
    r.check(
        "and back to the first host the same way",
        back.as_deref() == Ok("none|0"),
        format!("{back:?}"),
    );
}

fn hidden_follows_a_redirect(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // The person's rules are for `localhost` only; the tab starts on `127.0.0.1` (none) and is sent
    // to `localhost` by the server: the sheet must be on before the new document.
    hide(&mut h, None, "localhost", HIDE_TARGET);
    let opened = open_probed(&mut h, mtm, T1, "127.0.0.1", "/curtain/basic");
    let plain = early_of(&mut h, T1);
    r.check(
        "control: a page on a host with no rules is shown",
        opened && plain.as_deref() == Ok("block|1"),
        format!("{plain:?}"),
    );
    let nav = h.apply(Effect::Navigate {
        tab: T1,
        url: h.url("/curtain-redirect"),
    });
    let done = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let early = early_of(&mut h, T1);
    let probe = probe_of(&mut h, T1);
    let url = h.eval(T1, "location.hostname");
    r.check(
        "a server redirect to another host: the destination's rules apply at first paint",
        nav.is_ok()
            && done.is_some()
            && url.as_deref() == Ok("localhost")
            && early.as_deref() == Ok("none|0")
            && probe.as_deref() == Ok("none|0|0"),
        format!("{url:?} {early:?} {probe:?}"),
    );
}

fn hidden_for_a_tab_is_its_own(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // A private tab's own rule applies to that tab only; the person's rule for the host applies to
    // both; the two together make the tab's sheet.
    let both = open_probed(&mut h, mtm, T1, "127.0.0.1", "/curtain/basic");
    let private = h.open(T2, "/curtain/basic", true).is_some();
    r.check(
        "a normal and a private tab are on the same host",
        both && private,
        "",
    );
    hide(&mut h, Some(T2), "127.0.0.1", HIDE_TARGET);
    let t1 = display_of(&mut h, T1, "target");
    let t2 = display_of(&mut h, T2, "target");
    r.check(
        "a rule of the private tab's own hides there and only there (live)",
        t1.as_deref() == Ok("block|1") && t2.as_deref() == Ok("none|0"),
        format!("{t1:?} {t2:?}"),
    );
    r.check(
        "the person's list holds nothing of it",
        h.engine.curtain_counts() == (0, 1),
        format!("{:?}", h.engine.curtain_counts()),
    );
    // The person's rule for the host reaches both, and the private tab keeps its own as well.
    hide(
        &mut h,
        None,
        "127.0.0.1",
        "#before{display:none!important}\n",
    );
    let after = (
        display_of(&mut h, T1, "before"),
        display_of(&mut h, T2, "before"),
        display_of(&mut h, T2, "target"),
    );
    r.check(
        "the person's rule hides in both tabs; the private tab still has its own",
        after.0.as_deref() == Ok("none|0")
            && after.1.as_deref() == Ok("none|0")
            && after.2.as_deref() == Ok("none|0"),
        format!("{after:?}"),
    );
    // Closing the tab's rules (the engine sends an empty sheet when the tab closes) shows it again,
    // and the entry goes: nothing is left for a tab that is gone.
    hide(&mut h, Some(T2), "127.0.0.1", "");
    let back = display_of(&mut h, T2, "target");
    r.check(
        "an empty sheet for the tab forgets its own rules, and the table is empty of tabs again",
        back.as_deref() == Ok("block|1") && h.engine.curtain_counts() == (1, 0),
        format!("{back:?} {:?}", h.engine.curtain_counts()),
    );
}

fn hidden_in_a_popup_leaves_its_opener_alone(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // The opener's host has rules; the window it opens is on another host (no rules). A window shares
    // its opener's user content controller: its page must not take the opener's sheet away, and the
    // opener's sheet must not hide anything in the window's page.
    hide(&mut h, None, "127.0.0.1", HIDE_TARGET);
    let opened = h.open(T1, "/curtain/opener", false).is_some();
    let hidden_first = display_of(&mut h, T1, "target");
    let clicked = h.click(T1, 200.0, 300.0, NSEventModifierFlags::empty());
    let got = h.opened(5000).as_ref().and_then(parts);
    let surface = got.and_then(|p| p.1).unwrap_or(SurfaceId(0));
    let adopted = h.apply(Effect::AdoptView { tab: T2, surface });
    let loaded = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    h.show(surface);
    r.check(
        "a window on another host was opened and adopted as a tab",
        opened && clicked && adopted == Ok(Some(surface)) && loaded.is_some(),
        format!("{adopted:?} {loaded:?}"),
    );
    let (t1, t2) = (
        display_of(&mut h, T1, "target"),
        display_of(&mut h, T2, "target"),
    );
    r.check(
        "the opener is still hidden and the window's page (no rules) is shown",
        hidden_first.as_deref() == Ok("none|0")
            && t1.as_deref() == Ok("none|0")
            && t2.as_deref() == Ok("block|1"),
        format!("{hidden_first:?} {t1:?} {t2:?}"),
    );
    // Rules for the window's host: it is hidden there, the opener is as it was.
    hide(&mut h, None, "localhost", HIDE_TARGET);
    let (t1, t2) = (
        display_of(&mut h, T1, "target"),
        display_of(&mut h, T2, "target"),
    );
    r.check(
        "rules for the window's host hide its page live; the opener is unaffected",
        t1.as_deref() == Ok("none|0") && t2.as_deref() == Ok("none|0"),
        format!("{t1:?} {t2:?}"),
    );
    // The window's tab closes: its sheet leaves the shared controller; the opener keeps its own.
    let _ = h.apply(Effect::DestroyView {
        tab: T2,
        snapshot: false,
    });
    h.spin(200);
    let t1 = display_of(&mut h, T1, "target");
    r.check(
        "closing the window's tab takes its sheet off the controller it shared; the opener is still hidden",
        t1.as_deref() == Ok("none|0") && sheet_count(&h, T1) == Some(2),
        format!("{t1:?} sheets {:?}", sheet_count(&h, T1)),
    );
}

fn hidden_survives_sleep_and_wake(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    hide(&mut h, None, "127.0.0.1", HIDE_TARGET);
    let opened = h.open(T1, "/curtain/basic", false).is_some();
    let before = display_of(&mut h, T1, "target");
    // Sleep (the view goes, its page's state is kept) and wake (a new view from that state).
    let slept = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: true,
    });
    h.spin(200);
    let woke = h.apply(Effect::RestoreView { tab: T1 });
    let surface = woke.clone().ok().flatten();
    if let Some(surface) = surface {
        h.show(surface);
    }
    let loaded = h.wait(8000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    let after = display_of(&mut h, T1, "target");
    r.check(
        "a tab that slept and woke has its page hidden again",
        opened
            && before.as_deref() == Ok("none|0")
            && slept.is_ok()
            && woke.is_ok()
            && loaded.is_some()
            && after.as_deref() == Ok("none|0")
            && h.engine.curtain_state(T1) == Some((Some("127.0.0.1".to_owned()), true)),
        format!("{before:?} {woke:?} {after:?}"),
    );
}

// ---- the picker ---------------------------------------------------------------------------------

/// Where the picker's test elements are, in window points from the bottom left (the window is
/// 800 × 600 and the page has no margin): the centre of each.
const PICK_HERO: (f64, f64) = (150.0, 570.0);
const PICK_PROMO: (f64, f64) = (150.0, 500.0);
const PICK_LI_TWO: (f64, f64) = (150.0, 400.0);
const PICK_TAILWIND: (f64, f64) = (150.0, 290.0);
const PICK_TWIN: (f64, f64) = (500.0, 580.0);
const PICK_NOTHING: (f64, f64) = (700.0, 300.0);
/// An element whose name is not a plain tag (`x_y`), with no id and no class.
const PICK_ODD_TAG: (f64, f64) = (450.0, 480.0);
/// The three elements whose label has an emoji across a cut (see `picker_labels_never_split_a_character`).
const PICK_EMOJI_40: (f64, f64) = (450.0, 435.0);
const PICK_EMOJI_80: (f64, f64) = (450.0, 395.0);
const PICK_EMOJI_ARIA: (f64, f64) = (450.0, 355.0);

fn start_pick(h: &mut H, tab: TabId, token: u64) -> bool {
    h.apply(Effect::StartPick {
        tab,
        token: ReplyId(token),
    })
    .is_ok()
}

fn picked_or_ended(h: &mut H, ms: u64) -> Option<WebEvent> {
    h.wait(ms, |e| {
        matches!(e, WebEvent::Picked { .. } | WebEvent::PickEnded { .. })
    })
}

/// A real mouse move to `(x, y)` (window points from the bottom left) over `tab`'s view, with the
/// left button held: AppKit's `mouseMoved:` called on a `WKWebView` directly reaches no page (it needs
/// the tracking areas of a live window), but `mouseDragged:` does, and the page sees an ordinary
/// trusted `mousemove` (with `buttons` 1). The picker's hover is the same for any trusted
/// `mousemove`. Call `release` to let the button go.
fn mouse_move(h: &mut H, tab: TabId, x: f64, y: f64) -> bool {
    let Some(web) = h.web(tab) else {
        return false;
    };
    let number = h.window.windowNumber();
    let uptime = NSProcessInfo::processInfo().systemUptime();
    let event = |kind| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            NSPoint::new(x, y),
            NSEventModifierFlags::empty(),
            uptime,
            number,
            None,
            0,
            1,
            1.0,
        )
    };
    let (Some(down), Some(drag)) = (
        event(NSEventType::LeftMouseDown),
        event(NSEventType::LeftMouseDragged),
    ) else {
        return false;
    };
    web.mouseDown(&down);
    web.mouseDragged(&drag);
    true
}

/// Lets go of the button `mouse_move` held, at `(x, y)`.
fn release(h: &mut H, tab: TabId, x: f64, y: f64) {
    let Some(web) = h.web(tab) else {
        return;
    };
    let number = h.window.windowNumber();
    let uptime = NSProcessInfo::processInfo().systemUptime();
    if let Some(up) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseUp,
        NSPoint::new(x, y),
        NSEventModifierFlags::empty(),
        uptime,
        number,
        None,
        0,
        1,
        1.0,
    ) {
        web.mouseUp(&up);
    }
}

/// A real Esc key press on `tab`'s view (the view is made the window's first responder first).
fn press_escape(h: &mut H, tab: TabId) -> bool {
    let Some(web) = h.web(tab) else {
        return false;
    };
    h.window.makeKeyAndOrderFront(None);
    h.window.makeFirstResponder(Some(&web));
    let number = h.window.windowNumber();
    let uptime = NSProcessInfo::processInfo().systemUptime();
    let esc = NSString::from_str("\u{1b}");
    let Some(down) = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        NSEventType::KeyDown,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        uptime,
        number,
        None,
        &esc,
        &esc,
        false,
        53,
    ) else {
        return false;
    };
    web.keyDown(&down);
    true
}

/// The page's own record of the events it saw (`data-seen`).
fn seen_of(h: &mut H, tab: TabId) -> Result<String, String> {
    h.eval(tab, "String(document.body.getAttribute('data-seen'))")
}

fn picker_returns_unique_in_grammar_selectors(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/curtain/picker", false);
    // (what the person clicks, the selector the picker must answer, what it is)
    let cases = [
        (PICK_HERO, "#hero", "an id that is unique"),
        (PICK_PROMO, ".promo", "a class that selects it alone"),
        (
            PICK_LI_TWO,
            "#list>li:nth-of-type(2)",
            "no id or class: an nth-of-type path from the nearest ancestor with a unique id",
        ),
        (
            PICK_TWIN,
            "body>p:nth-of-type(2)",
            "a class two elements share: the path from body",
        ),
        (
            PICK_TAILWIND,
            "body>main>section>div",
            "Tailwind-style classes (`md:flex`, `w-1/2`) are not plain: the path from body",
        ),
    ];
    for (n, ((x, y), want, what)) in cases.into_iter().enumerate() {
        let token = 10 + u64::try_from(n).unwrap_or(0);
        let started = start_pick(&mut h, T1, token);
        let clicked = h.click(T1, x, y, NSEventModifierFlags::empty());
        let got = picked_or_ended(&mut h, 3000);
        let (selector, label) = match &got {
            Some(WebEvent::Picked {
                tab,
                token: t,
                selector,
                label,
            }) if *tab == T1 && *t == ReplyId(token) => (selector.clone(), label.clone()),
            _ => (String::new(), String::new()),
        };
        // The selector is in the Rust grammar, and in the page it matches exactly that element.
        let in_grammar = emblem_domain::curtain::validate_selector(&selector).is_ok();
        let count = h.eval(
            T1,
            &format!("String(document.querySelectorAll('{selector}').length)"),
        );
        r.check(
            &format!("{what}: `{want}`"),
            started && clicked && selector == want && in_grammar && count.as_deref() == Ok("1"),
            format!("{got:?} in grammar {in_grammar}, matches {count:?}"),
        );
        if want == ".promo" {
            r.check(
                "its label is the tag and its text on one line, at most 80 characters",
                label == "p Buy now and save",
                format!("{label:?}"),
            );
        }
    }
    // An element with no id, no class and a name that is not a plain tag has no selector in the
    // grammar: the path would need a tag for it, so the answer is "no selector", never a
    // compound that is only `:nth-of-type(N)`.
    // CONTROL: the point really is on that element (a miss would be `body`, also "no selector").
    let under = h.eval(
        T1,
        "(function () { var e = document.elementFromPoint(450, 120); \
         return e.localName + '|' + e.getAttribute('id') + '|' + e.getAttribute('class'); })()",
    );
    r.check(
        "control: the point is on the `x_y` element, which has no id and no class",
        under.as_deref() == Ok("x_y|null|null"),
        format!("{under:?}"),
    );
    let started = start_pick(&mut h, T1, 98);
    let clicked = h.click(
        T1,
        PICK_ODD_TAG.0,
        PICK_ODD_TAG.1,
        NSEventModifierFlags::empty(),
    );
    let got = picked_or_ended(&mut h, 3000);
    r.check(
        "an element that is not a plain tag, with no id or class, is `no selector` (a path piece always has a tag)",
        started
            && clicked
            && matches!(got, Some(WebEvent::PickEnded { token, why: emblem_engine::PickEnd::NoSelector, .. }) if token == ReplyId(98)),
        format!("{got:?}"),
    );
    // The page itself cannot be picked: `html` and `body` are refused, never a broad selector.
    let started = start_pick(&mut h, T1, 99);
    let clicked = h.click(
        T1,
        PICK_NOTHING.0,
        PICK_NOTHING.1,
        NSEventModifierFlags::empty(),
    );
    let got = picked_or_ended(&mut h, 3000);
    r.check(
        "a click on the page itself is `no selector`, not `body`",
        started
            && clicked
            && matches!(got, Some(WebEvent::PickEnded { token, why: emblem_engine::PickEnd::NoSelector, .. }) if token == ReplyId(99)),
        format!("{got:?}"),
    );
}

fn picker_ignores_the_pages_synthetic_events_and_the_page_never_sees_the_click(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/curtain/picker?fake", false);
    // The pick starts now; 600 ms after the page loaded it dispatches its own click on #hero and an
    // Esc keydown on the window. The picker must not take either.
    let started = start_pick(&mut h, T1, 21);
    h.spin(1500);
    let fake = h.eval(T1, "String(document.body.getAttribute('data-fake'))");
    let still = h.eval(T1, "String(typeof window.__emblemPick)");
    let ev = picked_or_ended(&mut h, 200);
    let seen = seen_of(&mut h, T1);
    r.check(
        "a click and an Esc the page dispatches itself are ignored: no answer, the picker still runs",
        started && fake.as_deref() == Ok("sent") && ev.is_none() && still.as_deref() == Ok("object"),
        format!("fake {fake:?}, event {ev:?}, picker {still:?}"),
    );
    r.check(
        "and the page still got its own click, on both its listeners (the picker did not touch it): \
         control for the next check",
        seen.as_ref().is_ok_and(|s| s.contains("\"click\":2")),
        format!("{seen:?}"),
    );
    // The person's real click: chosen, and the page sees none of its events.
    h.eval(T1, "document.body.removeAttribute('data-seen')")
        .ok();
    let clicked = h.click(T1, PICK_HERO.0, PICK_HERO.1, NSEventModifierFlags::empty());
    let got = picked_or_ended(&mut h, 3000);
    let seen = seen_of(&mut h, T1);
    r.check(
        "a real click is taken, and the page sees none of its click, mouse or pointer events",
        clicked
            && matches!(&got, Some(WebEvent::Picked { selector, .. }) if selector == "#hero")
            && seen.as_deref() == Ok("null"),
        format!("{got:?} seen {seen:?}"),
    );
    // After the pick the picker is gone: the next real click is the page's (control).
    let clicked = h.click(T1, PICK_HERO.0, PICK_HERO.1, NSEventModifierFlags::empty());
    h.spin(300);
    let seen = seen_of(&mut h, T1);
    r.check(
        "after the pick the listeners are gone: the next click reaches the page",
        clicked
            && seen
                .as_ref()
                .is_ok_and(|s| s.contains("\"click\":4") && s.contains("\"mousedown\":2")),
        format!("{seen:?}"),
    );
}

/// A page controls its own text, so it can put an emoji (two UTF-16 units) across the place the
/// picker cuts a label (unit 40 of the text, unit 80 of the label, the same for an aria-label). Cut
/// by unit that leaves half a surrogate pair, which `NSString.UTF8String` answers NULL for and which
/// aborts a debug build of objc2 0.6.5 (not catchable). The picker cuts by code point, and the
/// handler reads every string from its UTF-16 units: in a debug build (as the tests run) the old code
/// aborts this test.
fn picker_labels_never_split_a_character(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/curtain/picker", false);
    let a = "a".repeat(39);
    let longtag = "b".repeat(43);
    let c = "c".repeat(33);
    let cases = [
        (
            PICK_EMOJI_40,
            format!("div {a}\u{1f600}"),
            "an emoji across unit 40 of the text",
        ),
        (
            PICK_EMOJI_80,
            format!("x-{longtag} {c}\u{1f600}"),
            "an emoji across unit 80 of the label (a long tag name)",
        ),
        (
            PICK_EMOJI_ARIA,
            format!("div {a}\u{1f600}"),
            "an emoji across unit 40 of an aria-label",
        ),
    ];
    for (n, ((x, y), want, what)) in cases.into_iter().enumerate() {
        let token = 70 + u64::try_from(n).unwrap_or(0);
        let started = start_pick(&mut h, T1, token);
        let clicked = h.click(T1, x, y, NSEventModifierFlags::empty());
        let got = picked_or_ended(&mut h, 3000);
        let label = match &got {
            Some(WebEvent::Picked {
                token: t, label, ..
            }) if *t == ReplyId(token) => Some(label.clone()),
            _ => None,
        };
        r.check(
            &format!("{what}: the label is whole, the emoji kept"),
            started && clicked && label.as_deref() == Some(want.as_str()),
            format!("{label:?} (want {want:?}), event {got:?}"),
        );
    }
}

fn picker_esc_cancels_and_leaves_nothing(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/curtain/picker", false);
    let dom = |h: &mut H| {
        h.eval(T1, "document.documentElement.outerHTML.length + '|' + document.querySelectorAll('*').length")
    };
    let before = dom(&mut h);
    let started = start_pick(&mut h, T1, 31);
    // While it runs there is one more element (the overlay) and the picker's object.
    let during = dom(&mut h);
    let present = h.eval(T1, "String(typeof window.__emblemPick)");
    r.check(
        "while picking: one overlay element is added and the picker is there",
        started && before != during && present.as_deref() == Ok("object"),
        format!("{before:?} -> {during:?} {present:?}"),
    );
    let pressed = press_escape(&mut h, T1);
    let got = picked_or_ended(&mut h, 3000);
    let after = dom(&mut h);
    let gone = h.eval(T1, "String(typeof window.__emblemPick)");
    r.check(
        "Esc ends the pick as cancelled and leaves nothing in the DOM (same size, same element count)",
        pressed
            && matches!(got, Some(WebEvent::PickEnded { token, why: emblem_engine::PickEnd::Cancelled, .. }) if token == ReplyId(31))
            && after == before
            && gone.as_deref() == Ok("undefined"),
        format!("{got:?} {before:?} -> {after:?} {gone:?}"),
    );
    // The listeners are gone too: a real click now is the page's own.
    h.eval(T1, "document.body.removeAttribute('data-seen')")
        .ok();
    h.click(T1, PICK_HERO.0, PICK_HERO.1, NSEventModifierFlags::empty());
    h.spin(300);
    let seen = seen_of(&mut h, T1);
    r.check(
        "after Esc a real click reaches the page (nothing swallows it any more)",
        seen.as_ref()
            .is_ok_and(|s| s.contains("\"click\":2") && s.contains("\"mousedown\":2")),
        format!("{seen:?}"),
    );
    // And after a click that chose: nothing left either.
    let before = dom(&mut h);
    start_pick(&mut h, T1, 32);
    h.click(
        T1,
        PICK_PROMO.0,
        PICK_PROMO.1,
        NSEventModifierFlags::empty(),
    );
    let got = picked_or_ended(&mut h, 3000);
    let after = dom(&mut h);
    r.check(
        "the overlay is removed after a pick that chose",
        matches!(got, Some(WebEvent::Picked { .. })) && after == before,
        format!("{got:?} {before:?} -> {after:?}"),
    );
}

fn picker_outlines_what_is_under_the_pointer(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/curtain/picker", false);
    start_pick(&mut h, T1, 41);
    let moved = mouse_move(&mut h, T1, PICK_PROMO.0, PICK_PROMO.1);
    h.spin(200);
    // The overlay (the one element with the highest z-index) sits over `.promo`: its box is the
    // element's, it takes no pointer events, and it is fixed.
    let overlay = h.eval(
        T1,
        "(function () { var o = Array.from(document.documentElement.children).filter(function (e) { \
           return e.style && e.style.zIndex === '2147483647'; }); \
         if (o.length !== 1) { return 'count ' + o.length; } \
         var b = o[0].getBoundingClientRect(), p = document.querySelector('.promo').getBoundingClientRect(); \
         return [o[0].style.position, o[0].style.pointerEvents, o[0].style.display, \
                 Math.round(b.left) === Math.round(p.left), Math.round(b.top) === Math.round(p.top), \
                 Math.round(b.width) === Math.round(p.width), Math.round(b.height) === Math.round(p.height), \
                 o[0].parentNode === document.documentElement].join('|'); })()",
    );
    r.check(
        "hovering outlines the element: one fixed overlay, pointer-events none, over its box",
        moved && overlay.as_deref() == Ok("fixed|none|block|true|true|true|true|true"),
        format!("{overlay:?}"),
    );
    // Over the page itself there is no outline.
    mouse_move(&mut h, T1, PICK_NOTHING.0, PICK_NOTHING.1);
    h.spin(200);
    let hidden = h.eval(
        T1,
        "Array.from(document.documentElement.children).filter(function (e) { \
         return e.style && e.style.zIndex === '2147483647'; })[0].style.display",
    );
    r.check(
        "over the page itself (body, html) the outline is hidden",
        hidden.as_deref() == Ok("none"),
        format!("{hidden:?}"),
    );
    // The picker touched nothing of the page's own elements or styles.
    let styled = h.eval(
        T1,
        "String(document.querySelector('.promo').getAttribute('style'))",
    );
    r.check(
        "the page's own elements keep their own style attributes",
        styled.as_deref() == Ok("null"),
        format!("{styled:?}"),
    );
    // End the pick, then let the button go: no click is chosen, nothing is left.
    h.apply(Effect::EndPick { tab: T1 }).ok();
    release(&mut h, T1, PICK_NOTHING.0, PICK_NOTHING.1);
}

fn picker_is_taken_out_by_end_pick(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/curtain/picker", false);
    let count = |h: &mut H| {
        h.eval(
            T1,
            "document.querySelectorAll('*').length + '|' + typeof window.__emblemPick",
        )
    };
    let before = count(&mut h);
    start_pick(&mut h, T1, 51);
    let during = count(&mut h);
    let ended = h.apply(Effect::EndPick { tab: T1 });
    h.spin(200);
    let after = count(&mut h);
    // A second EndPick, and one for a tab with no view, are fine and say nothing.
    let again = h.apply(Effect::EndPick { tab: T1 });
    let nobody = h.apply(Effect::EndPick { tab: T3 });
    let silent = picked_or_ended(&mut h, 300);
    r.check(
        "EndPick takes the picker and its overlay out of the page, silently; a second one and one for \
         a tab with no view are no-ops",
        before == after && before != during && ended.is_ok() && again.is_ok() && nobody.is_ok() && silent.is_none(),
        format!("{before:?} {during:?} {after:?} {ended:?} {again:?} {nobody:?} {silent:?}"),
    );
    // A pick replaces a pick that is still on: one picker, one overlay.
    start_pick(&mut h, T1, 52);
    start_pick(&mut h, T1, 53);
    let overlays = h.eval(
        T1,
        "String(Array.from(document.documentElement.children).filter(function (e) { \
         return e.style && e.style.zIndex === '2147483647'; }).length)",
    );
    r.check(
        "a second StartPick replaces the first: one overlay",
        overlays.as_deref() == Ok("1"),
        format!("{overlays:?}"),
    );
    h.apply(Effect::EndPick { tab: T1 }).ok();
}

fn page_cannot_post_to_curtain_handler(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/curtain/picker", false);
    let posted = h.eval(T1, "String(document.body.getAttribute('data-posted'))");
    let handlers = h.eval(T1, "String(document.body.getAttribute('data-handlers'))");
    let ev = picked_or_ended(&mut h, 500);
    r.check(
        "the page's own scripts cannot see the picker's handler, and a post throws: no event",
        posted.as_deref() == Ok("threw")
            && handlers
                .as_ref()
                .is_ok_and(|s| !s.contains("emblemCurtain"))
            && ev.is_none(),
        format!("posted {posted:?}, handlers {handlers:?}, event {ev:?}"),
    );
    // Control: from the isolated world the same post goes through (so the page's `threw` is the
    // handler being out of its reach, not a handler that does not work).
    let sent = h.eval(
        T1,
        "window.webkit.messageHandlers.emblemCurtain.postMessage({t: 5, k: 'cancelled'}); 'sent'",
    );
    let ev = picked_or_ended(&mut h, 2000);
    r.check(
        "control: the isolated world's post arrives as a PickEnded for that tab and token",
        sent.as_deref() == Ok("sent")
            && matches!(ev, Some(WebEvent::PickEnded { tab, token, why: emblem_engine::PickEnd::Cancelled }) if tab == T1 && token == ReplyId(5)),
        format!("{sent:?} {ev:?}"),
    );
}

fn curtain_handler_checks_lengths(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/curtain/basic", false);
    let post = |h: &mut H, body: &str| {
        h.eval(
            T1,
            &format!("window.webkit.messageHandlers.emblemCurtain.postMessage({body}); 'sent'"),
        )
    };
    // At the caps: taken as they are.
    let at_cap = post(
        &mut h,
        "{t: 61, k: 'picked', s: '#' + 'a'.repeat(511), l: 'x'.repeat(400)}",
    );
    let ev = picked_or_ended(&mut h, 3000);
    r.check(
        "a selector of 512 and a label of 400 UTF-16 units are copied and sent",
        at_cap.as_deref() == Ok("sent")
            && matches!(&ev, Some(WebEvent::Picked { token, selector, label, .. })
                if *token == ReplyId(61) && selector.len() == 512 && label.len() == 400),
        format!(
            "{:?}",
            ev.as_ref()
                .map(|e| format!("{e:?}").chars().take(60).collect::<String>())
        ),
    );
    // A string with half a surrogate pair in it (a page's text can have one; so can a script's): it
    // is read from its UTF-16 units and the half becomes U+FFFD. It never aborts (`NSString`'s own
    // UTF-8 view answers NULL for it and a debug build of objc2 0.6.5 aborts on that).
    let lone = post(&mut h, "{t: 64, k: 'picked', s: '#ok', l: 'ab\\uD83D'}");
    let ev = picked_or_ended(&mut h, 3000);
    r.check(
        "a label with a lone high surrogate arrives as a string with U+FFFD in its place",
        lone.as_deref() == Ok("sent")
            && matches!(&ev, Some(WebEvent::Picked { token, label, .. })
                if *token == ReplyId(64) && label == "ab\u{fffd}"),
        format!("{ev:?}"),
    );
    let lone = post(
        &mut h,
        "{t: 65, k: 'picked', s: '#a\\uDE00b', l: '\\uDC00'}",
    );
    let ev = picked_or_ended(&mut h, 3000);
    r.check(
        "and so do a lone low surrogate in the selector (the engine refuses that selector: not ASCII) \
         and one alone as the label",
        lone.as_deref() == Ok("sent")
            && matches!(&ev, Some(WebEvent::Picked { token, selector, label, .. })
                if *token == ReplyId(65) && selector == "#a\u{fffd}b" && label == "\u{fffd}"),
        format!("{ev:?}"),
    );
    // One over, and enormous: refused before they are copied, and the pick ends as failed.
    for (what, body) in [
        (
            "a selector one unit over the cap",
            "{t: 62, k: 'picked', s: '#' + 'a'.repeat(512), l: 'x'}",
        ),
        (
            "a selector of a million units",
            "{t: 62, k: 'picked', s: 'a'.repeat(1000000), l: 'x'}",
        ),
        (
            "a label one unit over the cap",
            "{t: 62, k: 'picked', s: '#a', l: 'x'.repeat(401)}",
        ),
        (
            "a label of a million units",
            "{t: 62, k: 'picked', s: '#a', l: 'x'.repeat(1000000)}",
        ),
        (
            "a kind that is not one of ours",
            "{t: 62, k: 'rm -rf', s: '#a', l: 'x'}",
        ),
        (
            "a selector that is not a string",
            "{t: 62, k: 'picked', s: 12, l: 'x'}",
        ),
        ("a missing label", "{t: 62, k: 'picked', s: '#a'}"),
    ] {
        post(&mut h, body).ok();
        let ev = picked_or_ended(&mut h, 3000);
        r.check(
            &format!("{what}: the pick ends as failed, nothing is picked"),
            matches!(&ev, Some(WebEvent::PickEnded { token, why: emblem_engine::PickEnd::Failed, .. }) if *token == ReplyId(62)),
            format!("{:?}", ev.as_ref().map(|e| format!("{e:?}").chars().take(80).collect::<String>())),
        );
    }
    // Not even a pick's token: dropped without an event.
    for (what, body) in [
        ("a string", "'hello'"),
        ("a number", "7"),
        ("an array", "[1, 2]"),
        ("a dictionary with no token", "{k: 'cancelled'}"),
        ("a negative token", "{t: -1, k: 'cancelled'}"),
        (
            "a dictionary of nine entries",
            "{t: 63, k: 'cancelled', a: 1, b: 2, c: 3, d: 4, e: 5, f: 6, g: 7}",
        ),
    ] {
        post(&mut h, body).ok();
        let ev = picked_or_ended(&mut h, 400);
        r.check(
            &format!("{what}: dropped, no event"),
            ev.is_none(),
            format!("{ev:?}"),
        );
    }
}

// ---- picture in picture -------------------------------------------------------------------------

impl H {
    /// Waits until the page of `tab` says its videos are as the fixture asked (`data-ready`).
    fn pip_ready(&mut self, tab: TabId) -> bool {
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            if self
                .eval(tab, "String(document.body.getAttribute('data-ready'))")
                .as_deref()
                == Ok("1")
            {
                return true;
            }
            self.spin(100);
        }
        false
    }

    /// Waits until the main thread of `tab`'s page is idle: a trivial script answers within 200 ms.
    /// (A page of many thousands of `<video>`s keeps WebKit busy for a long time building them,
    /// which is the page's own cost, not the request's.)
    fn settle(&mut self, tab: TabId) -> bool {
        let until = Instant::now() + Duration::from_secs(60);
        while Instant::now() < until {
            let began = Instant::now();
            if self.eval(tab, "1 + 1").as_deref() == Ok("2")
                && began.elapsed() < Duration::from_millis(200)
            {
                return true;
            }
            self.spin(100);
        }
        false
    }

    /// Plays video `id` again and waits until it does. In this harness the page is `hidden` (the
    /// window is never key), and WebKit pauses a video that leaves picture in picture while its page
    /// is hidden; a page the person is looking at goes on playing.
    fn pip_replay(&mut self, tab: TabId, id: &str) -> bool {
        let _ = self.eval(
            tab,
            &format!("document.getElementById('{id}').play().then(() => 'ok')"),
        );
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if self
                .eval(
                    tab,
                    &format!("String(!document.getElementById('{id}').paused)"),
                )
                .as_deref()
                == Ok("true")
            {
                return true;
            }
            self.spin(50);
        }
        false
    }

    /// `Effect::PictureInPicture` on `tab` and the word the page answers (or why not).
    fn pip(&mut self, tab: TabId, only_start: bool) -> Result<PipAnswer, String> {
        self.next_reply += 1;
        let reply = ReplyId(self.next_reply);
        self.apply(Effect::PictureInPicture {
            tab,
            only_start,
            reply,
        })?;
        match self.wait(
            8000,
            |e| matches!(e, WebEvent::PipResult { reply: r, .. } if *r == reply),
        ) {
            Some(WebEvent::PipResult { answer, .. }) => Ok(answer),
            _ => Err("no PipResult in 8 s".to_owned()),
        }
    }

    /// The id of the video that floats in `tab`'s page now (`document.pictureInPictureElement`, as
    /// the isolated world sees it: the page's own override of it is not there), or `-` for none.
    fn pip_element(&mut self, tab: TabId) -> String {
        self.eval(
            tab,
            "(function () { const e = document.pictureInPictureElement; return e ? (e.id || '?') : '-'; })()",
        )
        .unwrap_or_else(|e| format!("error: {e}"))
    }

    /// How many `PipChanged {tab, active}` events have been seen (and not taken).
    fn pip_changes(&self, tab: TabId, active: bool) -> usize {
        self.count(|e| *e == WebEvent::PipChanged { tab, active })
    }

    /// Runs `script` in the PAGE's own world (not the isolated one) and answers its string result:
    /// what the page's scripts see.
    fn page_eval(&mut self, tab: TabId, script: &str) -> Option<String> {
        let web = self.web(tab)?;
        let slot: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let put = Rc::clone(&slot);
        let done = RcBlock::new(
            move |result: *mut objc2::runtime::AnyObject, error: *mut objc2_foundation::NSError| {
                wk::guard(|| {
                    // SAFETY: WebKit passes a valid object or nil, alive for the call.
                    let text = unsafe { result.as_ref() }
                        .and_then(|r| r.downcast_ref::<NSString>())
                        .map(ToString::to_string);
                    if let Ok(mut slot) = put.try_borrow_mut() {
                        *slot = Some(if error.is_null() {
                            text.unwrap_or_default()
                        } else {
                            "error".to_owned()
                        });
                    }
                })
            },
        );
        // SAFETY: a live view, a live script and a handler WebKit copies and calls once, on the
        // main thread.
        unsafe {
            web.evaluateJavaScript_completionHandler(&NSString::from_str(script), Some(&done))
        };
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Ok(slot) = slot.try_borrow()
                && slot.is_some()
            {
                break;
            }
            self.step();
        }
        slot.try_borrow().ok().and_then(|s| s.clone())
    }

    /// Sets the view's picture-in-picture preference (the SPI's own setter), for a control.
    fn pip_preference(&self, tab: TabId, allowed: bool) {
        if let Some(web) = self.web(tab) {
            // SAFETY: the selector exists on this WebKit (the engine's capability says so, and the
            // tests that call this check it); it takes one BOOL, on the main thread.
            unsafe {
                let prefs = web.configuration().preferences();
                let () =
                    objc2::msg_send![&*prefs, _setAllowsPictureInPictureMediaPlayback: allowed];
            }
        }
    }
}

/// What `h.pip` answered, as the word.
fn word(answer: &Result<PipAnswer, String>) -> String {
    match answer {
        Ok(a) => a.word().to_owned(),
        Err(e) => format!("error: {e}"),
    }
}

fn pip_starts_for_playing_video(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    r.check(
        "the capability: this WebKit has the picture-in-picture SPI",
        h.engine.capabilities().pip,
        "Capabilities::pip",
    );
    h.open(T1, "/pip?v=a:320x180:p&mainpip=1", false);
    let ready = h.pip_ready(T1);
    r.check(
        "the fixture's video plays by itself: no gesture, no file, no network (a canvas stream)",
        ready,
        "data-ready",
    );
    // The control of the gesture question: nobody has clicked or pressed a key on this page, and
    // the page's OWN request is refused.
    h.spin(1200);
    let main = h.eval(T1, "String(document.body.getAttribute('data-main-pip'))");
    let nothing = h.pip_element(T1);
    r.check(
        "control: the page's own request, with no gesture, is refused (NotAllowedError); nothing floats",
        main.as_deref() == Ok("NotAllowedError") && nothing == "-",
        format!("page said {main:?}, floating {nothing}"),
    );
    r.check(
        "the view's preferences allow picture in picture (the SPI is on WKPreferences)",
        h.engine.picture_in_picture_allowed(T1) == Some(true),
        format!("{:?}", h.engine.picture_in_picture_allowed(T1)),
    );

    // Starts: observed in the page as WebKit has it, not as a flag of ours.
    let started = h.pip(T1, false);
    let element = h.pip_element(T1);
    let mode = h.eval(T1, "document.getElementById('a').webkitPresentationMode");
    let playing = h.eval(T1, "String(!document.getElementById('a').paused)");
    r.check(
        "pip_starts_for_playing_video: `started`, the video is document.pictureInPictureElement and its \
         presentation mode is picture-in-picture, and it still plays",
        word(&started) == "started"
            && element == "a"
            && mode.as_deref() == Ok("picture-in-picture")
            && playing.as_deref() == Ok("true"),
        format!("{started:?}, element {element}, mode {mode:?}, playing {playing:?}"),
    );
    h.spin(300);
    r.check(
        "nothing is reported while it floats (the leave listener is quiet until the video leaves)",
        h.pip_changes(T1, false) == 0 && h.pip_changes(T1, true) == 0,
        format!("{} events seen, none a PipChanged", h.seen.len()),
    );

    // A second request puts it back, and the one-shot listener says so exactly once.
    let stopped = h.pip(T1, false);
    h.spin(500);
    let element = h.pip_element(T1);
    let mode = h.eval(T1, "document.getElementById('a').webkitPresentationMode");
    let left = h.pip_changes(T1, false);
    r.check(
        "a second request stops it: `stopped`, nothing floats, the mode is inline, one PipChanged {false}",
        word(&stopped) == "stopped"
            && element == "-"
            && mode.as_deref() == Ok("inline")
            && left == 1,
        format!("{stopped:?}, element {element}, mode {mode:?}, left events {left}"),
    );
    // Start and stop again: one more event, not two (the listener of the first start is gone).
    let replayed = h.pip_replay(T1, "a");
    let again = h.pip(T1, false);
    let element_again = h.pip_element(T1);
    let stopped_again = h.pip(T1, false);
    h.spin(500);
    r.check(
        "start and stop again: the listener is one-shot, so each start has exactly one leave (2 in all)",
        replayed
            && word(&again) == "started"
            && element_again == "a"
            && word(&stopped_again) == "stopped"
            && h.pip_changes(T1, false) == 2,
        format!(
            "{again:?}, {element_again}, {stopped_again:?}, events {}",
            h.pip_changes(T1, false)
        ),
    );

    // The SPI is what lets it happen: the same request with the preference off is refused.
    h.open(T1, "/pip?v=a:320x180:p", false);
    let ready = h.pip_ready(T1);
    h.pip_preference(T1, false);
    let denied = h.pip(T1, false);
    let element = h.pip_element(T1);
    r.check(
        "control: with the preference off WebKit refuses the request (`denied`) and nothing floats",
        ready && word(&denied) == "denied" && element == "-",
        format!("{denied:?}, element {element}"),
    );
}

fn pip_gesture_question(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    // THE GESTURE QUESTION, asked of a real WKWebView: with no gesture on the page at all, does a
    // `requestPictureInPicture()` that comes from the isolated world (a native `evaluateJavaScript`
    // or `callAsyncJavaScript`) start picture in picture, when the same call from the page's own
    // world is refused? Answer on macOS 27.2: yes, both. WebKit treats the native evaluate as
    // user-initiated (`_evaluateJavaScriptWithoutUserGesture:` exists for the opposite), so the
    // request needs no other gesture, and `float_on_leave` relies on exactly that.
    let cases: [(&str, &str); 3] = [
        (
            "control: the page itself, no gesture",
            "/pip?v=a:320x180:p&mainpip=1",
        ),
        (
            "evaluateJavaScript in the isolated world",
            "/pip?v=a:320x180:p",
        ),
        (
            "callAsyncJavaScript in the isolated world (the request)",
            "/pip?v=a:320x180:p",
        ),
    ];
    for (name, path) in cases {
        let Some(mut h) = H::new(mtm, port, r) else {
            return;
        };
        h.open(T1, path, false);
        let ready = h.pip_ready(T1);
        let (result, want) = if name.starts_with("control") {
            h.spin(1500);
            (
                h.eval(T1, "String(document.body.getAttribute('data-main-pip'))")
                    .unwrap_or_default(),
                "NotAllowedError",
            )
        } else if name.starts_with("evaluateJavaScript") {
            let _ = h.eval(
                T1,
                "(function () { const v = document.getElementsByTagName('video')[0]; \
                 v.requestPictureInPicture().then(\
                   () => document.body.setAttribute('data-iso', 'ok'), \
                   (e) => document.body.setAttribute('data-iso', e.name)); return 'called'; })()",
            );
            h.spin(1500);
            (
                h.eval(T1, "String(document.body.getAttribute('data-iso'))")
                    .unwrap_or_default(),
                "ok",
            )
        } else {
            (word(&h.pip(T1, false)), "started")
        };
        let floating = h.pip_element(T1);
        let should_float = if want == "NotAllowedError" { "-" } else { "a" };
        r.check(
            &format!("gesture question, {name}"),
            ready && result == want && floating == should_float,
            format!("page answered {result:?} (wanted {want:?}), floating {floating}"),
        );
    }
}

fn pip_chooses_the_largest_playing_video(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // (what the fixture holds, the answer, the video that floats). `p` plays, `x` is paused, `d`
    // plays with disablePictureInPicture, `n` has no source and no frame.
    let table: [(&str, &str, &str, &str); 20] = [
        ("one playing", "/pip?v=a:320x180:p", "started", "a"),
        (
            "the larger of two",
            "/pip?v=small:120x80:p,big:320x180:p",
            "started",
            "big",
        ),
        (
            "the larger, first in the page",
            "/pip?v=big:320x180:p,small:120x80:p",
            "started",
            "big",
        ),
        (
            "the larger is paused: the smaller",
            "/pip?v=big:320x180:x,small:120x80:p",
            "started",
            "small",
        ),
        (
            "both paused: nothing to float",
            "/pip?v=a:320x180:x,b:120x80:x",
            "none",
            "-",
        ),
        ("no video in the page", "/pip", "none", "-"),
        (
            "the larger has disablePictureInPicture: the smaller",
            "/pip?v=big:320x180:d,small:120x80:p",
            "started",
            "small",
        ),
        (
            "the larger has no frame yet: the smaller",
            "/pip?v=big:320x180:n,small:120x80:p",
            "started",
            "small",
        ),
        (
            "a tie goes to the first in document order",
            "/pip?v=first:200x100:p,second:200x100:p",
            "started",
            "first",
        ),
        (
            "a tie, the other way round",
            "/pip?v=second:200x100:p,first:200x100:p",
            "started",
            "second",
        ),
        (
            "by area: 200 x 101 beats 200 x 100",
            "/pip?v=a:200x100:p,b:200x101:p",
            "started",
            "b",
        ),
        (
            "by area, not by width: 100 x 300 beats 250 x 100",
            "/pip?v=wide:250x100:p,tall:100x300:p",
            "started",
            "tall",
        ),
        (
            "only a video that may not float",
            "/pip?v=a:320x180:d",
            "none",
            "-",
        ),
        (
            "a playing video with display:none alone: no box, nothing to float",
            "/pip?v=a:320x180:h",
            "none",
            "-",
        ),
        (
            "display:none beside a visible one: the visible one",
            "/pip?v=a:320x180:h,b:120x80:p",
            "started",
            "b",
        ),
        (
            "a playing video of 0 x 0 alone",
            "/pip?v=a:320x180:z",
            "none",
            "-",
        ),
        (
            "a playing video of width 0 alone",
            "/pip?v=a:320x180:zw",
            "none",
            "-",
        ),
        (
            "a playing video of height 0 alone",
            "/pip?v=a:320x180:zh",
            "none",
            "-",
        ),
        (
            "zero width beside a smaller visible one: the visible one",
            "/pip?v=a:320x180:zw,b:120x80:p",
            "started",
            "b",
        ),
        (
            "visibility:hidden still has a box, and is still a candidate",
            "/pip?v=a:320x180:v",
            "started",
            "a",
        ),
    ];
    for (name, path, want_word, want_element) in table {
        h.open(T1, path, false);
        let ready = h.pip_ready(T1);
        let began = Instant::now();
        let answer = h.pip(T1, false);
        let took = began.elapsed();
        let element = h.pip_element(T1);
        r.check(
            &format!("chooses: {name}"),
            ready
                && word(&answer) == want_word
                && element == want_element
                // An answer, not the 5 s timeout of a request that never settles (a video with no
                // box used to be chosen, and the page's request hung).
                && took < Duration::from_secs(2),
            format!(
                "{answer:?}, floating {element} (wanted {want_word}, {want_element}) in {} ms",
                took.as_millis()
            ),
        );
        h.spin(150);
    }
}

fn pip_second_request_stops_and_only_start_never_stops(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/pip?v=a:320x180:p", false);
    let ready = h.pip_ready(T1);
    // Start; then `only_start` (what float_on_leave sends) on a page that floats already: nothing is
    // stopped, whatever the word.
    let first = h.pip(T1, false);
    let before = h.pip_element(T1);
    let only = h.pip(T1, true);
    h.spin(300);
    let after = h.pip_element(T1);
    r.check(
        "only_start on a page that floats already stops nothing: the video is still the floating one",
        ready
            && word(&first) == "started"
            && before == "a"
            && word(&only) == "started"
            && after == "a"
            && h.pip_changes(T1, false) == 0,
        format!("{first:?} {before} / {only:?} {after}, leaves {}", h.pip_changes(T1, false)),
    );
    // The same page, an ordinary request: it stops.
    let stopped = h.pip(T1, false);
    h.spin(300);
    let gone = h.pip_element(T1);
    r.check(
        "control: an ordinary request on it stops it",
        word(&stopped) == "stopped" && gone == "-",
        format!("{stopped:?} {gone}"),
    );
    // only_start with nothing floating starts one.
    let replayed = h.pip_replay(T1, "a");
    let begun = h.pip(T1, true);
    let element = h.pip_element(T1);
    r.check(
        "only_start with nothing floating starts the largest playing video",
        replayed && word(&begun) == "started" && element == "a",
        format!("replayed {replayed}, {begun:?} {element}"),
    );
    let _ = h.pip(T1, false);
    h.spin(300);
    h.seen.clear();
    let _ = h.pip_replay(T1, "a");

    // A video the page floated by itself (here: the isolated world's own call, which is accepted
    // without a gesture) has no listener of ours; only_start adopts it (answers `started` and
    // watches it) so the sleeper can be told, and never stops it.
    let _ = h.eval(
        T1,
        "document.getElementById('a').requestPictureInPicture().then(() => 'ok')",
    );
    h.spin(1200);
    let floating = h.pip_element(T1);
    let adopted = h.pip(T1, true);
    let still = h.pip_element(T1);
    let _ = h.eval(T1, "document.exitPictureInPicture().then(() => 'ok')");
    h.spin(800);
    let left = h.pip_changes(T1, false);
    r.check(
        "only_start on a video that floats without us: `started`, not stopped, and its leaving is reported",
        floating == "a" && word(&adopted) == "started" && still == "a" && (1..=2).contains(&left),
        format!("floating {floating}, {adopted:?}, still {still}, leave events {left}"),
    );
}

fn pip_script_leaves_nothing_behind(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let isolated = "JSON.stringify([Object.getOwnPropertyNames(globalThis).sort().join(','), \
         document.getElementsByTagName('*').length, document.documentElement.outerHTML.length, \
         document.styleSheets.length, document.adoptedStyleSheets.length])";
    let page = "JSON.stringify([Object.getOwnPropertyNames(window).sort().join(','), \
         document.getElementsByTagName('*').length, document.documentElement.outerHTML.length, \
         document.styleSheets.length, typeof (window.webkit && window.webkit.messageHandlers && \
         window.webkit.messageHandlers.emblemPip)])";
    for (name, path, words) in [
        ("a page with no video", "/pip", vec!["none"]),
        (
            "a page with a video: start, stop",
            "/pip?v=a:320x180:p",
            vec!["started", "stopped"],
        ),
    ] {
        h.open(T1, path, false);
        let ready = h.pip_ready(T1);
        // The fixture's own timer rewrites nothing in the DOM, so before and after can be compared.
        let iso_before = h.eval(T1, isolated);
        let page_before = h.page_eval(T1, page);
        let mut said = Vec::new();
        for _ in &words {
            said.push(word(&h.pip(T1, false)));
        }
        h.spin(400);
        let iso_after = h.eval(T1, isolated);
        let page_after = h.page_eval(T1, page);
        r.check(
            &format!("leaves nothing behind ({name}): no global, element, style or handler, in either world"),
            ready
                && said == words
                && iso_before.is_ok()
                && iso_before == iso_after
                && page_before.is_some()
                && page_before == page_after,
            format!("said {said:?}; isolated {iso_before:?} / {iso_after:?}; page {page_before:?} / {page_after:?}"),
        );
    }
    // Nothing is installed in a page that is not being asked: a page never asked has no leave
    // listener to hear from (nothing to report whatever happens in it).
    h.open(T1, "/pip?v=a:320x180:p", false);
    let ready = h.pip_ready(T1);
    h.seen.clear();
    let _ = h.eval(
        T1,
        "document.getElementById('a').requestPictureInPicture().then(() => 'ok')",
    );
    h.spin(1000);
    let _ = h.eval(T1, "document.exitPictureInPicture().then(() => 'ok')");
    h.spin(600);
    r.check(
        "a page nobody asked has no listener: a video that floats and leaves without our request reports nothing",
        ready && h.pip_changes(T1, false) == 0 && h.pip_changes(T1, true) == 0,
        format!("{} events seen, none a PipChanged", h.seen.len()),
    );
}

fn pip_is_bounded_and_ignores_a_hostile_page(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // Thousands of <video>s in front of the one that plays: only the first 200 are looked at, so it is
    // not found (a stated limit), and the page is not walked whole. (A page of 100,000 `<video>`s
    // cannot be built on this WebKit: creating them is quadratic in WebKit itself, 10,000 take about two
    // seconds, 30,000 more than twenty, 100,000 did not finish in a minute. That cost is the page's
    // own; the request is measured once the page is idle, with the largest page that builds.)
    h.open(
        T1,
        "/pip?v=a:320x180:p&blank=10000&where=before&mode=js",
        false,
    );
    let ready = h.pip_ready(T1);
    let idle = h.settle(T1);
    let count = h.eval(T1, "String(document.getElementsByTagName('video').length)");
    let began = Instant::now();
    let answer = h.pip(T1, false);
    let took = began.elapsed();
    r.check(
        "10,001 videos, the playing one last: the answer is `none` (200 looked at) and comes fast",
        ready
            && idle
            && count.as_deref() == Ok("10001")
            && word(&answer) == "none"
            && took < Duration::from_millis(500),
        format!("{count:?}, {answer:?} in {} ms", took.as_millis()),
    );
    // The playing one first, and the rest after it: found at once.
    h.open(
        T1,
        "/pip?v=a:320x180:p&blank=10000&where=after&mode=js",
        false,
    );
    let ready = h.pip_ready(T1);
    let idle = h.settle(T1);
    let began = Instant::now();
    let answer = h.pip(T1, false);
    let took = began.elapsed();
    let element = h.pip_element(T1);
    r.check(
        "10,001 videos, the playing one first: it floats, and fast",
        ready
            && idle
            && word(&answer) == "started"
            && element == "a"
            && took < Duration::from_millis(500),
        format!("{answer:?}, {element} in {} ms", took.as_millis()),
    );
    // The cap is exactly 200: the 200th video (index 199) is looked at, the 201st is not.
    for (blank, want, what) in [(199, "started", "the 200th"), (200, "none", "the 201st")] {
        h.open(
            T1,
            &format!("/pip?v=a:320x180:p&blank={blank}&where=before"),
            false,
        );
        let ready = h.pip_ready(T1);
        let answer = h.pip(T1, false);
        r.check(
            &format!("the cap is 200 videos: the playing one is {what} in the page"),
            ready && word(&answer) == want,
            format!("{answer:?} (wanted {want})"),
        );
    }

    // A page whose own scripts lie about everything the choice reads, and about floating itself.
    h.open(T1, "/pip?v=a:320x180:p&hostile=1", false);
    let ready = h.pip_ready(T1);
    let lies = h.page_eval(
        T1,
        "JSON.stringify([document.getElementById('a').paused, document.getElementById('a').videoWidth, \
         document.pictureInPictureElement === document.body])",
    );
    let started = h.pip(T1, false);
    let element = h.pip_element(T1);
    let page_view = h.page_eval(
        T1,
        "String(document.pictureInPictureElement === document.body)",
    );
    let stopped = h.pip(T1, false);
    h.spin(300);
    let gone = h.pip_element(T1);
    r.check(
        "hostile page: the page's own getters and overrides are not what the request sees (it floats the real video, and stops it with the real call)",
        ready
            && lies.as_deref() == Some("[true,0,true]")
            && word(&started) == "started"
            && element == "a"
            && page_view.as_deref() == Some("true")
            && word(&stopped) == "stopped"
            && gone == "-",
        format!("the page says {lies:?}; {started:?}, {element}; page sees {page_view:?}; {stopped:?}, {gone}"),
    );
    // The page patches the PROTOTYPES (`Document`, `Element`, `EventTarget`, `Promise`, the media
    // elements) once its videos play: the isolated world has its own, so the request still floats the
    // real video and stops it with the real call.
    h.open(T1, "/pip?v=a:320x180:p&hostile=2", false);
    let ready = h.pip_ready(T1);
    h.spin(300);
    let patched = h.page_eval(
        T1,
        "JSON.stringify([document.getElementsByTagName('video').length, \
         Number.isNaN(document.getElementById('a').getBoundingClientRect().width), \
         document.getElementById('a').paused, document.pictureInPictureElement === document.body])",
    );
    let started = h.pip(T1, false);
    let element = h.pip_element(T1);
    let stopped = h.pip(T1, false);
    h.spin(300);
    let gone = h.pip_element(T1);
    r.check(
        "hostile prototypes: the page's Document, Element, EventTarget and Promise patches are not what the request sees",
        ready
            && patched.as_deref() == Some("[0,true,true,true]")
            && word(&started) == "started"
            && element == "a"
            && word(&stopped) == "stopped"
            && gone == "-",
        format!("the page says {patched:?}; {started:?}, {element}; {stopped:?}, {gone}"),
    );
    // And the other lie: paused videos that claim to be playing, with frames and sizes, are not chosen.
    h.open(T1, "/pip?v=a:320x180:x,b:120x80:x&hostile=1", false);
    let ready = h.pip_ready(T1);
    let claims = h.page_eval(
        T1,
        "JSON.stringify([document.getElementById('a').paused, document.getElementById('a').videoWidth])",
    );
    let answer = h.pip(T1, false);
    r.check(
        "hostile page: paused videos that say they play are not chosen",
        ready && claims.as_deref() == Some("[false,999]") && word(&answer) == "none",
        format!("the page says {claims:?}, {answer:?}"),
    );
}

fn page_cannot_post_to_pip_handler(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/pip?probe=1", false);
    let posted = h.eval(T1, "String(document.body.getAttribute('data-posted'))");
    let handlers = h.eval(T1, "String(document.body.getAttribute('data-handlers'))");
    h.spin(500);
    r.check(
        "the page's own scripts cannot see the handler, and a post throws: no event",
        posted.as_deref() == Ok("threw")
            && handlers.as_ref().is_ok_and(|s| s == "undefined")
            && h.pip_changes(T1, false) == 0
            && h.pip_changes(T1, true) == 0,
        format!("posted {posted:?}, handler {handlers:?}, seen {:?}", h.seen),
    );
    // Control: from the isolated world the same post goes through.
    let sent = h.eval(
        T1,
        "window.webkit.messageHandlers.emblemPip.postMessage({pip: false}); 'sent'",
    );
    let ev = h.wait(2000, |e| matches!(e, WebEvent::PipChanged { .. }));
    r.check(
        "control: the isolated world's post arrives as a PipChanged for that tab",
        sent.as_deref() == Ok("sent")
            && ev
                == Some(WebEvent::PipChanged {
                    tab: T1,
                    active: false,
                }),
        format!("{sent:?} {ev:?}"),
    );
}

fn pip_handler_checks_shape(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/pip", false);
    let post = |h: &mut H, body: &str| {
        h.eval(
            T1,
            &format!("window.webkit.messageHandlers.emblemPip.postMessage({body}); 'sent'"),
        )
    };
    // Everything that is not a boolean in a small dictionary: never an event, never a crash.
    let bad = [
        "{pip: 1}",
        "{pip: 0}",
        "{pip: 1.0}",
        "{pip: 2}",
        "{pip: -1}",
        "{pip: 0.5}",
        "{pip: 'false'}",
        "{pip: '\\uD83D'}",
        "{pip: '\\uDE00x'}",
        "{pip: 'x'.repeat(1000000)}",
        "{pip: null}",
        "{pip: [true]}",
        "{pip: {pip: true}}",
        "{other: true}",
        "{}",
        "'pip'",
        "5",
        "true",
        "[true]",
        "[{pip: true}]",
        "null",
        "{pip: true, a: 1}",
        "{pip: true, a: 1, b: 2, c: 3}",
        "{pip: true, a: 1, b: 2, c: 3, d: 4}",
        "Object.fromEntries(Array.from({length: 1000}, (_, i) => ['k' + i, true]))",
    ];
    let mut all_sent = true;
    for body in bad {
        let sent = post(&mut h, body);
        all_sent &= sent.as_deref() == Ok("sent");
    }
    h.spin(600);
    let stray = h.count(|e| matches!(e, WebEvent::PipChanged { .. }));
    r.check(
        "shapes that are not exactly {pip: boolean} (numbers 1 and 0, extra entries, strings, a lone surrogate, a megabyte): all posted, none becomes an event, none crashes",
        all_sent && stray == 0,
        format!("sent all {all_sent}, events {stray}"),
    );
    // The shapes that are: exactly one entry, `pip`, a real boolean (a JavaScript `true` or `false`).
    for (body, want) in [("{pip: false}", false), ("{pip: true}", true)] {
        h.seen.clear();
        let sent = post(&mut h, body);
        let ev = h.wait(2000, |e| matches!(e, WebEvent::PipChanged { .. }));
        r.check(
            &format!("{body} is taken"),
            sent.as_deref() == Ok("sent")
                && ev
                    == Some(WebEvent::PipChanged {
                        tab: T1,
                        active: want,
                    }),
            format!("{ev:?}"),
        );
    }
}

fn pip_is_allowed_on_normal_views_only(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/popup", false);
    r.check(
        "a normal view's preferences allow picture in picture",
        h.engine.picture_in_picture_allowed(T1) == Some(true),
        format!("{:?}", h.engine.picture_in_picture_allowed(T1)),
    );
    // A window the page opens is a normal view too: its preferences come from its opener's.
    let clicked = h.click(T1, 200.0, 500.0, NSEventModifierFlags::empty());
    let surface = h
        .opened(5000)
        .as_ref()
        .and_then(|e| match e {
            WebEvent::Opened { surface, .. } => *surface,
            _ => None,
        })
        .unwrap_or(SurfaceId(0));
    let adopted = h.apply(Effect::AdoptView { tab: T2, surface });
    r.check(
        "a window a page opened allows it as well",
        clicked && adopted.is_ok() && h.engine.picture_in_picture_allowed(T2) == Some(true),
        format!("{adopted:?}, {:?}", h.engine.picture_in_picture_allowed(T2)),
    );
    // A reading view has no video and a page with JavaScript off: it is not enabled, and the
    // request is refused for it (and for a tab with no view at all).
    let reader = open_reader(
        &mut h,
        T3,
        "<html><body><p>article</p><video id=\"v\"></video></body></html>",
    );
    let refused = h.apply(Effect::PictureInPicture {
        tab: T3,
        only_start: false,
        reply: ReplyId(900),
    });
    let none = h.apply(Effect::PictureInPicture {
        tab: TabId(9),
        only_start: false,
        reply: ReplyId(901),
    });
    r.check(
        "a reading view is not enabled, and a request for it (or for a tab with no view) is refused",
        reader.is_some()
            && h.engine.picture_in_picture_allowed(T3) != Some(true)
            && refused.is_err()
            && none.is_err()
            && h.engine.picture_in_picture_allowed(TabId(9)).is_none(),
        format!(
            "{:?}, {refused:?}, {none:?}",
            h.engine.picture_in_picture_allowed(T3)
        ),
    );
}

fn pip_starts_for_a_tab_that_was_just_left(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    // What `float_on_leave` asks of the web engine after a tab switch: the tab that was left (its
    // view hidden by the window, in the background) is asked to START. The request reaches the page
    // either just before or just after the window hides the view; both float.
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    for (name, hide_first) in [("asked, then hidden", false), ("hidden, then asked", true)] {
        h.open(T1, "/pip?v=a:320x180:p", false);
        let ready = h.pip_ready(T1);
        let Some(web) = h.web(T1) else {
            r.check("the tab has a view to hide", false, "h.web(T1) is None");
            return;
        };
        let answer = if hide_first {
            web.setHidden(true);
            h.spin(100);
            h.pip(T1, true)
        } else {
            h.next_reply += 1;
            let reply = ReplyId(h.next_reply);
            let sent = h.apply(Effect::PictureInPicture {
                tab: T1,
                only_start: true,
                reply,
            });
            web.setHidden(true);
            match (
                sent,
                h.wait(
                    8000,
                    |e| matches!(e, WebEvent::PipResult { reply: r, .. } if *r == reply),
                ),
            ) {
                (Ok(_), Some(WebEvent::PipResult { answer, .. })) => Ok(answer),
                _ => Err("no PipResult in 8 s".to_owned()),
            }
        };
        let element = h.pip_element(T1);
        let hidden = web.isHiddenOrHasHiddenAncestor();
        r.check(
            &format!("a tab that was just left floats its video ({name})"),
            ready && word(&answer) == "started" && element == "a" && hidden,
            format!("{answer:?}, floating {element}, view hidden {hidden}"),
        );
        // It keeps floating while its view stays hidden, and it keeps playing.
        h.spin(500);
        let playing = h.eval(T1, "String(!document.getElementById('a').paused)");
        let still = h.pip_element(T1);
        r.check(
            &format!("it goes on floating and playing with the view hidden ({name})"),
            still == "a" && playing.as_deref() == Ok("true"),
            format!("{still}, playing {playing:?}"),
        );
    }
}

/// A `Committed` seen for `tab` and not taken.
fn commits(h: &H, tab: TabId) -> usize {
    h.count(|e| matches!(e, WebEvent::Committed { tab: t, .. } if *t == tab))
}

/// Task 10 carry-over, R6 (Task 17, fix round 1; #80): the view's UI delegate answers a page's request
/// for the location "deny", once, and takes the camera and microphone request to the engine, through the two public
/// methods (`webView:requestMediaCapturePermissionForOrigin:...`, whose absence means WebKit's own
/// prompt; `webView:requestGeolocationPermissionForOrigin:...`, explicit: WebKit's macOS default is
/// already deny). It does not answer the three private selectors that ask the same (screen capture
/// and the two older location ones): without the delegate macOS's own picker asks for a screen and
/// WebKit denies a location, and a private selector is risk for no change. Each public method is called here as WebKit calls it (the
/// handlers read neither the origin nor the frame, so a plain object stands in). Not run live:
/// `getUserMedia` (in the bundle macOS asks its own camera question before WebKit asks the delegate,
/// see the module docs of `delegates`), `getDisplayMedia` (needs a gesture), `getCurrentPosition`
/// (in this test binary it never reaches the delegate).
fn media_and_location_are_denied_by_the_delegate(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{msg_send, sel};
    use objc2_foundation::NSInteger;
    use objc2_web_kit::{WKPermissionDecision, WKUIDelegate};
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let loaded = h.open(T1, "/permissions", false);
    let Some(web) = h.web(T1) else {
        r.check("the view is there", false, format!("{loaded:?}"));
        return;
    };
    // SAFETY: a property read of a live view on the main thread.
    let delegate: Option<Retained<ProtocolObject<dyn WKUIDelegate>>> = unsafe { web.UIDelegate() };
    let Some(delegate) = delegate else {
        r.check("the view has a UI delegate", false, String::new());
        return;
    };
    let stand_in = NSObject::new();
    let answer: Rc<RefCell<Vec<NSInteger>>> = Rc::new(RefCell::new(Vec::new()));
    let decision = {
        let answer = Rc::clone(&answer);
        RcBlock::new(move |d: WKPermissionDecision| wk::guard(|| answer.borrow_mut().push(d.0)))
    };
    // `None`: the delegate does not answer the selector (WebKit would then do its default).
    let asked = |selector, call: &dyn Fn()| -> Option<Vec<NSInteger>> {
        if !delegate.respondsToSelector(selector) {
            return None;
        }
        answer.borrow_mut().clear();
        call();
        Some(answer.borrow().clone())
    };
    let deny = WKPermissionDecision::Deny.0;
    // Camera and microphone (#80): the delegate answers the public method (so WebKit never shows
    // its own prompt), but the answer is the engine's (`DialogKind::Permission`: refused while
    // `flags.site_permissions` is off, else the person's), so it is not called here with a stand-in
    // origin. The hold-and-answer is `dialog::tests::a_capture_request_is_granted_only_by_allow`;
    // the decision is the engine's tests (`capture_*`).
    r.check(
        "camera / microphone: the delegate answers the public method",
        delegate.respondsToSelector(
            sel!(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:),
        ),
        String::new(),
    );
    let got = asked(
        sel!(webView:requestGeolocationPermissionForOrigin:initiatedByFrame:decisionHandler:),
        &|| {
            // SAFETY: as above; the block takes a `WKPermissionDecision`.
            let () = unsafe {
                msg_send![&*delegate, webView: &*web, requestGeolocationPermissionForOrigin: &*stand_in, initiatedByFrame: &*stand_in, decisionHandler: &*decision]
            };
        },
    );
    r.check(
        "location (public method): denied once",
        got.as_deref() == Some(&[deny][..]),
        format!("{got:?}"),
    );
    // The private selectors are left to WebKit's own macOS default: the system's picker for a
    // screen, deny for a location.
    let private = [
        sel!(_webView:requestDisplayCapturePermissionForOrigin:initiatedByFrame:withSystemAudio:decisionHandler:),
        sel!(_webView:requestGeolocationPermissionForOrigin:initiatedByFrame:decisionHandler:),
        sel!(_webView:requestGeolocationPermissionForFrame:decisionHandler:),
    ];
    let answered: Vec<bool> = private
        .iter()
        .map(|s| delegate.respondsToSelector(*s))
        .collect();
    r.check(
        "no private permission selector is answered",
        answered.iter().all(|a| !a),
        format!("{answered:?}"),
    );
}

/// Task 17 fix round 1 (m-6): `pip.leave` now also asks a tab whose video floats (to start only,
/// which answers `started` and watches the video again). However often it asks, the video has one
/// leave listener: when it leaves picture in picture, one `PipChanged {false}`, not one per request.
fn pip_requests_to_a_floating_video_add_one_leave_listener(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/pip?v=a:320x180:p", false);
    let ready = h.pip_ready(T1);
    let started = h.pip(T1, false);
    let again: Vec<String> = (0..3).map(|_| word(&h.pip(T1, true)).to_owned()).collect();
    h.seen.clear();
    let _ = h.eval(T1, "document.exitPictureInPicture().then(() => 'ok')");
    h.spin(1200);
    let leaves = h.pip_changes(T1, false);
    r.check(
        "three start-only requests to a floating video, then it leaves: one PipChanged {false}",
        ready && word(&started) == "started" && again == ["started"; 3] && leaves == 1,
        format!("{started:?} {again:?} leaves {leaves}"),
    );
}

/// Task 14 M-4 (Task 17): the WebKit behaviour the leave listener rests on, pinned. When a video that
/// floated leaves picture in picture, WebKit's own `leavepictureinpicture` event has `isTrusted`
/// false (so the listener cannot ask for a trusted one), and by the time it fires the video is no
/// longer `document.pictureInPictureElement` (it is `null`): that is how the listener tells a real
/// leave from one a page dispatched while the video still floats. Seen from the isolated world, where
/// the listener lives.
fn pip_a_real_leave_event_is_untrusted_and_the_video_is_out(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/pip?v=a:320x180:p", false);
    let ready = h.pip_ready(T1);
    let started = h.pip(T1, false);
    let listening = h.eval(
        T1,
        "(function () { var v = document.getElementById('a'); globalThis.__m4 = []; \
         v.addEventListener('leavepictureinpicture', function (e) { globalThis.__m4.push({ \
         trusted: e.isTrusted, video: document.pictureInPictureElement === v, \
         none: document.pictureInPictureElement === null }); }); return 'ok'; })()",
    );
    let stopped = h.pip(T1, false);
    h.spin(800);
    let seen = h.eval(T1, "JSON.stringify(globalThis.__m4 || null)");
    r.check(
        "a real leave event: isTrusted false, and the video is no longer the floating element",
        ready
            && word(&started) == "started"
            && listening.as_deref() == Ok("ok")
            && word(&stopped) == "stopped"
            && seen.as_deref() == Ok(r#"[{"trusted":false,"video":false,"none":true}]"#),
        format!("{started:?} {listening:?} {stopped:?} {seen:?}"),
    );
}

fn pip_native_state_follows_the_window(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    // What the web engine itself says floats (`WebEngine::pip_active`: `-[WKWebView
    // _isPictureInPictureActive]`, no script, no page event), in every way a video can float.
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/pip?v=a:320x180:p", false);
    let ready = h.pip_ready(T1);
    let before = h.engine.pip_active(T1);
    let started = h.pip(T1, false);
    let floating = h.engine.pip_active(T1);
    let stopped = h.pip(T1, false);
    h.spin(500);
    let after = h.engine.pip_active(T1);
    r.check(
        "native: not floating, then floating after our request, then not after the stop",
        ready
            && before == Some(false)
            && word(&started) == "started"
            && floating == Some(true)
            && word(&stopped) == "stopped"
            && after == Some(false),
        format!("{before:?} {started:?} {floating:?} {stopped:?} {after:?}"),
    );
    // A video the page floated by its own control (here: the isolated world's native call, with no
    // request of ours and so no listener): it floats as far as the web engine is concerned.
    let _ = h.pip_replay(T1, "a");
    h.seen.clear();
    let _ = h.eval(
        T1,
        "document.getElementById('a').requestPictureInPicture().then(() => 'ok')",
    );
    h.spin(1200);
    let page_floated = h.engine.pip_active(T1);
    let element = h.pip_element(T1);
    let _ = h.eval(T1, "document.exitPictureInPicture().then(() => 'ok')");
    h.spin(800);
    r.check(
        "native: a video floated with no request of ours (the page's own control) floats, and no event said so",
        page_floated == Some(true)
            && element == "a"
            && h.engine.pip_active(T1) == Some(false)
            && h.pip_changes(T1, true) == 0
            && h.pip_changes(T1, false) == 0,
        format!("{page_floated:?} {element}, events {:?}", h.seen.len()),
    );
    // Floating with the view hidden (the tab was left): still floating.
    h.open(T1, "/pip?v=a:320x180:p", false);
    let _ = h.pip_ready(T1);
    let _ = h.pip(T1, true);
    if let Some(web) = h.web(T1) {
        web.setHidden(true);
    }
    h.spin(500);
    let hidden = h.engine.pip_active(T1);
    r.check(
        "native: a tab that was left (its view hidden) goes on floating",
        hidden == Some(true),
        format!("{hidden:?}"),
    );
    // No view, a reading view, a tab that was never made: nothing to say.
    let none = h.engine.pip_active(TabId(7));
    let reader = open_reader(&mut h, T2, "<html><body><p>article</p></body></html>");
    let reading = h.engine.pip_active(T2);
    r.check(
        "native: no answer for a tab with no view or for a reading view",
        none.is_none() && reader.is_some() && reading.is_none(),
        format!("{none:?} {reading:?}"),
    );
}

fn pip_a_page_that_swallows_the_leave_event_is_seen_by_the_native_check(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    // The page stops the event in the capture phase on `window`, before our listener on the video can
    // run. Control first: a cooperative page reports the leave once.
    h.open(T1, "/pip?v=a:320x180:p", false);
    let ready = h.pip_ready(T1);
    let _ = h.pip(T1, false);
    let _ = h.eval(T1, "document.exitPictureInPicture().then(() => 'ok')");
    h.spin(800);
    r.check(
        "control: a cooperative page's leave is reported once",
        ready && h.pip_changes(T1, false) == 1,
        format!("{}", h.pip_changes(T1, false)),
    );
    h.seen.clear();
    h.open(T1, "/pip?v=a:320x180:p&stopprop=1", false);
    let ready = h.pip_ready(T1);
    let started = h.pip(T1, false);
    let floating = h.engine.pip_active(T1);
    let _ = h.eval(T1, "document.exitPictureInPicture().then(() => 'ok')");
    h.spin(1000);
    let reported = h.pip_changes(T1, false);
    let element = h.pip_element(T1);
    let after = h.engine.pip_active(T1);
    r.check(
        "a page that swallows the leave event: nothing is reported (the engine's flag would stay on), but the web engine says it is gone",
        ready
            && word(&started) == "started"
            && floating == Some(true)
            && reported == 0
            && element == "-"
            && after == Some(false),
        format!("{started:?}, {floating:?}, reported {reported}, element {element}, after {after:?}"),
    );
}

fn pip_a_forged_leave_event_is_ignored_and_the_native_check_still_says_floating(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/pip?v=a:320x180:p&forge=1", false);
    let ready = h.pip_ready(T1);
    let started = h.pip(T1, false);
    let forged = h.page_eval(T1, "window.__forge()");
    h.spin(800);
    let element = h.pip_element(T1);
    let native = h.engine.pip_active(T1);
    r.check(
        "a leave event the page dispatches (untrusted) is ignored: nothing reported, the video still floats",
        ready
            && word(&started) == "started"
            && forged.as_deref() == Some("forged")
            && h.pip_changes(T1, false) == 0
            && element == "a"
            && native == Some(true),
        format!("{started:?}, {forged:?}, reported {}, element {element}, native {native:?}", h.pip_changes(T1, false)),
    );
    // The forged event did not use the listener up: the real leave is still reported, once.
    let stopped = h.pip(T1, false);
    h.spin(800);
    r.check(
        "the listener was not consumed by the forgery: the real leave is reported exactly once",
        word(&stopped) == "stopped"
            && h.pip_changes(T1, false) == 1
            && h.engine.pip_active(T1) == Some(false),
        format!("{stopped:?}, reported {}", h.pip_changes(T1, false)),
    );
}

fn pip_survives_a_navigation_that_is_not_a_commit(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    // The brief: the floating flag ends when the page COMMITS another page, not when a navigation is
    // asked for, and not by a same-document navigation. WebKit's `didCommitNavigation:` (our
    // `Committed`) is cross-document only; this is that, in a real view.
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/pip?v=a:320x180:p", false);
    let ready = h.pip_ready(T1);
    let started = h.pip(T1, false);
    h.seen.clear();
    // A `#fragment` of the page itself (an address typed for the current page).
    let hash = h.url("/pip?v=a:320x180:p#frag");
    let sent = h.apply(Effect::Navigate { tab: T1, url: hash });
    let finished = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    h.spin(300);
    let element = h.pip_element(T1);
    r.check(
        "a #fragment navigation of the same page: the load ends, there is no Committed, the video floats on",
        ready
            && word(&started) == "started"
            && sent.is_ok()
            && finished.is_some()
            && commits(&h, T1) == 0
            && element == "a"
            && h.engine.pip_active(T1) == Some(true),
        format!("{sent:?} {finished:?} commits {} element {element}", commits(&h, T1)),
    );
    // pushState (the page's own same-document navigation).
    let pushed = h.page_eval(
        T1,
        "history.pushState({}, '', '/pip?pushed=1'); location.pathname + location.search",
    );
    h.spin(300);
    r.check(
        "pushState: no Committed, the video floats on",
        pushed.as_deref() == Some("/pip?pushed=1")
            && commits(&h, T1) == 0
            && h.pip_element(T1) == "a"
            && h.engine.pip_active(T1) == Some(true),
        format!("{pushed:?} commits {}", commits(&h, T1)),
    );
    // A navigation that is asked for and never commits: nothing listens at port 1.
    let refused = h.url_at(1, "/");
    let sent = h.apply(Effect::Navigate {
        tab: T1,
        url: refused,
    });
    let ended = h.wait(8000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    h.spin(300);
    r.check(
        "a navigation to an address that refuses the connection: the load ends, no Committed, the old page and its video stay",
        sent.is_ok()
            && ended.is_some()
            && commits(&h, T1) == 0
            && h.pip_element(T1) == "a"
            && h.engine.pip_active(T1) == Some(true),
        format!("{sent:?} {ended:?} commits {}", commits(&h, T1)),
    );
    // A real navigation to another page: it commits, and the video is gone.
    let other = h.url("/plain-page");
    let _ = h.apply(Effect::Navigate {
        tab: T1,
        url: other,
    });
    let committed = h.wait(
        8000,
        |e| matches!(e, WebEvent::Committed { tab, .. } if *tab == T1),
    );
    let _ = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    h.spin(300);
    // The floating window goes with the old document a moment after the commit (the presentation
    // closes asynchronously: about 150 to 450 ms here).
    let closed = h.until(5000, |h| h.engine.pip_active(T1) == Some(false));
    r.check(
        "a navigation to another page commits (Committed), and nothing floats any more",
        committed.is_some() && h.pip_element(T1) == "-" && closed,
        format!(
            "{committed:?} {} native {:?}",
            h.pip_element(T1),
            h.engine.pip_active(T1)
        ),
    );
}

fn pip_ignores_boxes_that_are_not_positive_and_finite(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    // `getBoundingClientRect` cannot answer NaN or a negative size natively, and a page's patch of it
    // does not reach the isolated world, so the isolated world's own copy is patched here (its
    // prototypes live as long as the document): the request must skip such a video, not choose it.
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let cases = [
        ("NaN", "({ width: NaN, height: NaN })"),
        ("Infinity", "({ width: Infinity, height: 10 })"),
        ("negative", "({ width: -3, height: -3 })"),
        ("zero", "({ width: 0, height: 50 })"),
        ("undefined", "({})"),
    ];
    for (name, rect) in cases {
        h.open(T1, "/pip?v=a:320x180:p", false);
        let ready = h.pip_ready(T1);
        let patched = h.eval(
            T1,
            &format!(
                "Element.prototype.getBoundingClientRect = function () {{ return {rect}; }}; 'patched'"
            ),
        );
        let began = Instant::now();
        let answer = h.pip(T1, false);
        let took = began.elapsed();
        r.check(
            &format!("a box of {name} is not a candidate: `none`, and no timeout"),
            ready
                && patched.as_deref() == Ok("patched")
                && word(&answer) == "none"
                && took < Duration::from_secs(2)
                && h.pip_element(T1) == "-",
            format!("{answer:?} in {} ms", took.as_millis()),
        );
    }
}

// ---- page tools (P3e) -----------------------------------------------------------------------

/// A page that plays a 440 Hz tone it makes itself (a WAV in a blob, muted so it may start without
/// a gesture), looping; its title says whether `play()` started.
const TONE_HTML: &str = r#"<!doctype html><html><head><title>tone</title></head><body>
<audio id="a" loop muted></audio>
<script>
const rate = 8000, n = rate * 2;
const buf = new ArrayBuffer(44 + n * 2), v = new DataView(buf);
const str = (o, s) => { for (let i = 0; i < s.length; i++) v.setUint8(o + i, s.charCodeAt(i)); };
str(0, 'RIFF'); v.setUint32(4, 36 + n * 2, true); str(8, 'WAVE'); str(12, 'fmt ');
v.setUint32(16, 16, true); v.setUint16(20, 1, true); v.setUint16(22, 1, true);
v.setUint32(24, rate, true); v.setUint32(28, rate * 2, true); v.setUint16(32, 2, true);
v.setUint16(34, 16, true); str(36, 'data'); v.setUint32(40, n * 2, true);
for (let i = 0; i < n; i++) v.setInt16(44 + i * 2, Math.round(8000 * Math.sin(2 * Math.PI * 440 * i / rate)), true);
const a = document.getElementById('a');
a.src = URL.createObjectURL(new Blob([buf], { type: 'audio/wav' }));
a.muted = true;
a.play().then(() => { document.title = 'playing'; }, (e) => { document.title = 'refused ' + e.name; });
</script></body></html>"#;

/// What the web engine said to a save: the effect's own answer, then the `PageSaved` value.
type Saved = (
    Result<Option<SurfaceId>, String>,
    Option<Result<u64, String>>,
);

/// Saves `tab`'s page as `kind` to `path` and waits for the answer.
fn save(
    h: &mut H,
    tab: TabId,
    kind: emblem_engine::SaveKind,
    path: &std::path::Path,
    reply: u64,
) -> Saved {
    let applied = h.apply(Effect::SavePage {
        tab,
        kind,
        path: path.to_string_lossy().into_owned(),
        reply: ReplyId(reply),
    });
    let done = h
        .wait(
            15000,
            |e| matches!(e, WebEvent::PageSaved { reply: r, .. } if *r == ReplyId(reply)),
        )
        .and_then(|e| match e {
            WebEvent::PageSaved { value, .. } => Some(value),
            _ => None,
        });
    (applied, done)
}

fn save_page_writes_a_pdf_and_a_web_archive(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/saved-page", false);
    let pdf = h.dir.join("Saved Page.pdf");
    let (applied, done) = save(&mut h, T1, emblem_engine::SaveKind::Pdf, &pdf, 1);
    let bytes = std::fs::read(&pdf).unwrap_or_default();
    r.check(
        "a PDF of a loopback page starts with %PDF and has the size answered",
        applied == Ok(None)
            && bytes.starts_with(b"%PDF")
            && done == Some(Ok(u64::try_from(bytes.len()).unwrap_or(0))),
        format!("{applied:?} {done:?}, {} bytes", bytes.len()),
    );
    let archive = h.dir.join("Saved Page.webarchive");
    let (applied, done) = save(&mut h, T1, emblem_engine::SaveKind::WebArchive, &archive, 2);
    let bytes = std::fs::read(&archive).unwrap_or_default();
    r.check(
        "a web archive is a binary plist",
        applied == Ok(None)
            && bytes.starts_with(b"bplist00")
            && done == Some(Ok(u64::try_from(bytes.len()).unwrap_or(0))),
        format!("{applied:?} {done:?}, {} bytes", bytes.len()),
    );
    // A private tab saves too (the person chose the file); only that file is written.
    h.open(T2, "/private-saved", true);
    let private = h.dir.join("private.pdf");
    let (_, done) = save(&mut h, T2, emblem_engine::SaveKind::Pdf, &private, 3);
    r.check(
        "a private tab's page is saved where asked",
        matches!(done, Some(Ok(n)) if n > 0) && private.is_file(),
        format!("{done:?}"),
    );
    let left: Vec<String> = std::fs::read_dir(&h.dir)
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".tmp"))
                .collect()
        })
        .unwrap_or_default();
    r.check(
        "no temporary file is left",
        left.is_empty(),
        format!("{left:?}"),
    );
    // P3e F1 (PT-3): a save whose view goes to sleep before WebKit answers writes nothing and
    // says nothing (the engine failed its wait when the view went).
    let t4 = TabId(4);
    h.open(t4, "/saved-page", false);
    let asleep = h.dir.join("asleep.pdf");
    let applied = h.apply(Effect::SavePage {
        tab: t4,
        kind: emblem_engine::SaveKind::Pdf,
        path: asleep.to_string_lossy().into_owned(),
        reply: ReplyId(5),
    });
    let slept = h.apply(Effect::DestroyView {
        tab: t4,
        snapshot: true,
    });
    h.spin(4000);
    let said = h.count(|e| matches!(e, WebEvent::PageSaved { reply, .. } if *reply == ReplyId(5)));
    r.check(
        "a save whose view went to sleep writes no file and sends no answer",
        applied == Ok(None) && slept == Ok(None) && !asleep.exists() && said == 0,
        format!(
            "{applied:?} {slept:?}, file {}, answers {said}",
            asleep.exists()
        ),
    );
    let none = h.apply(Effect::SavePage {
        tab: T3,
        kind: emblem_engine::SaveKind::Pdf,
        path: h.dir.join("x.pdf").to_string_lossy().into_owned(),
        reply: ReplyId(4),
    });
    r.check(
        "a tab with no view is refused",
        none.is_err(),
        format!("{none:?}"),
    );
}

fn save_page_refuses_a_link_a_folder_and_a_missing_folder(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/refused", false);
    let target = h.dir.join("target.txt");
    let link = h.dir.join("link.pdf");
    let made = std::fs::write(&target, b"keep")
        .and_then(|()| std::os::unix::fs::symlink(&target, &link))
        .and_then(|()| std::fs::create_dir(h.dir.join("folder.pdf")));
    r.check(
        "set up the link and the folder",
        made.is_ok(),
        format!("{made:?}"),
    );
    let (_, done) = save(&mut h, T1, emblem_engine::SaveKind::Pdf, &link, 1);
    let kept = std::fs::read(&target).unwrap_or_default();
    let dir = h.dir.to_string_lossy().into_owned();
    r.check(
        "a path through a link is refused, the target untouched, the reason without the path",
        matches!(&done, Some(Err(why)) if !why.contains(&dir))
            && kept == b"keep"
            && std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()),
        format!("{done:?}"),
    );
    let folder = h.dir.join("folder.pdf");
    let (_, done) = save(&mut h, T1, emblem_engine::SaveKind::Pdf, &folder, 2);
    r.check(
        "a folder in the way is refused and stays a folder",
        matches!(done, Some(Err(_))) && folder.is_dir(),
        format!("{done:?}"),
    );
    let missing = h.dir.join("gone").join("a.webarchive");
    let (_, done) = save(&mut h, T1, emblem_engine::SaveKind::WebArchive, &missing, 3);
    r.check(
        "a missing folder is refused and not made",
        done == Some(Err("the folder is not there".to_owned())) && !h.dir.join("gone").exists(),
        format!("{done:?}"),
    );
    let relative = h.apply(Effect::SavePage {
        tab: T1,
        kind: emblem_engine::SaveKind::Pdf,
        path: "relative.pdf".to_owned(),
        reply: ReplyId(4),
    });
    r.check(
        "a relative path is refused",
        relative.is_err(),
        format!("{relative:?}"),
    );
}

/// How many `LoadFinished` of `tab` come in `ms`.
fn finishes_in(h: &mut H, tab: TabId, ms: u64) -> usize {
    h.spin(ms);
    let n = h.count(|e| *e == WebEvent::LoadFinished { tab });
    h.seen.retain(|e| *e != WebEvent::LoadFinished { tab });
    n
}

fn stop_loading_ends_the_load_once(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/start", false);
    // Committed, then a body that never ends.
    h.seen.clear();
    let partial = h.url("/partial");
    let navigated = h.apply(Effect::Navigate {
        tab: T1,
        url: partial.clone(),
    });
    let committed = h.wait(
        5000,
        |e| matches!(e, WebEvent::Committed { url, .. } if *url == partial),
    );
    let before = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
    let stopped = h.apply(Effect::StopLoading { tab: T1 });
    let ends = finishes_in(&mut h, T1, 3000);
    r.check(
        "stopLoading after the commit of a page that never finishes sending: one LoadFinished",
        navigated == Ok(None)
            && committed.is_some()
            && before == 0
            && stopped == Ok(None)
            && ends == 1,
        format!(
            "committed {committed:?}, before {before}, ends {ends}, {:?}",
            h.seen
        ),
    );
    // Provisional: the server never answers.
    h.seen.clear();
    let hang = h.url("/hang");
    let _ = h.apply(Effect::Navigate { tab: T1, url: hang });
    h.spin(400);
    let before = h.count(|e| *e == WebEvent::LoadFinished { tab: T1 });
    let stopped = h.apply(Effect::StopLoading { tab: T1 });
    let ends = finishes_in(&mut h, T1, 3000);
    r.check(
        "stopLoading during a provisional load that gets no answer: one LoadFinished",
        before == 0 && stopped == Ok(None) && ends == 1,
        format!("before {before}, ends {ends}, {:?}", h.seen),
    );
    // At once, before WebKit started the navigation.
    h.seen.clear();
    let hang = h.url("/hang?again");
    let _ = h.apply(Effect::Navigate { tab: T1, url: hang });
    let probe = |h: &H| {
        // SAFETY: a property read of a live view on the main thread.
        h.web(T1).map(|w| unsafe { w.isLoading() })
    };
    println!("  probe: isLoading right after loadRequest {:?}", probe(&h));
    let stopped = h.apply(Effect::StopLoading { tab: T1 });
    println!("  probe: isLoading right after stopLoading {:?}", probe(&h));
    let ends = finishes_in(&mut h, T1, 3000);
    // Measured on macOS 27.2: WebKit reports nothing for a navigation stopped before it started
    // (no provisional start, no cancel), and `isLoading` stays YES. The delegate ends it itself
    // (`Delegate::stopped`: `Loads::cancelled_unstarted`, as for a policy cancel): exactly one.
    println!("  probe: LoadFinished after a stop before the start: {ends}");
    r.check(
        "stopLoading right after loadRequest: exactly one LoadFinished",
        stopped == Ok(None) && ends == 1,
        format!("ends {ends}, {:?}", h.seen),
    );
    // P3e F1 (PT-1): right after waking a sleeping tab (`RestoreView` loads through
    // `setInteractionState`, a navigation WebKit does not name), before WebKit starts it.
    // Measured on macOS 27.2: the stop does not cancel it; WebKit starts the restored load after
    // it, commits and finishes it, so its own `didFinish` is the one `LoadFinished` (the review's
    // "loading for ever" does not happen, and a delegate that ended it at the stop sent two).
    let _ = h.apply(Effect::Navigate {
        tab: T1,
        url: h.url("/restored"),
    });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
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
    let stopped = h.apply(Effect::StopLoading { tab: T1 });
    let ends = finishes_in(&mut h, T1, 3000);
    r.check(
        "stopLoading right after RestoreView: exactly one LoadFinished, no cover left",
        slept == Ok(None)
            && matches!(restored, Ok(Some(_)))
            && stopped == Ok(None)
            && ends == 1
            && !has_cover(&h, T1),
        format!("picture {pictured}, ends {ends}, {:?}", h.seen),
    );
    // Nothing loading: nothing.
    h.seen.clear();
    let stopped = h.apply(Effect::StopLoading { tab: T1 });
    let ends = finishes_in(&mut h, T1, 1500);
    r.check(
        "stopLoading on a view that is not loading sends nothing",
        stopped == Ok(None) && ends == 0,
        format!("ends {ends}, {:?}", h.seen),
    );
    let none = h.apply(Effect::StopLoading { tab: T3 });
    r.check(
        "a tab with no view is an error",
        none.is_err(),
        format!("{none:?}"),
    );
}

fn reload_from_origin_ends_its_load(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/origin", false);
    h.seen.clear();
    let reloaded = h.apply(Effect::ReloadFromOrigin { tab: T1 });
    let ends = finishes_in(&mut h, T1, 3000);
    let committed = h.count(|e| matches!(e, WebEvent::Committed { tab, .. } if *tab == T1));
    r.check(
        "a reload from origin loads the page again and ends in one LoadFinished",
        reloaded == Ok(None) && ends == 1 && committed == 1,
        format!("ends {ends}, committed {committed}, {:?}", h.seen),
    );
}

/// The tone page's state, read in the isolated world (the DOM is shared).
fn tone(h: &mut H) -> String {
    h.eval(
        T1,
        "(function () { var a = document.getElementById('a'); \
         return !a ? 'none' : (a.paused ? 'paused' : 'playing') + ' ' + document.title; })()",
    )
    .unwrap_or_else(|e| e)
}

fn pause_media_pauses_a_playing_tone(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/tone", false);
    let mut state = tone(&mut h);
    let until = Instant::now() + Duration::from_secs(5);
    while !state.starts_with("playing") && Instant::now() < until {
        h.spin(200);
        state = tone(&mut h);
    }
    r.check(
        "the tone plays (muted autoplay)",
        state == "playing playing",
        &state,
    );
    let paused = h.apply(Effect::PauseMedia { tab: T1 });
    let until = Instant::now() + Duration::from_secs(3);
    let mut after = tone(&mut h);
    while !after.starts_with("paused") && Instant::now() < until {
        h.spin(100);
        after = tone(&mut h);
    }
    r.check(
        "pauseAllMediaPlayback pauses it",
        paused == Ok(None) && after.starts_with("paused"),
        format!("{paused:?} {after}"),
    );
    let none = h.apply(Effect::PauseMedia { tab: T3 });
    r.check(
        "a tab with no view is an error",
        none.is_err(),
        format!("{none:?}"),
    );
}

fn print_runs_as_a_sheet_on_the_window(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/printed", false);
    let printed = h.apply(Effect::Print { tab: T1 });
    let window = h.window.clone();
    let up = h.until(5000, |_| window.attachedSheet().is_some());
    r.check(
        "the print panel is a sheet on the page's window",
        printed == Ok(None) && up,
        format!("{printed:?}"),
    );
    // P3e F1 (PT-2): a second ⌘P while the sheet is up is refused in words, never an exception.
    let sheet_before = h.window.attachedSheet();
    let again = h.apply(Effect::Print { tab: T1 });
    h.spin(300);
    let sheet_after = h.window.attachedSheet();
    r.check(
        "a second print while the sheet is up is refused and the sheet stays",
        again.is_err()
            && sheet_before.is_some()
            && sheet_before.as_deref().map(std::ptr::from_ref)
                == sheet_after.as_deref().map(std::ptr::from_ref),
        format!("{again:?}"),
    );
    if let Some(sheet) = h.window.attachedSheet() {
        // Cancel, as the person would: nothing is printed.
        h.window
            .endSheet_returnCode(&sheet, objc2_app_kit::NSModalResponseCancel);
    }
    let gone = h.until(3000, |_| window.attachedSheet().is_none());
    r.check("a cancel takes the sheet away", gone, "");
    // A view in no window has no sheet to show.
    let url = h.url("/unshown");
    let made = h.apply(Effect::CreateView {
        tab: T2,
        url: Some(url),
        private: false,
        share_store_with: None,
        store: StoreKey::World,
    });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    let refused = h.apply(Effect::Print { tab: T2 });
    r.check(
        "a page in no window is not printed",
        made.is_ok() && refused.is_err(),
        format!("{refused:?}"),
    );
}

/// `-[WKWebView _inspector]` of `tab`'s view, for the probe.
fn inspector_object(h: &H, tab: TabId) -> Option<Retained<objc2::runtime::AnyObject>> {
    let web = h.web(tab)?;
    if !objc2::runtime::NSObjectProtocol::respondsToSelector(&*web, objc2::sel!(_inspector)) {
        return None;
    }
    // SAFETY: the view answers the selector (checked above); no argument, an object or nil; main
    // thread.
    unsafe { objc2::msg_send![&web, _inspector] }
}

/// Does `object` answer `name`?
fn answers(object: &objc2::runtime::AnyObject, name: &str) -> bool {
    let Ok(c) = std::ffi::CString::new(name) else {
        return false;
    };
    let sel = objc2::runtime::Sel::register(&c);
    object.class().responds_to(sel)
}

/// `isVisible` of the inspector of `tab` (`None` without it).
fn inspector_visible(h: &H, tab: TabId) -> Option<bool> {
    let inspector = inspector_object(h, tab)?;
    if !answers(&inspector, "isVisible") {
        return None;
    }
    // SAFETY: the object answers the selector (checked above); no argument, a `BOOL`; main thread.
    let on: objc2::runtime::Bool = unsafe { objc2::msg_send![&inspector, isVisible] };
    Some(on.as_bool())
}

fn inspector_capability_matches_the_runtime(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    let runtime = <WKWebView as objc2::ClassType>::class().responds_to(objc2::sel!(_inspector));
    r.check(
        "Capabilities::inspector is WKWebView answering _inspector",
        h.engine.capabilities().inspector == runtime,
        format!(
            "caps {}, runtime {runtime}",
            h.engine.capabilities().inspector
        ),
    );
    h.open(T1, "/probe", false);
    let Some(inspector) = inspector_object(&h, T1) else {
        r.check("the live view has an inspector object", !runtime, "none");
        return;
    };
    let class = inspector.class();
    let names = [
        "isVisible",
        "show",
        "close",
        "showConsole",
        "toggleElementSelection",
        "detach",
        "attach",
        "isAttached",
        "isConnected",
        "isFront",
        "hide",
        "connect",
    ];
    let answered: Vec<String> = names
        .iter()
        .map(|n| format!("{n}={}", answers(&inspector, n)))
        .collect();
    let mut methods: Vec<String> = Vec::new();
    let mut at = Some(class);
    while let Some(c) = at {
        if c.name().to_bytes().starts_with(b"NSObject") {
            break;
        }
        for m in c.instance_methods().iter() {
            let name = m.name().name().to_string_lossy().into_owned();
            if name.contains("ttach") || name.contains("Visible") || name.contains("ock") {
                methods.push(format!("{}:{name}", c.name().to_string_lossy()));
            }
        }
        at = c.superclass();
    }
    println!(
        "  probe: class {}, {}",
        class.name().to_string_lossy(),
        answered.join(" ")
    );
    println!("  probe: methods {}", methods.join(" "));
    let all: Vec<String> = class
        .instance_methods()
        .iter()
        .map(|m| m.name().name().to_string_lossy().into_owned())
        .collect();
    println!("  probe: every _WKInspector method {}", all.join(" "));
    let prefs: Vec<String> = <objc2_web_kit::WKPreferences as objc2::ClassType>::class()
        .instance_methods()
        .iter()
        .map(|m| m.name().name().to_string_lossy().into_owned())
        .filter(|n| n.contains("nspector") || n.contains("ttach"))
        .collect();
    println!(
        "  probe: WKPreferences inspector methods {}",
        prefs.join(" ")
    );
    println!(
        "  probe: macOS {}",
        NSProcessInfo::processInfo().operatingSystemVersionString()
    );
    r.check(
        "the inspector object answers the four the menu needs",
        [
            "isVisible",
            "show",
            "close",
            "showConsole",
            "toggleElementSelection",
        ]
        .iter()
        .all(|n| answers(&inspector, n)),
        answered.join(" "),
    );
}

/// The class names of `view`'s subviews.
fn subview_classes(view: &NSView) -> Vec<String> {
    view.subviews()
        .iter()
        .map(|v| v.class().name().to_string_lossy().into_owned())
        .collect()
}

fn inspector_opens_for_one_view_and_never_for_a_private_one(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    if !h.engine.capabilities().inspector {
        r.check(
            "no inspector on this WebKit: nothing to open",
            true,
            "skipped",
        );
        return;
    }
    h.open(T1, "/inspected", false);
    h.open(T3, "/other", false);
    let web = h.web(T1);
    let extras_before = web
        .as_deref()
        .and_then(emblem_web_wk::spi::developer_extras_on);
    r.check(
        "developer extras are off at view creation",
        extras_before == Some(false),
        format!("{extras_before:?}"),
    );
    let app = NSApplication::sharedApplication(mtm);
    let frame_before = web.as_deref().map(|w| w.frame());
    let shown = h.apply(Effect::Inspect {
        tab: T1,
        panel: emblem_engine::InspectPanel::Inspector,
    });
    let visible = h.until(8000, |h| inspector_visible(h, T1) == Some(true));
    h.spin(1500);
    let extras = web
        .as_deref()
        .and_then(emblem_web_wk::spi::developer_extras_on);
    let other = h.web(T3);
    let other_extras = other
        .as_deref()
        .and_then(emblem_web_wk::spi::developer_extras_on);
    r.check(
        "the inspector shows, with developer extras on that view only",
        shown == Ok(None) && visible && extras == Some(true) && other_extras == Some(false),
        format!("{shown:?} visible {visible}, extras {extras:?}, other {other_extras:?}"),
    );
    // WebKit remembers whether the last inspector was docked, so dock this one by hand first
    // (`attach`), put it away, and open it again: the engine's own `detach` must undock it.
    if let Some(inspector) = inspector_object(&h, T1) {
        // SAFETY: the probe found `attach` on `_WKInspector` (no argument, no answer); main thread.
        unsafe {
            let () = objc2::msg_send![&inspector, attach];
        }
    }
    h.spin(2000);
    let attached = web.as_deref().map(|w| w.frame());
    let _ = h.apply(Effect::Inspect {
        tab: T1,
        panel: emblem_engine::InspectPanel::Inspector,
    });
    h.until(5000, |h| inspector_visible(h, T1) == Some(false));
    h.spin(500);
    let windows_before = app.windows().iter().filter(|w| w.isVisible()).count();
    let _ = h.apply(Effect::Inspect {
        tab: T1,
        panel: emblem_engine::InspectPanel::Inspector,
    });
    h.until(8000, |h| inspector_visible(h, T1) == Some(true));
    h.spin(2000);
    let windows_after = app.windows().iter().filter(|w| w.isVisible()).count();
    let window_classes: Vec<String> = app
        .windows()
        .iter()
        .filter(|w| w.isVisible())
        .map(|w| format!("{}:{}", w.class().name().to_string_lossy(), w.title()))
        .collect();
    let content = h.window.contentView();
    let docked = content.as_deref().map(subview_classes).unwrap_or_default();
    let frame_after = web.as_deref().map(|w| w.frame());
    println!(
        "  inspector: docked by hand {attached:?}; reopened: visible windows {windows_before} -> \
         {windows_after} {window_classes:?}; content subviews {docked:?}; page frame \
         {frame_before:?} -> {frame_after:?}"
    );
    r.check(
        "docked by hand, then reopened: in a window of its own, the page's slot untouched",
        attached != frame_before
            && windows_after > windows_before
            && !docked.iter().any(|c| c.starts_with("WKInspector"))
            && frame_before == frame_after,
        format!("attached {attached:?}, windows {windows_before} -> {windows_after}, subviews {docked:?}"),
    );
    // ⌥⌘I again puts it away.
    let closed = h.apply(Effect::Inspect {
        tab: T1,
        panel: emblem_engine::InspectPanel::Inspector,
    });
    let hidden = h.until(5000, |h| inspector_visible(h, T1) == Some(false));
    r.check(
        "again, it closes",
        closed == Ok(None) && hidden,
        format!("{closed:?}"),
    );
    // P3e F1 (PT-4): with it, developer extras go ("Inspect Element" leaves the page's menu).
    let extras_closed = h.until(3000, |h| {
        h.web(T1)
            .as_deref()
            .and_then(emblem_web_wk::spi::developer_extras_on)
            == Some(false)
    });
    r.check("closed: developer extras are off again", extras_closed, "");
    // Closed some other way (its own window's close, here the SPI's `close` straight): the
    // delegate's `_webView:willCloseLocalInspector:` turns them off too.
    let _ = h.apply(Effect::Inspect {
        tab: T1,
        panel: emblem_engine::InspectPanel::Inspector,
    });
    h.until(8000, |h| inspector_visible(h, T1) == Some(true));
    h.spin(500);
    if let Some(inspector) = inspector_object(&h, T1) {
        // SAFETY: the probe found `close` on `_WKInspector` (no argument, no answer); main thread.
        unsafe {
            let () = objc2::msg_send![&inspector, close];
        }
    }
    let hidden = h.until(5000, |h| inspector_visible(h, T1) == Some(false));
    let extras_other_close = h.until(3000, |h| {
        h.web(T1)
            .as_deref()
            .and_then(emblem_web_wk::spi::developer_extras_on)
            == Some(false)
    });
    r.check(
        "closed by its own close: developer extras are off again",
        hidden && extras_other_close,
        format!("hidden {hidden}"),
    );
    // The flag going off (`InspectorOff`): an open inspector closes and the extras go.
    let _ = h.apply(Effect::Inspect {
        tab: T1,
        panel: emblem_engine::InspectPanel::Inspector,
    });
    let up = h.until(8000, |h| inspector_visible(h, T1) == Some(true));
    h.spin(500);
    let off = h.apply(Effect::InspectorOff);
    let hidden = h.until(5000, |h| inspector_visible(h, T1) == Some(false));
    let extras_off = h
        .web(T1)
        .as_deref()
        .and_then(emblem_web_wk::spi::developer_extras_on);
    r.check(
        "InspectorOff closes the inspector and turns developer extras off",
        up && off == Ok(None) && hidden && extras_off == Some(false),
        format!("up {up}, {off:?}, hidden {hidden}, extras {extras_off:?}"),
    );
    // The console and the element picker open it too.
    let console = h.apply(Effect::Inspect {
        tab: T1,
        panel: emblem_engine::InspectPanel::Console,
    });
    let up = h.until(8000, |h| inspector_visible(h, T1) == Some(true));
    r.check(
        "the console opens it",
        console == Ok(None) && up,
        format!("{console:?}"),
    );
    let _ = h.apply(Effect::Inspect {
        tab: T1,
        panel: emblem_engine::InspectPanel::Inspector,
    });
    h.until(5000, |h| inspector_visible(h, T1) == Some(false));
    // A private tab is refused, and its view gets no developer extras.
    h.open(T2, "/private-inspected", true);
    let refused = h.apply(Effect::Inspect {
        tab: T2,
        panel: emblem_engine::InspectPanel::Inspector,
    });
    let private = h.web(T2);
    let private_extras = private
        .as_deref()
        .and_then(emblem_web_wk::spi::developer_extras_on);
    r.check(
        "a private tab is never inspected",
        refused.is_err() && private_extras == Some(false),
        format!("{refused:?} {private_extras:?}"),
    );
    // Closing the tab takes its inspector with it.
    let _ = h.apply(Effect::Inspect {
        tab: T1,
        panel: emblem_engine::InspectPanel::Inspector,
    });
    h.until(8000, |h| inspector_visible(h, T1) == Some(true));
    let with = app.windows().count();
    let _ = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    let gone = h.until(5000, |_| {
        app.windows().iter().filter(|w| w.isVisible()).count() < with
    });
    r.check(
        "closing the tab closes its inspector",
        gone,
        format!("{with} windows before"),
    );
}

// ---- the vault's page side (P4 Stream C) ---------------------------------------------------------

/// What every `/vault/…` page carries in its head (the page's own world): whether it can see the
/// forms handler (`data-handler`), whether posting to it worked (`data-posted`), whether it sees the
/// forms script's object a moment after load (`data-vault`) and `PublicKeyCredential` (`data-pkc`).
const VAULT_PROBE: &str = r#"<script>
(function () {
  var d = document.documentElement.dataset;
  var h = window.webkit && window.webkit.messageHandlers;
  d.handler = String(typeof (h && h.emblemVault));
  try { window.webkit.messageHandlers.emblemVault.postMessage({ kind: 'gone' }); d.posted = 'ok'; }
  catch (e) { d.posted = 'threw'; }
  d.pkc = String(typeof window.PublicKeyCredential);
  setTimeout(function () { d.vault = String(typeof window.__emblemVault); }, 300);
})();
</script>"#;

/// The sign-in form of the fixtures: a name, a password, "Sign in", at a known place.
const VAULT_FORM: &str = r#"<form id="f" action="/vault/after" style="position:absolute;left:40px;top:100px;margin:0">
<input id="u" name="username" type="text" autocomplete="username" style="display:block;width:240px;height:28px">
<input id="p" name="password" type="password" autocomplete="current-password" style="display:block;width:240px;height:28px">
<button id="b" type="submit">Sign in</button></form>"#;

/// The loopback pages of the vault tests (`/vault/<name>?…`):
/// - `signin`: the form; a submit goes to `/vault/<next>` 100 ms later (`next=ok` by default,
///   `refused`, or `stay` for none); with `auto=1` the page fills its own boxes and submits after
///   300 ms;
/// - `ok`: a page with no password box ("Signed in"); `refused`: the form again;
/// - `step1`: a first step (an email box and "Next"); `new`: a new-password form; `search`: a
///   search form; `chat`: a composer and a reply that streams 3,000 words, one a task (a message
///   channel: a timer of a page that does not show is slowed down to once a second), then writes
///   how long it took (`data-done`, ms);
/// - `react`: the form with React-style controlled boxes (the page tracks each box's value through
///   an own `value` property and updates its state only on an `input` event whose value differs),
///   its state echoed in `#echo`;
/// - `inplace`: the form, taken out of the page 50 ms after a submit (a sign-in done in place);
/// - `frame`: a cross-origin frame (`localhost`) holding `signin?auto=1&next=stay`.
fn vault_page(path: &str) -> String {
    let port = SERVER_PORT.load(std::sync::atomic::Ordering::Relaxed);
    let name = path
        .trim_start_matches("/vault/")
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let body = match name {
        "ok" | "okslow" => "<p id=\"w\">Signed in</p>".to_owned(),
        "signin" | "refused" | "inplace" => format!(
            "{VAULT_FORM}<script>\
             var q = new URLSearchParams(location.search), f = document.getElementById('f');\
             var next = q.get('next') || (location.pathname.indexOf('refused') >= 0 ? 'refused' : 'ok');\
             f.addEventListener('submit', function (e) {{ e.preventDefault();\
               if ({inplace}) {{ setTimeout(function () {{ f.remove(); }}, 50); return; }}\
               if (next !== 'stay') setTimeout(function () {{ location.href = '/vault/' + next; }}, 100); }});\
             if (q.get('auto')) setTimeout(function () {{\
               document.getElementById('u').value = 't4-user';\
               document.getElementById('p').value = 'Throwaway-Pass-1';\
               f.requestSubmit(); }}, 300);\
             </script>",
            inplace = name == "inplace"
        ),
        "nope" => format!(
            "{VAULT_FORM}<script>\
             var f = document.getElementById('f');\
             f.addEventListener('submit', function (e) {{ e.preventDefault(); }});\
             f.insertAdjacentHTML('beforeend', '<button id=\"inform\">Forgot password?</button>');\
             </script><div style=\"position:absolute;left:40px;top:260px\">\
             <p><a id=\"link\" href=\"/vault/ok\">Help</a> <a id=\"blink\" role=\"button\" href=\"/vault/ok\">Help</a>\
             <a id=\"slink\" role=\"button\" href=\"/vault/ok\" onclick=\"event.preventDefault()\">Sign in</a>\
             <a id=\"hash\" href=\"#more\">More</a> <a id=\"hashlost\" href=\"#/lost\">Forgot?</a></p>\
             <p><button id=\"lost\">Forgot password?</button> <button id=\"thai\">ลืมรหัสผ่าน</button>\
             <button id=\"other\">Continue with Google</button> <button id=\"close\" aria-label=\"Close\"></button>\
             <button id=\"cross\">×</button></p>\
             <p><button id=\"again\">Sign in</button> <button id=\"eye\">Show</button>\
             <button id=\"reset\">Reset password</button></p><p id=\"blank\">Wrong password</p></div>"
        ),
        "step1" => "<form id=\"f\" action=\"/vault/step2\" style=\"margin:40px\">\
             <label for=\"e\">Email</label><input id=\"e\" type=\"email\" name=\"email\" autocomplete=\"username\">\
             <button id=\"n\" type=\"submit\">Next</button></form>\
             <script>document.getElementById('f').addEventListener('submit', function (e) { e.preventDefault(); });</script>"
            .to_owned(),
        "new" => "<form id=\"f\" style=\"margin:40px\"><input id=\"u\" name=\"username\" type=\"text\" autocomplete=\"username\">\
             <input id=\"p\" type=\"password\" name=\"password\" autocomplete=\"new-password\">\
             <button type=\"submit\">Create account</button></form>"
            .to_owned(),
        "search" => "<form id=\"f\" role=\"search\" style=\"margin:40px\"><input id=\"q\" name=\"q\" type=\"search\">\
             <input id=\"t\" name=\"query\" type=\"text\"><button type=\"submit\">Search</button></form>"
            .to_owned(),
        "chat" => "<textarea id=\"c\" style=\"width:400px;height:60px\"></textarea><div id=\"out\"></div>\
             <script>(function () {\
               var out = document.getElementById('out'), n = 0, t0 = performance.now();\
               var ch = new MessageChannel();\
               document.getElementById('c').focus();\
               function tick() {\
                 var s = document.createElement('span'); s.textContent = 'word' + n + ' '; out.appendChild(s); n++;\
                 if (n < 3000) ch.port2.postMessage(0);\
                 else document.documentElement.dataset.done = String(Math.round(performance.now() - t0));\
               }\
               ch.port1.onmessage = tick;\
               ch.port2.postMessage(0);\
             })();</script>"
            .to_owned(),
        "react" => format!(
            "{VAULT_FORM}<p id=\"echo\">user= pass=0</p><script>(function () {{\
               var state = {{ u: '', p: '' }}, desc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');\
               function render() {{ document.getElementById('echo').textContent = 'user=' + state.u + ' pass=' + state.p.length; }}\
               ['u', 'p'].forEach(function (id) {{\
                 var el = document.getElementById(id), tracked = '';\
                 Object.defineProperty(el, 'value', {{ configurable: true,\
                   get: function () {{ return desc.get.call(this); }},\
                   set: function (v) {{ tracked = String(v); desc.set.call(this, v); }} }});\
                 el.addEventListener('input', function () {{ var now = desc.get.call(el);\
                   if (now !== tracked) {{ tracked = now; state[id] = now; render(); }} }});\
               }});\
               document.getElementById('f').addEventListener('submit', function (e) {{ e.preventDefault(); }});\
             }})();</script>"
        ),
        "frame" => format!(
            "<p>outer</p><iframe id=\"fr\" src=\"http://localhost:{port}/vault/signin?auto=1&next=stay\" \
             style=\"width:500px;height:300px\"></iframe>"
        ),
        "sameframe" => "<p>outer</p><iframe id=\"fr\" src=\"/vault/ok\" \
             style=\"width:500px;height:300px\"></iframe>"
            .to_owned(),
        _ => "<p>no such vault page</p>".to_owned(),
    };
    format!(
        "<!doctype html><html><head><title>vault {name}</title>{VAULT_PROBE}</head>\
         <body style=\"margin:0\">{body}</body></html>"
    )
}

/// A harness whose forms switch is `on`.
fn vault_harness(mtm: MainThreadMarker, port: u16, on: bool, r: &mut Report) -> Option<H> {
    let mut h = H::new(mtm, port, r)?;
    h.engine.set_forms_enabled(on);
    Some(h)
}

/// Runs `script` in the forms script's own world (`EmblemVault`) of `tab`'s main frame and waits
/// for its answer (a string; anything else is `Err`).
fn vault_eval(h: &mut H, tab: TabId, script: &str) -> Result<String, String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Err("not on the main thread".to_owned());
    };
    let Some(web) = h.web(tab) else {
        return Err("no view".to_owned());
    };
    let slot: Rc<RefCell<Option<Result<String, String>>>> = Rc::default();
    let put = Rc::clone(&slot);
    let done = RcBlock::new(
        move |result: *mut objc2::runtime::AnyObject, error: *mut NSError| {
            wk::guard(|| {
                // SAFETY: WebKit passes a valid error or nil, alive for the call.
                let value = match unsafe { error.as_ref() } {
                    Some(e) => Err(e.localizedDescription().to_string()),
                    // SAFETY: WebKit passes a valid object or nil, alive for the call.
                    None => match unsafe { result.as_ref() } {
                        None => Ok("null".to_owned()),
                        Some(r) => r
                            .downcast_ref::<NSString>()
                            .map(NSString::to_string)
                            .ok_or_else(|| "not a string".to_owned()),
                    },
                };
                *put.borrow_mut() = Some(value);
            })
        },
    );
    // SAFETY: a class method on the main thread with a live name.
    let world = unsafe {
        WKContentWorld::worldWithName(&NSString::from_str(emblem_web_wk::forms::WORLD), mtm)
    };
    // SAFETY: a live view, script, world and handler on the main thread; a nil frame is the main
    // frame; WebKit copies the handler and calls it once.
    unsafe {
        web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(script),
            None,
            &world,
            Some(&done),
        );
    }
    h.until(5000, |_| slot.borrow().is_some());
    slot.borrow_mut()
        .take()
        .unwrap_or_else(|| Err("no answer in 5 s".to_owned()))
}

/// A data attribute the page's own world wrote on `<html>`.
fn page_said(h: &mut H, tab: TabId, key: &str) -> String {
    h.eval(
        tab,
        &format!("String(document.documentElement.dataset.{key})"),
    )
    .unwrap_or_else(|e| format!("Err({e})"))
}

fn is_sign_in(e: &WebEvent) -> bool {
    matches!(
        e,
        WebEvent::SignInField { .. }
            | WebEvent::SignInFieldLeft { .. }
            | WebEvent::SignInSent { .. }
            | WebEvent::SignInName { .. }
            | WebEvent::SignInFormsGone { .. }
            | WebEvent::SignInRefused { .. }
            | WebEvent::SignInChecked { .. }
    )
}

/// Fills the sign-in form of `tab`'s page and submits it, from the `Emblem` world (as the page's
/// own script would: no keystroke, the owner's input source is not ours to use).
fn submit_sign_in(h: &mut H, tab: TabId) -> Result<String, String> {
    h.eval(
        tab,
        "document.getElementById('u').value = 't4-user';\
         document.getElementById('p').value = 'Throwaway-Pass-1';\
         document.getElementById('f').requestSubmit(); 'sent'",
    )
}

fn vault_site(h: &H, path: &str) -> Option<emblem_domain::vault::Site> {
    emblem_domain::vault::Site::of_url(&h.url(path))
}

fn forms_handler_is_not_in_the_page_world(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    h.open(T1, "/vault/signin?next=stay", false);
    h.spin(500);
    let (handler, posted, vault) = (
        page_said(&mut h, T1, "handler"),
        page_said(&mut h, T1, "posted"),
        page_said(&mut h, T1, "vault"),
    );
    r.check(
        "the page's world has no emblemVault handler, its post throws, and it cannot see __emblemVault",
        handler == "undefined" && posted == "threw" && vault == "undefined",
        format!("{handler} {posted} {vault}"),
    );
    let ours = vault_eval(
        &mut h,
        T1,
        "String(typeof window.webkit.messageHandlers.emblemVault) + ' ' + String(typeof window.__emblemVault)",
    );
    r.check(
        "the EmblemVault world has both (control)",
        ours.as_deref() == Ok("object object"),
        format!("{ours:?}"),
    );
    let emblem = h.eval(
        T1,
        "String(typeof (window.webkit.messageHandlers.emblemVault)) + ' ' + String(typeof window.__emblemVault)",
    );
    r.check(
        "the Emblem world (page.text, find, eval) has neither",
        emblem.as_deref() == Ok("undefined undefined"),
        format!("{emblem:?}"),
    );
    r.check(
        "the page's attempted post said nothing",
        h.count(is_sign_in) == 0,
        format!(
            "{:?}",
            h.seen.iter().filter(|e| is_sign_in(e)).collect::<Vec<_>>()
        ),
    );
}

/// Each fixture's verdict, as Search's `judge` gives it for the same box (Search's `{name, wide}`:
/// `name: true` is our `firstStep`, a password box our `password`, the name box beside it our
/// `username`; `null` is no offer). Table in the devlog.
fn forms_verdicts_match_search(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    let username = r#"{"field":"username","wide":true}"#;
    let password = r#"{"field":"password","wide":true}"#;
    let cases = [
        ("/vault/signin?next=stay", "u", username),
        ("/vault/signin?next=stay", "p", password),
        ("/vault/step1", "e", r#"{"field":"firstStep","wide":true}"#),
        ("/vault/new", "u", "null"),
        ("/vault/new", "p", "null"),
        ("/vault/search", "q", "null"),
        ("/vault/search", "t", "null"),
        ("/vault/chat", "c", "null"),
        ("/vault/react", "u", username),
        ("/vault/react", "p", password),
    ];
    let mut last = "";
    for (path, id, want) in cases {
        if path != last {
            h.open(T1, path, false);
            last = path;
        }
        let got = vault_eval(
            &mut h,
            T1,
            &format!(
                "JSON.stringify(window.__emblemVault.verdict(document.getElementById('{id}')))"
            ),
        );
        r.check(
            &format!("{path} #{id}: {want}"),
            got.as_deref() == Ok(want),
            format!("{got:?}"),
        );
    }
}

/// Runs `vault_fill` and waits for its `done`.
fn fill_and_wait(
    h: &mut H,
    tab: TabId,
    site: &emblem_domain::vault::Site,
    secret: Option<&emblem_primitives::Secret>,
) -> Result<Option<bool>, String> {
    let wrote: Rc<std::cell::Cell<Option<bool>>> = Rc::default();
    let put = Rc::clone(&wrote);
    let user = emblem_primitives::Username::new("t4-user").ok_or("no user")?;
    h.engine
        .vault_fill(
            tab,
            site,
            &user,
            secret,
            Box::new(move |ok| put.set(Some(ok))),
        )
        .map_err(|e| e.to_string())?;
    h.until(5000, |_| wrote.get().is_some());
    Ok(wrote.get())
}

fn forms_fill_writes_and_checks_the_origin(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    let secret = emblem_primitives::Secret::new("Throwaway-Pass-1".to_owned());
    h.open(T1, "/vault/react", false);
    let Some(site) = vault_site(&h, "/vault/react") else {
        r.check("the fixture's site", false, "none");
        return;
    };
    let wrote = fill_and_wait(&mut h, T1, &site, Some(&secret));
    let echo = h.eval(T1, "document.getElementById('echo').textContent");
    let boxes = h.eval(
        T1,
        "document.getElementById('u').value + ' ' + document.getElementById('p').value.length",
    );
    r.check(
        "fill on the React-style form writes both boxes and the page's state follows (input events)",
        wrote == Ok(Some(true))
            && echo.as_deref() == Ok("user=t4-user pass=16")
            && boxes.as_deref() == Ok("t4-user 16"),
        format!("{wrote:?} {echo:?} {boxes:?}"),
    );

    // The script's own origin check: another `expected` writes nothing.
    h.open(T2, "/vault/signin?next=stay", false);
    let origin = format!("http://127.0.0.1:{port}");
    let elsewhere = format!("http://localhost:{port}");
    let mut refused = Vec::new();
    for expected in [
        "http://evil.test",
        elsewhere.as_str(),
        "",
        "https://127.0.0.1",
    ] {
        refused.push(vault_eval(
            &mut h,
            T2,
            &format!(
                "String(window.__emblemVault.fill('t4-user', 'Throwaway-Pass-1', '{expected}'))"
            ),
        ));
    }
    let untouched = h.eval(
        T2,
        "document.getElementById('u').value + '|' + document.getElementById('p').value",
    );
    r.check(
        "fill with another expected origin answers false and writes nothing",
        refused.iter().all(|a| a.as_deref() == Ok("false")) && untouched.as_deref() == Ok("|"),
        format!("{refused:?} {untouched:?}"),
    );
    let typed = vault_eval(
        &mut h,
        T2,
        &format!("String(window.__emblemVault.fill(1, 2, '{origin}'))"),
    );
    r.check(
        "fill with values that are not strings writes nothing",
        typed.as_deref() == Ok("false"),
        format!("{typed:?}"),
    );
    // A name already there is kept; the password always goes in.
    let _ = h.eval(T2, "document.getElementById('u').value = 'someone'; 1");
    let wrote = fill_and_wait(&mut h, T2, &site, Some(&secret));
    let boxes = h.eval(
        T2,
        "document.getElementById('u').value + ' ' + document.getElementById('p').value.length",
    );
    r.check(
        "a name box that is not empty keeps its name",
        wrote == Ok(Some(true)) && boxes.as_deref() == Ok("someone 16"),
        format!("{wrote:?} {boxes:?}"),
    );
    // Never a new-password box.
    h.open(T3, "/vault/new", false);
    let wrote = fill_and_wait(&mut h, T3, &site, Some(&secret));
    let boxes = h.eval(
        T3,
        "document.getElementById('u').value + '|' + document.getElementById('p').value",
    );
    r.check(
        "a new-password form is never filled",
        wrote == Ok(Some(false)) && boxes.as_deref() == Ok("|"),
        format!("{wrote:?} {boxes:?}"),
    );
    // A first step: the name alone.
    h.open(T3, "/vault/step1", false);
    let wrote = fill_and_wait(&mut h, T3, &site, None);
    let name = h.eval(T3, "document.getElementById('e').value");
    r.check(
        "a first step gets the name alone",
        wrote == Ok(Some(true)) && name.as_deref() == Ok("t4-user"),
        format!("{wrote:?} {name:?}"),
    );
    // The engine's own check: a site the page is not on is refused before any script.
    let other = emblem_domain::vault::Site::parse(&format!("http://localhost:{port}"));
    let refused = other.map(|other| fill_and_wait(&mut h, T1, &other, Some(&secret)));
    r.check(
        "vault_fill refuses a site the tab is not on",
        matches!(refused, Some(Err(_))),
        format!("{refused:?}"),
    );
}

fn forms_nothing_in_a_private_view_or_with_the_flag_off(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    let none = "undefined undefined";
    let both = "object object";
    let ask = "String(typeof (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.emblemVault)) + ' ' + String(typeof window.__emblemVault)";
    h.open(T1, "/vault/signin?next=stay", true);
    let private = vault_eval(&mut h, T1, ask);
    let pkc_private = page_said(&mut h, T1, "pkc");
    r.check(
        "a private view gets no forms script, no handler and no shim, with the flag on",
        private.as_deref() == Ok(none) && pkc_private != "undefined",
        format!("{private:?} pkc {pkc_private}"),
    );
    let _ = submit_sign_in(&mut h, T1);
    h.spin(800);
    r.check(
        "and its sign-in gives no event and holds nothing",
        h.count(is_sign_in) == 0 && h.engine.vault_holds().is_empty(),
        format!("{} held", h.engine.vault_holds().len()),
    );
    // Review L5: web-wk's own wall in `vault_fill`, whatever the engine said.
    let secret = emblem_primitives::Secret::new("Throwaway-Pass-1".to_owned());
    let filled =
        vault_site(&h, "/vault/signin").map(|site| fill_and_wait(&mut h, T1, &site, Some(&secret)));
    let boxes = h.eval(
        T1,
        "document.getElementById('u').value + '|' + document.getElementById('p').value.length",
    );
    r.check(
        "vault_fill refuses a private view (and writes nothing)",
        matches!(filled, Some(Err(_))),
        format!("{filled:?} {boxes:?}"),
    );

    h.engine.set_forms_enabled(false);
    h.open(T2, "/vault/signin?next=stay", false);
    let off = vault_eval(&mut h, T2, ask);
    let pkc_off = page_said(&mut h, T2, "pkc");
    r.check(
        "with the flag off a new view gets none",
        off.as_deref() == Ok(none),
        format!("{off:?}"),
    );
    // On again: the live view gets the handler now, the script with its next document; the private
    // one still nothing.
    h.engine.set_forms_enabled(true);
    h.engine.set_forms_enabled(true);
    let live = vault_eval(&mut h, T2, ask);
    let _ = h.apply(Effect::Reload { tab: T2 });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    let next = vault_eval(&mut h, T2, ask);
    let pkc_on = page_said(&mut h, T2, "pkc");
    let still = vault_eval(&mut h, T1, ask);
    r.check(
        "turned on: a live view's handler at once, its script from the next document, a private view nothing",
        live.as_deref() == Ok("object undefined")
            && next.as_deref() == Ok(both)
            && still.as_deref() == Ok(none),
        format!("{live:?} {next:?} {still:?}"),
    );
    r.check(
        "PublicKeyCredential is hidden with the flag on and there with it off",
        pkc_on == "undefined" && pkc_off != "undefined" && !pkc_off.starts_with("Err"),
        format!("on {pkc_on}, off {pkc_off}"),
    );
    // A hold, then the flag off: it goes, and so do the handler and (from the next document) the
    // script.
    let _ = submit_sign_in(&mut h, T2);
    let sent = h.wait(
        3000,
        |e| matches!(e, WebEvent::SignInSent { tab, .. } if *tab == T2),
    );
    let held = h.engine.vault_holds().len();
    h.engine.set_forms_enabled(false);
    let after = vault_eval(&mut h, T2, ask);
    let hold = match &sent {
        Some(WebEvent::SignInSent { hold, .. }) => Some(*hold),
        _ => None,
    };
    let read = hold.and_then(|hold| h.engine.vault_with_hold(hold, |_| ()));
    let _ = h.apply(Effect::Reload { tab: T2 });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    let reloaded = vault_eval(&mut h, T2, ask);
    r.check(
        "turned off: every hold dropped, the handler gone at once, the script from the next document",
        sent.is_some()
            && held == 1
            && h.engine.vault_holds().is_empty()
            && read.is_none()
            && after.as_deref() == Ok("undefined object")
            && reloaded.as_deref() == Ok(none),
        format!("{sent:?} held {held} {after:?} {reloaded:?}"),
    );
    let _ = submit_sign_in(&mut h, T2);
    h.spin(800);
    r.check(
        "and with it off a sign-in gives no event",
        h.count(is_sign_in) == 0,
        format!(
            "{:?}",
            h.seen.iter().filter(|e| is_sign_in(e)).collect::<Vec<_>>()
        ),
    );
}

fn forms_sent_then_checked(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    let url = h.url("/vault/signin?next=okslow");
    h.open(T1, "/vault/signin?next=okslow", false);
    let _ = submit_sign_in(&mut h, T1);
    let sent = h.wait(
        3000,
        |e| matches!(e, WebEvent::SignInSent { tab, .. } if *tab == T1),
    );
    let Some(WebEvent::SignInSent {
        page, user, hold, ..
    }) = sent
    else {
        r.check("a submit sends SignInSent", false, "none");
        return;
    };
    let same = h
        .engine
        .vault_with_hold(hold, |s| s.expose() == "Throwaway-Pass-1");
    let listed = h.engine.vault_holds();
    r.check(
        "a submit sends SignInSent with the page, the name and a hold of the password",
        page == url
            && user.as_str() == "t4-user"
            && same == Some(true)
            && listed.len() == 1
            && listed.first().map(|l| (l.0, l.1)) == Some((hold, T1))
            && listed.first().map(|l| l.2.clone()) == vault_site(&h, "/vault/signin"),
        format!("{page:?} {same:?} {} held", listed.len()),
    );
    // The page went on to one with no password box, which is slow to load. The engine's own
    // order (review M1): a check at the commit, at once, and again at `LoadFinished`.
    let committed = h.wait(5000, |e| matches!(e, WebEvent::Committed { tab, url } if *tab == T1 && url.as_str().contains("/vault/okslow")));
    let _ = h.apply(Effect::VaultCheckSignIn { tab: T1, hold });
    let at_commit = h.wait(3000, |e| matches!(e, WebEvent::SignInChecked { .. }));
    let loaded = h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    r.check(
        "at the commit the new page has no forms script yet: the check answers a box is there",
        committed.is_some()
            && at_commit
                == Some(WebEvent::SignInChecked {
                    tab: T1,
                    hold,
                    password_box: true,
                })
            && loaded.is_some(),
        format!("{committed:?} {at_commit:?} {loaded:?}"),
    );
    let _ = h.apply(Effect::VaultCheckSignIn { tab: T1, hold });
    let checked = h.wait(3000, |e| matches!(e, WebEvent::SignInChecked { .. }));
    r.check(
        "after a sign-in that worked, asked again at LoadFinished: SignInChecked {password_box: false}",
        checked
            == Some(WebEvent::SignInChecked {
                tab: T1,
                hold,
                password_box: false,
            }),
        format!("{checked:?}"),
    );
    // A refused one: the form comes back.
    h.open(T2, "/vault/signin?next=refused", false);
    let _ = submit_sign_in(&mut h, T2);
    let sent = h.wait(
        3000,
        |e| matches!(e, WebEvent::SignInSent { tab, .. } if *tab == T2),
    );
    h.wait(
        5000,
        |e| matches!(e, WebEvent::Committed { tab, .. } if *tab == T2),
    );
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T2 });
    let hold2 = match sent {
        Some(WebEvent::SignInSent { hold, .. }) => hold,
        _ => emblem_primitives::HoldId(0),
    };
    let _ = h.apply(Effect::VaultCheckSignIn {
        tab: T2,
        hold: hold2,
    });
    let checked = h.wait(
        3000,
        |e| matches!(e, WebEvent::SignInChecked { tab, .. } if *tab == T2),
    );
    r.check(
        "after a refused one: SignInChecked {password_box: true}",
        hold2 != emblem_primitives::HoldId(0)
            && checked
                == Some(WebEvent::SignInChecked {
                    tab: T2,
                    hold: hold2,
                    password_box: true,
                }),
        format!("{checked:?}"),
    );
    // A tab with no view: true at once (nothing saved on doubt).
    let _ = h.apply(Effect::VaultCheckSignIn {
        tab: TabId(77),
        hold,
    });
    let nobody = h.wait(
        1000,
        |e| matches!(e, WebEvent::SignInChecked { tab, .. } if *tab == TabId(77)),
    );
    r.check(
        "a check with no view to ask: password_box true",
        matches!(
            nobody,
            Some(WebEvent::SignInChecked {
                password_box: true,
                ..
            })
        ),
        format!("{nobody:?}"),
    );
    // Holds go on vault_drop_hold and with their tab's view.
    h.engine.vault_drop_hold(hold);
    let dropped = h.engine.vault_with_hold(hold, |_| ()).is_none();
    let _ = h.apply(Effect::DestroyView {
        tab: T2,
        snapshot: false,
    });
    r.check(
        "a hold goes on vault_drop_hold, and with its tab's view",
        dropped && h.engine.vault_holds().is_empty(),
        format!("{} held", h.engine.vault_holds().len()),
    );
    // Review L5: with the flag off the page is not asked: a box is "still there", whatever the
    // document's script would say (it is still in the page that loaded with the flag on).
    h.open(T3, "/vault/ok", false);
    let _ = h.apply(Effect::VaultCheckSignIn { tab: T3, hold });
    let on = h.wait(
        3000,
        |e| matches!(e, WebEvent::SignInChecked { tab, .. } if *tab == T3),
    );
    h.engine.set_forms_enabled(false);
    let _ = h.apply(Effect::VaultCheckSignIn { tab: T3, hold });
    let off = h.wait(
        3000,
        |e| matches!(e, WebEvent::SignInChecked { tab, .. } if *tab == T3),
    );
    let script = vault_eval(&mut h, T3, "String(typeof window.__emblemVault)");
    r.check(
        "with the flag off a check answers password_box true without asking the page",
        matches!(
            on,
            Some(WebEvent::SignInChecked {
                password_box: false,
                ..
            })
        ) && matches!(
            off,
            Some(WebEvent::SignInChecked {
                password_box: true,
                ..
            })
        ) && script.as_deref() == Ok("object"),
        format!("{on:?} {off:?} {script:?}"),
    );
}

/// `(x, y, w, h)` of `#id` on `tab`'s page, in CSS pixels.
fn css_rect(h: &mut H, tab: TabId, id: &str) -> Option<[f32; 4]> {
    let text = h
        .eval(
            tab,
            &format!(
                "(function () {{ var r = document.getElementById('{id}').getBoundingClientRect();\
                 return [r.left, r.top, r.width, r.height].join(' '); }})()"
            ),
        )
        .ok()?;
    let v: Vec<f32> = text.split(' ').filter_map(|n| n.parse().ok()).collect();
    <[f32; 4]>::try_from(v).ok()
}

fn near(rect: &emblem_domain::vault::PageRect, want: [f32; 4], zoom: f32) -> bool {
    let got = [rect.x, rect.y, rect.w, rect.h];
    got.iter()
        .zip(want.iter())
        .all(|(g, w)| (g - w * zoom).abs() <= 1.0)
}

fn forms_focus_says_where_the_field_is(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    h.open(T1, "/vault/signin?next=stay", false);
    let want = css_rect(&mut h, T1, "p");
    let _ = h.eval(T1, "document.getElementById('p').focus(); 1");
    let got = h.wait(3000, |e| matches!(e, WebEvent::SignInField { .. }));
    let ok = matches!(&got, Some(WebEvent::SignInField { tab, kind: emblem_domain::vault::FieldKind::Password, wide: true, rect, page })
        if *tab == T1 && want.is_some_and(|w| near(rect, w, 1.0)) && page.as_str().contains("/vault/signin"));
    r.check(
        "the password box with the caret: SignInField {password, wide, its rect}",
        ok,
        format!("{got:?} {want:?}"),
    );
    let _ = h.eval(T1, "document.getElementById('u').focus(); 1");
    let got = h.wait(3000, |e| matches!(e, WebEvent::SignInField { .. }));
    r.check(
        "the name box: SignInField {username}",
        matches!(
            got,
            Some(WebEvent::SignInField {
                kind: emblem_domain::vault::FieldKind::Username,
                ..
            })
        ),
        format!("{got:?}"),
    );
    let _ = h.eval(T1, "document.activeElement.blur(); 1");
    let left = h.wait(3000, |e| matches!(e, WebEvent::SignInFieldLeft { .. }));
    r.check(
        "the caret leaving: SignInFieldLeft",
        left == Some(WebEvent::SignInFieldLeft { tab: T1 }),
        format!("{left:?}"),
    );
    // Nothing is said again while nothing changed.
    h.seen.clear();
    let _ = h.eval(T1, "document.getElementById('b').focus(); 1");
    h.spin(500);
    r.check(
        "a button with the caret says nothing more",
        h.count(is_sign_in) == 0,
        format!(
            "{:?}",
            h.seen.iter().filter(|e| is_sign_in(e)).collect::<Vec<_>>()
        ),
    );
    // Page zoom: the rect is in points of the view.
    let _ = h.apply(Effect::SetPageZoom {
        tab: T1,
        permille: 2000,
    });
    h.spin(300);
    let want = css_rect(&mut h, T1, "p");
    let _ = h.eval(T1, "document.getElementById('p').focus(); 1");
    let got = h.wait(3000, |e| matches!(e, WebEvent::SignInField { .. }));
    let ok = matches!(&got, Some(WebEvent::SignInField { rect, .. }) if want.is_some_and(|w| near(rect, w, 2.0)));
    r.check(
        "at 200 % the rect is twice the CSS one",
        ok,
        format!("{got:?} {want:?}"),
    );
}

fn forms_gone_in_place(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    h.open(T1, "/vault/inplace", false);
    let _ = submit_sign_in(&mut h, T1);
    let sent = h.wait(3000, |e| matches!(e, WebEvent::SignInSent { .. }));
    let started = Instant::now();
    let gone = h.wait(3000, |e| matches!(e, WebEvent::SignInFormsGone { .. }));
    let ms = started.elapsed().as_millis();
    r.check(
        "a form taken out in place: SignInSent, then SignInFormsGone after the debounce",
        sent.is_some() && gone == Some(WebEvent::SignInFormsGone { tab: T1 }) && ms >= 300,
        format!("{sent:?} {gone:?} {ms} ms"),
    );
}

/// #15: a page that refuses a password without loading another leaves its box there. The person
/// moving on from it says so (`SignInRefused`); a button that gives the sign-in up never sends what
/// is in the boxes; and nothing the page's own script presses counts.
fn forms_a_refusal_in_place_is_told_when_the_person_moves_on(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    let told = |h: &H| {
        (
            h.count(|e| matches!(e, WebEvent::SignInRefused { tab } if *tab == T1)),
            h.count(|e| matches!(e, WebEvent::SignInSent { .. })) > 0,
        )
    };
    // (what is pressed, SignInRefused, is it sent again)
    for (id, refused, sent) in [
        ("link", 1, false),
        ("blink", 1, false),
        ("hashlost", 1, false),
        ("lost", 1, false),
        ("inform", 1, false),
        ("thai", 1, false),
        ("other", 1, false),
        ("close", 1, false),
        ("cross", 1, false),
        ("slink", 0, true),
        ("again", 0, true),
        ("eye", 0, true),
        ("reset", 0, true),
        ("hash", 0, false),
        ("blank", 0, false),
    ] {
        // The page a link went to has loaded too: its events are not this page's.
        h.seen.clear();
        h.open(T1, "/vault/nope", false);
        let _ = submit_sign_in(&mut h, T1);
        let first = h.wait(3000, |e| matches!(e, WebEvent::SignInSent { .. }));
        h.spin(50);
        h.seen.clear();
        let clicked = click_id(&mut h, T1, id);
        h.spin(300);
        r.check(
            &format!("after a refusal in place, a click on #{id}"),
            first.is_some() && clicked && told(&h) == (refused, sent),
            format!("clicked {clicked}, (refused, sent) {:?}", told(&h)),
        );
        let _ = h.apply(Effect::DestroyView {
            tab: T1,
            snapshot: false,
        });
    }

    // Half a password that was never sent, then "Forgot password?": nothing is held.
    h.open(T1, "/vault/nope", false);
    let _ = h.eval(T1, "document.getElementById('p').value = 'half'; 1");
    h.seen.clear();
    let clicked = click_id(&mut h, T1, "lost") && click_id(&mut h, T1, "inform");
    h.spin(300);
    r.check(
        "a password never sent, then the button: nothing is sent or told",
        clicked && told(&h) == (0, false),
        format!("{:?}", told(&h)),
    );

    // Another password typed over the one sent: told once.
    let _ = submit_sign_in(&mut h, T1);
    let _ = h.wait(3000, |e| matches!(e, WebEvent::SignInSent { .. }));
    let _ = h.eval(T1, "document.getElementById('p').focus(); 1");
    h.spin(50);
    h.seen.clear();
    press_key(&h, T1, "a", 0);
    h.spin(200);
    press_key(&h, T1, "a", 0);
    h.spin(200);
    let typed = h.eval(T1, "String(document.getElementById('p').value.length)");
    r.check(
        "typing over the password that was sent: told once",
        told(&h) == (1, false) && typed.as_deref() != Ok("16"),
        format!("{:?} length {typed:?}", told(&h)),
    );

    let _ = submit_sign_in(&mut h, T1);
    let _ = h.wait(3000, |e| matches!(e, WebEvent::SignInSent { .. }));
    h.spin(50);
    h.seen.clear();
    press_key(&h, T1, "\u{1b}", 53);
    h.spin(200);
    r.check(
        "Escape with the box still there: told",
        told(&h) == (1, false),
        format!("{:?}", told(&h)),
    );

    // The page's own script presses its link when the sign-in worked: the next page decides.
    let _ = submit_sign_in(&mut h, T1);
    let _ = h.wait(3000, |e| matches!(e, WebEvent::SignInSent { .. }));
    h.spin(50);
    h.seen.clear();
    let _ = h.eval(T1, "document.getElementById('link').click(); 1");
    let went = h.wait(3000, |e| matches!(e, WebEvent::Committed { .. }));
    r.check(
        "a link the page's own script presses is not the person moving on",
        went.is_some() && told(&h) == (0, false),
        format!("{went:?} {:?}", told(&h)),
    );

    // Leaving by the browser: the page being left answers before the next one is there.
    h.open(T2, "/vault/nope", false);
    let _ = submit_sign_in(&mut h, T2);
    let Some(WebEvent::SignInSent { hold, .. }) =
        h.wait(3000, |e| matches!(e, WebEvent::SignInSent { .. }))
    else {
        r.check("a sign-in is sent", false, String::new());
        return;
    };
    h.seen.clear();
    let _ = h.apply(Effect::VaultCheckSignIn { tab: T2, hold });
    let to = h.url("/vault/ok");
    let _ = h.apply(Effect::Navigate { tab: T2, url: to });
    let _ = h.wait(3000, |e| matches!(e, WebEvent::LoadFinished { .. }));
    let answer = h.seen.iter().position(|e| {
        matches!(
            e,
            WebEvent::SignInChecked {
                password_box: true,
                ..
            }
        )
    });
    let commit = h
        .seen
        .iter()
        .position(|e| matches!(e, WebEvent::Committed { .. }));
    r.check(
        "asked, then sent elsewhere: the old page's answer comes first",
        answer.is_some() && commit.is_some() && answer < commit,
        format!("answer {answer:?}, commit {commit:?}"),
    );
}

/// A real click in the middle of `#id` of `tab`'s page.
fn click_id(h: &mut H, tab: TabId, id: &str) -> bool {
    let (Some([x, y, w, t]), Some(web)) = (css_rect(h, tab, id), h.web(tab)) else {
        return false;
    };
    let height = web.bounds().size.height;
    let (x, y) = (f64::from(x + w / 2.0), f64::from(y + t / 2.0));
    w > 0.0 && h.click(tab, x, height - y, NSEventModifierFlags::empty())
}

/// A real key press on `tab`'s view.
fn press_key(h: &H, tab: TabId, chars: &str, code: u16) {
    let Some(web) = h.web(tab) else {
        return;
    };
    let chars = NSString::from_str(chars);
    let uptime = NSProcessInfo::processInfo().systemUptime();
    let key = |kind| {
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            uptime,
            h.window.windowNumber(),
            None,
            &chars,
            &chars,
            false,
            code,
        )
    };
    if let (Some(down), Some(up)) = (key(NSEventType::KeyDown), key(NSEventType::KeyUp)) {
        web.keyDown(&down);
        web.keyUp(&up);
    }
}

fn forms_frame_gives_no_events(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    // Control: the frame's page on its own signs itself in and is heard.
    h.open(T2, "/vault/signin?auto=1&next=stay", false);
    let alone = h.wait(
        3000,
        |e| matches!(e, WebEvent::SignInSent { tab, .. } if *tab == T2),
    );
    let _ = h.apply(Effect::DestroyView {
        tab: T2,
        snapshot: false,
    });
    h.seen.clear();
    let heard = h.engine.vault_messages_heard();
    h.open(T1, "/vault/frame", false);
    h.spin(2000);
    // Review L5: the frame has no forms script at all (not only no event): nothing was posted.
    let posted = h.engine.vault_messages_heard() - heard;
    r.check(
        "the frame's sign-in posts nothing to the handler (no script in the frame)",
        posted == 0,
        format!("{posted} posted"),
    );
    let inner = h.eval(
        T1,
        "String(document.getElementById('fr').contentWindow !== null)",
    );
    r.check(
        "a cross-origin frame's sign-in gives no event (the script is the main frame's only)",
        alone.is_some() && h.count(is_sign_in) == 0 && h.engine.vault_holds().is_empty(),
        format!(
            "alone {}, {inner:?}, {:?}",
            alone.is_some(),
            h.seen.iter().filter(|e| is_sign_in(e)).collect::<Vec<_>>()
        ),
    );
}

/// The handler's own main-frame wall (`WKFrameInfo.isMainFrame`), apart from the script's
/// `forMainFrameOnly` and the origin check: a SAME-origin frame whose `EmblemVault` world posts
/// (a test script put there, as a WebKit bug or a later `forMainFrameOnly: false` would) reaches
/// the handler and is dropped. `forms_frame_gives_no_events` cannot see this wall: its frame has
/// no script (nothing posts) and is cross-origin (the origin check drops it first).
fn forms_a_same_origin_frame_is_not_heard(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    h.open(T1, "/vault/ok", false);
    let Some(web) = h.web(T1) else {
        r.check("the view", false, "none");
        return;
    };
    // SAFETY: a property read of a live view on the main thread.
    let controller = unsafe { web.configuration().userContentController() };
    // SAFETY: a class method on the main thread with a live name.
    let world = unsafe {
        WKContentWorld::worldWithName(&NSString::from_str(emblem_web_wk::forms::WORLD), mtm)
    };
    // In every frame but the top one: one well-formed message to our handler.
    let source = "if (window !== window.top) { try { \
        window.webkit.messageHandlers.emblemVault.postMessage({ kind: 'gone' }); \
        document.documentElement.dataset.posted = 'yes'; } catch (e) { \
        document.documentElement.dataset.posted = 'threw'; } }";
    // SAFETY: WKUserScript's initializer on a fresh allocation with live arguments, on the main
    // thread.
    let script = unsafe {
        WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(source),
            WKUserScriptInjectionTime::AtDocumentEnd,
            false,
            &world,
        )
    };
    // SAFETY: live objects on the main thread.
    unsafe { controller.addUserScript(&script) };
    h.seen.clear();
    let heard = h.engine.vault_messages_heard();
    let url = h.url("/vault/sameframe");
    let _ = h.apply(Effect::Navigate { tab: T1, url });
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    h.spin(1500);
    let posted = h.engine.vault_messages_heard() - heard;
    r.check(
        "control: the same-origin frame's post reached the handler",
        posted >= 1,
        format!("{posted} heard"),
    );
    r.check(
        "and the handler dropped it: not the main frame",
        h.count(is_sign_in) == 0,
        format!(
            "{:?}",
            h.seen.iter().filter(|e| is_sign_in(e)).collect::<Vec<_>>()
        ),
    );
}

/// Review H1: a page that is leaving (a navigation to another site has started and not committed)
/// still posts. What it sends is named by the page that sent it (127.0.0.1), never by the address
/// the view is going to (localhost, which answers after 2.5 s).
fn forms_a_leaving_page_is_named_by_its_own_address(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    h.open(T1, "/vault/signin?next=stay", false);
    let own = vault_site(&h, "/vault/signin");
    let _ = h.eval(
        T1,
        &format!(
            "document.getElementById('u').value = 't4-user';\
             document.getElementById('p').value = 'Throwaway-Pass-1';\
             location.href = 'http://localhost:{port}/slow/bank';\
             setTimeout(function () {{ document.getElementById('f').requestSubmit(); }}, 400); 'going'"
        ),
    );
    let sent = h.wait(
        2000,
        |e| matches!(e, WebEvent::SignInSent { tab, .. } if *tab == T1),
    );
    let held: Vec<_> = h.engine.vault_holds();
    let page_site = match &sent {
        Some(WebEvent::SignInSent { page, .. }) => emblem_domain::vault::Site::of_url(page),
        _ => None,
    };
    r.check(
        "a post during the provisional load is named by the leaving page, never the destination",
        sent.is_some()
            && own.is_some()
            && page_site == own
            && held.len() == 1
            && held.iter().all(|(_, _, site)| Some(site) == own.as_ref()),
        format!(
            "{:?} held {:?}",
            page_site.map(|s| s.text()),
            held.iter().map(|(_, _, s)| s.text()).collect::<Vec<_>>()
        ),
    );
    // Control: the navigation did go on to localhost.
    let committed = h.wait(
        6000,
        |e| matches!(e, WebEvent::Committed { tab, url } if *tab == T1 && url.as_str().contains("localhost")),
    );
    r.check(
        "the page then commits on the destination",
        committed.is_some(),
        format!("{committed:?}"),
    );
}

/// Review L2: the script posts nothing longer than the handler takes, so WebKit never copies a
/// huge string a page put in its boxes across processes.
fn forms_caps_what_it_posts(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    h.open(T1, "/vault/signin?next=stay", false);
    h.spin(500);
    let mut posted = Vec::new();
    for (user, password) in [
        ("'t4-user'", "'p'.repeat(4097)"),
        ("'u'.repeat(513)", "'Throwaway-Pass-1'"),
        ("'t4-user'", "'Throwaway-Pass-1'"),
    ] {
        let before = h.engine.vault_messages_heard();
        let _ = h.eval(
            T1,
            &format!(
                "document.getElementById('u').value = {user};\
                 document.getElementById('p').value = {password};\
                 document.getElementById('f').requestSubmit(); 1"
            ),
        );
        h.spin(600);
        posted.push(h.engine.vault_messages_heard() - before);
    }
    let sent = h.count(|e| matches!(e, WebEvent::SignInSent { .. }));
    r.check(
        "a password over 4,096 units or a name over 512 is never posted; a fitting one is",
        posted == [0, 0, 1] && sent == 1,
        format!("posted {posted:?}, {sent} sent"),
    );
}

/// Review L3: a hold goes when its life is over on its own timer, though nothing touches the
/// table (`vault_holds` expires only what is older than `HOLD_MAX`, so it cannot be what drops it).
fn forms_holds_go_on_their_own_timer(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    h.engine.set_hold_life(Duration::from_millis(600));
    h.open(T1, "/vault/signin?next=stay", false);
    let _ = submit_sign_in(&mut h, T1);
    let sent = h.wait(
        3000,
        |e| matches!(e, WebEvent::SignInSent { tab, .. } if *tab == T1),
    );
    let (held, timers) = (h.engine.vault_holds().len(), h.engine.vault_hold_timers());
    h.spin(1500);
    let hold = match &sent {
        Some(WebEvent::SignInSent { hold, .. }) => Some(*hold),
        _ => None,
    };
    let read = hold.and_then(|hold| h.engine.vault_with_hold(hold, |_| ()));
    r.check(
        "a hold has a timer, and is gone when it fires",
        sent.is_some()
            && held == 1
            && timers == 1
            && read.is_none()
            && h.engine.vault_holds().is_empty()
            && h.engine.vault_hold_timers() == 0,
        format!(
            "{} held {held} timers {timers} then {} held, {} timers",
            sent.is_some(),
            h.engine.vault_holds().len(),
            h.engine.vault_hold_timers()
        ),
    );
}

fn forms_first_step_gives_its_name(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    h.open(T1, "/vault/step1", false);
    let _ = h.eval(
        T1,
        // An address: `requestSubmit` checks the email box first.
        "document.getElementById('e').value = 't4-user@t4.test'; document.getElementById('f').requestSubmit(); 1",
    );
    let got = h.wait(3000, |e| matches!(e, WebEvent::SignInName { .. }));
    r.check(
        "a first step's submit: SignInName {its name}",
        matches!(&got, Some(WebEvent::SignInName { tab, user, page }) if *tab == T1 && user.as_str() == "t4-user@t4.test" && page.as_str().contains("/vault/step1")),
        format!("{got:?}"),
    );
}

/// The time a streaming page takes to write 3,000 words, with the forms script and without.
fn forms_streaming_page_costs_under_a_second(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let mut took = Vec::new();
    for on in [false, true] {
        let Some(mut h) = vault_harness(mtm, port, on, r) else {
            return;
        };
        h.open(T1, "/vault/chat", false);
        let mut done = String::new();
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            done = page_said(&mut h, T1, "done");
            if done != "undefined" {
                break;
            }
            h.spin(200);
        }
        let installed = vault_eval(&mut h, T1, "String(typeof window.__emblemVault)");
        took.push((on, done.parse::<u64>().ok(), installed, h.count(is_sign_in)));
    }
    let off = took.first().and_then(|t| t.1);
    let on = took.get(1).and_then(|t| t.1);
    r.check(
        "a 3,000-word streaming reply costs the forms script under 1 s (and says nothing)",
        matches!((off, on), (Some(off), Some(on)) if on < off + 1000)
            && took
                .get(1)
                .is_some_and(|t| t.2.as_deref() == Ok("object") && t.3 == 0),
        format!("{took:?}"),
    );
}

fn forms_handler_drops_floods_and_malformed_messages(
    mtm: MainThreadMarker,
    port: u16,
    r: &mut Report,
) {
    let Some(mut h) = vault_harness(mtm, port, true, r) else {
        return;
    };
    h.open(T1, "/vault/signin?next=stay", false);
    h.spin(1200);
    h.seen.clear();
    let _ = vault_eval(
        &mut h,
        T1,
        "for (var i = 0; i < 100; i++) window.webkit.messageHandlers.emblemVault.postMessage({ kind: 'gone' }); 'ok'",
    );
    h.spin(500);
    let flood = h.count(|e| matches!(e, WebEvent::SignInFormsGone { .. }));
    r.check(
        "a hundred messages at once: twenty heard",
        flood == 20,
        format!("{flood}"),
    );
    h.spin(1200);
    h.seen.clear();
    let _ = vault_eval(
        &mut h,
        T1,
        "var post = function (m) { window.webkit.messageHandlers.emblemVault.postMessage(m); };\
         post({ kind: 'sent', user: 'a', password: 5 });\
         post({ kind: 'sent', user: 'a', password: 'p'.repeat(5000) });\
         post({ kind: 'sent', user: 'a', password: '' });\
         post({ kind: 'sent', user: 'a\\u0000', password: 'p' });\
         post({ kind: 'focus', field: 'password', wide: 1, rect: { x: 0, y: 0, w: 1, h: 1 } });\
         post({ kind: 'focus', field: 'password', wide: true, rect: { x: -5, y: 0, w: 1, h: 1 } });\
         post({ kind: 'focus', field: 'password', wide: true, rect: { x: 0, y: 0, w: 1 } });\
         post({ kind: 'focus', field: 'email', wide: true, rect: { x: 0, y: 0, w: 1, h: 1 } });\
         post({ kind: 'name', user: '' });\
         post({ kind: 'left', extra: 1 });\
         post({ kind: 'submit' }); post('gone'); post([1, 2]); post(null); post(7);\
         'ok'",
    );
    h.spin(500);
    let malformed = h.count(is_sign_in);
    let _ = vault_eval(
        &mut h,
        T1,
        "window.webkit.messageHandlers.emblemVault.postMessage({ kind: 'focus', field: 'password', wide: true, rect: { x: 1, y: 2, w: 3, h: 4 } }); 'ok'",
    );
    let control = h.wait(2000, |e| matches!(e, WebEvent::SignInField { .. }));
    r.check(
        "every malformed message is dropped (and a good one is heard)",
        malformed == 0 && control.is_some() && h.engine.vault_holds().is_empty(),
        format!("{malformed} heard, control {control:?}"),
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--s2-child") {
        let Some(mtm) = MainThreadMarker::new() else {
            std::process::exit(1);
        };
        std::process::exit(s2_child(mtm, &args[1..]));
    }
    let filter: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let chosen: Vec<&str> = TESTS
        .iter()
        .chain(live_work::TESTS)
        .chain(clear_data::TESTS)
        .chain(files::TESTS)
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
    // The stores the store tests made are removed by a fresh process (see `scrub_world`).
    s2_sweep(&mut total);
    let ok = failed_tests == 0 && total.failed == 0;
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
