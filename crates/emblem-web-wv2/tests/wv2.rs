//! Live WebView2 integration tests: a real `WvEngine` driving real `ICoreWebView2` views against
//! an in-process local loopback HTTP server (`127.0.0.1`, zero external network, R2/R9).
//!
//! WebView2 requires an STA UI thread pumping a Win32 message loop, which libtest's worker threads
//! are not; this target has `harness = false` and mirrors `emblem-web-wk`'s `tests/wk.rs`:
//! - `cargo test` lists all tests as ignored and exits 0;
//! - `cargo test -p emblem-web-wv2 --test wv2 -- --ignored` runs every live WebView2 test;
//! - an extra non-flag argument filters by substring (e.g. `... -- --ignored crash`).
//!
//! Without libtest there is no `cfg(test)`, so all deny lints (`unwrap_used`, `expect_used`,
//! `panic`, `as_conversions`, `undocumented_unsafe_blocks`) apply strictly here too.

#![cfg_attr(windows, allow(unsafe_code))]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    win::main();
}

#[cfg(windows)]
mod win {
    mod live_work;

    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use emblem_domain::{
        DialogAnswer, DialogKind, FindQuery, FindStatus, FindStep, LoadFailure, Secret,
    };
    use emblem_engine::cmds::{AgentAction, SnapshotMode};
    use emblem_engine::{Effect, PipAnswer, WebEngine, WebEvent};
    use emblem_primitives::{
        DownloadId, ProfileId, ReplyId, SiteUrl, StoreKey, SurfaceId, TabId, World,
    };
    use emblem_web_wv2::context_menu::{PageMenu, Row};
    use emblem_web_wv2::{DownloadSetup, WvEngine, wv};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, HWND_TOP,
        MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT,
        RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetParent,
        SetWindowPos, ShowWindow, TranslateMessage, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
        WNDCLASSW, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::w;

    const TESTS: &[&str] = &[
        "navigate_commit_title_eval_and_back_forward",
        "refused_load_emits_load_failed_before_load_finished",
        "sleep_and_restore_preserves_url_and_blank_ends_load",
        "private_tab_isolates_cookies_and_writes_nothing_to_disk",
        "distinct_profiles_isolate_cookies_and_erase_store_cleans_profile",
        "kill_content_crashes_and_reloads_cleanly",
        "dialogs_alert_confirm_prompt_and_opaque_frame",
        "basic_auth_round_trip",
        "popup_without_gesture_blocked_and_with_gesture_adopted_and_closes",
        "allowed_site_popup_and_external_mailto_scheme",
        "warm_new_tab_and_guard_survives_panic",
        "find_on_page_counts_steps_modes_and_clears",
        "page_zoom_scales_and_resets_factor",
        "downloads_trusted_collision_disposition_and_seed",
        "downloads_untrusted_dialog_allow_privacy_and_gesture",
        "downloads_progress_pause_resume_cancel_and_erase_store",
        "popup_download_outlives_pending_ttl_and_tab_close",
        "an_unknown_program_is_held_and_edge_asks",
        "prewarm_warm_spare_adopts_and_shutdown_unlocks",
        "html5_fullscreen_and_picture_in_picture",
        "print_ui_and_http_error_no_false_load_failed",
        "reload_from_origin_and_long_title_clip",
        "icon_links_collector_returns_declared_icons_and_skips_private",
        "sleep_and_restore_preserves_scroll_position",
        "a_refusal_an_older_emblem_left_is_forgotten",
        "hidden_tab_loads_promptly_and_stays_hidden",
        "agent_acts_on_a_tab_never_shown",
        "the_app_draws_the_page_menu_and_answers_it",
        "agent_never_clicks_through_what_covers_a_frame",
        "agent_sees_only_the_frames_of_its_own_tab",
        "agent_keys_reach_only_the_element_they_name",
        "agent_fills_what_the_page_keeps_and_says_when_it_does_not",
        "agent_finds_without_a_snapshot_and_hears_where_the_tab_went",
    ];

    const T1: TabId = TabId(1);
    const T2: TabId = TabId(2);
    const T3: TabId = TabId(3);
    const MAX_EVAL: usize = 1 << 20;
    /// Size of `/dl/big`: 128 chunks of 64 KiB, one every 300 ms (~40 s).
    const BIG_TOTAL: usize = 8 << 20;
    /// The size of the program SmartScreen does not know.
    const UNKNOWN_LEN: u64 = 300_000;

    /// Private-tab disk-leak sentinel (R4): must never appear anywhere inside `<world>\WebView2\`.
    const PRIVATE_PATH: &str = "/private-sentinel-948271";
    const PRIVATE_TITLE: &str = "PRIVATE_SENTINEL_TITLE_948271";
    static CACHED_HIT_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    struct Report {
        passed: usize,
        failed: usize,
    }

    impl Report {
        fn check(&mut self, ok: bool, label: &str) {
            if ok {
                self.passed += 1;
            } else {
                self.failed += 1;
                println!("  FAIL: {label}");
            }
        }
    }

    // ---- local loopback HTTP fixture server ---------------------------------------------------

    fn serve() -> Result<u16, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        std::thread::Builder::new()
            .name("wv2-fixture-http".to_owned())
            .spawn(move || {
                for incoming in listener.incoming() {
                    let Ok(stream) = incoming else { continue };
                    let _spawned = std::thread::spawn(move || handle_http(stream));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(port)
    }

    fn handle_http(mut stream: TcpStream) {
        let port = stream.local_addr().map_or(0, |a| a.port());
        let _t = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let Ok(cloned) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(cloned);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).is_err() {
            return;
        }
        let path = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("/")
            .to_owned();
        let mut cookie = String::new();
        let mut auth = String::new();
        let mut range = String::new();
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = trimmed.split_once(':') {
                        if k.eq_ignore_ascii_case("cookie") {
                            cookie = v.trim().to_owned();
                        } else if k.eq_ignore_ascii_case("authorization") {
                            auth = v.trim().to_owned();
                        } else if k.eq_ignore_ascii_case("range") {
                            range = v.trim().to_owned();
                        }
                    }
                }
            }
        }

        // Binary / slow streaming download fixtures.
        if path == "/dl/report.bin" {
            let payload: Vec<u8> = (0_usize..4096)
                .map(|i| u8::try_from(i % 251).unwrap_or(0))
                .collect();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                 Content-Disposition: attachment; filename=\"report.bin\"\r\n\
                 Cache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&payload);
            return;
        }
        if path == "/dl/custom" {
            let payload = b"CUSTOM_PAYLOAD_OK";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                 Content-Disposition: attachment; filename=\"../../safe-custom.txt\"\r\n\
                 Cache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(payload);
            return;
        }
        // A program SmartScreen cannot know: its bytes are new on every request (#84).
        if path.starts_with("/dl/unknown") {
            let mut seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos());
            let payload: Vec<u8> = (0..UNKNOWN_LEN)
                .map(|_| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                    u8::try_from((seed >> 64) & 0xff).unwrap_or(0)
                })
                .collect();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                 Content-Disposition: attachment; filename=\"tool-setup.exe\"\r\n\
                 Cache-Control: no-store\r\nContent-Length: {UNKNOWN_LEN}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&payload);
            return;
        }
        // A large download that takes ~40 s (longer than `PENDING_TTL`), for a page-opened window
        // that only downloads (#115, #84). Any query string is ignored.
        // Not an `.exe`: SmartScreen holds an unknown program `IN_PROGRESS` for good here, whatever
        // window it came from, and this check is about the window.
        if path == "/dl/big" || path.starts_with("/dl/big?") {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                 Content-Disposition: attachment; filename=\"big-setup.bin\"\r\n\
                 Cache-Control: no-store\r\nContent-Length: {BIG_TOTAL}\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            const CHUNK: usize = 65_536;
            let mut offset = 0_usize;
            while offset < BIG_TOTAL {
                let end = (offset + CHUNK).min(BIG_TOTAL);
                let buf: Vec<u8> = (offset..end)
                    .map(|i| u8::try_from(i % 251).unwrap_or(0))
                    .collect();
                if stream.write_all(&buf).is_err() {
                    return;
                }
                let _ = stream.flush();
                offset = end;
                std::thread::sleep(Duration::from_millis(300));
            }
            return;
        }
        // A server that thinks before it answers.
        if path == "/agent-slow" {
            std::thread::sleep(Duration::from_millis(1_200));
        }
        if path == "/dl/slow" {
            const TOTAL: usize = 131_072; // 128 KiB
            const CHUNK: usize = 8_192;
            let start = range
                .strip_prefix("bytes=")
                .and_then(|r| r.split('-').next())
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|&n| n < TOTAL)
                .unwrap_or(0);
            let remaining = TOTAL.saturating_sub(start);
            let head = if start > 0 {
                format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\n\
                     Content-Disposition: attachment; filename=\"slow.bin\"\r\n\
                     Accept-Ranges: bytes\r\nETag: \"slow-v1\"\r\n\
                     Content-Range: bytes {start}-{}/{TOTAL}\r\n\
                     Content-Length: {remaining}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    TOTAL.saturating_sub(1)
                )
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n\
                     Content-Disposition: attachment; filename=\"slow.bin\"\r\n\
                     Accept-Ranges: bytes\r\nETag: \"slow-v1\"\r\n\
                     Content-Length: {TOTAL}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
                )
            };
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            let mut offset = start;
            while offset < TOTAL {
                let end = (offset + CHUNK).min(TOTAL);
                let buf: Vec<u8> = (offset..end)
                    .map(|i| u8::try_from(i % 251).unwrap_or(0))
                    .collect();
                if stream.write_all(&buf).is_err() {
                    return;
                }
                let _ = stream.flush();
                offset = end;
                if offset < TOTAL {
                    std::thread::sleep(Duration::from_millis(120));
                }
            }
            return;
        }

        let (status, extra_headers, body): (&str, &str, String) = match path.as_str() {
            "/" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Home Page</title></head><body><h1>Home</h1></body></html>"
                    .to_owned(),
            ),
            "/menu" => (
                "200 OK",
                "",
                "<!doctype html><title>menu</title><body style='margin:0'>\
                 <a href='/second' style='position:fixed;left:20px;top:20px;width:200px;\
                 height:40px'>Second</a>"
                    .to_owned(),
            ),
            "/agent-slow" => (
                "200 OK",
                "",
                "<!doctype html><title>slow</title><body><a href='/agent-slow'>Send it</a>\
                 <button>Second</button><button>Arrived here</button>"
                    .to_owned(),
            ),
            "/agent-leaves" => (
                "200 OK",
                "",
                "<!doctype html><title>frame</title><body><a href='#here'>Within the frame</a>\
                 <a href='/agent-slow' target=_top>Whole tab</a>"
                    .to_owned(),
            ),
            // Draws itself: an address and a button of its own once its server has answered.
            "/agent-moves" => (
                "200 OK",
                "",
                format!(
                    "<!doctype html><title>moves</title><body><button id=go>Open editor</button>\
                     <button onclick='this.textContent=`Like 4`;menu.hidden=true'>Like 3</button>\
                     <div id=menu><button>Remove it</button></div>\
                     <button>Stay here</button>\
                     <iframe src='/agent-leaves'></iframe>\
                     <iframe src='http://localhost:{port}/agent-leaf-clear'></iframe>\
                     <script>go.onclick=()=>fetch('/second').then(()=>{{history.pushState(0,'','/agent-moves/edit');\
                     const b=document.createElement('button');b.textContent='Publish draft';\
                     document.body.append(b);go.remove()}})</script>"
                ),
            ),
            "/agent-cover" => (
                "200 OK",
                "",
                "<!doctype html><title>cover</title><body style='margin:0'>\
                 <button id=go style='position:fixed;left:400px;top:300px'>Go on</button>\
                 <input id=box aria-label='Name box' style='position:fixed;left:400px;top:400px'>\
                 <button id=pay style='position:fixed;left:40px;top:40px'>Pay now</button>\
                 <div style='position:fixed;left:0;top:0;width:300px;height:150px;background:#eee'>\
                 Cookies</div>\
                 <button id=ghost style='position:fixed;left:400px;top:40px;width:0;height:0;\
                 padding:0;border:0;overflow:hidden'>Ghost</button>\
                 <button id=parked style='position:fixed;left:-5000px;top:40px'>Parked</button>\
                 <label style='position:fixed;left:400px;top:200px'><input id=sub type=checkbox \
                 style='appearance:none;position:absolute;width:0;height:0;margin:0'>Subscribe</label>\
                 <script>window.log=[];window.vis=[];\
                 ghost.onclick=e=>log.push('ghost');parked.onclick=e=>log.push('parked');\
                 sub.onclick=e=>log.push('sub');\
                 document.onvisibilitychange=()=>vis.push(document.visibilityState);\
                 box.onmouseenter=e=>log.push('over-'+e.isTrusted);\
                 go.onclick=e=>log.push('go-'+e.isTrusted);\
                 pay.onclick=e=>log.push('paid');\
                 box.onkeydown=e=>log.push('key-'+e.isTrusted);</script>"
                    .to_owned(),
            ),
            "/agent-keys" => (
                "200 OK",
                "",
                "<!doctype html><title>keys</title><body>\
                 <form id=f><button id=next>Next</button>\
                 <input id=secret type=password aria-label=Secret></form>\
                 <div role=button aria-label=Plain>Plain</div>\
                 <div role=textbox aria-label=Message contenteditable>hi</div>\
                 <label>Notes <textarea></textarea></label>\
                 <form id=g><x-send role=button aria-label=Wrapped></x-send>\
                 <x-type role=textbox aria-label=Shell></x-type>\
                 <x-slot role=button aria-label=Slotted>Go on</x-slot>\
                 <x-word>Delete it</x-word><x-kind type=submit>Then</x-kind>\
                 <div role=group><div role=gridcell tabindex=0 aria-label=Cell style='width:90px'>\
                 <button style='width:100%'>Inner</button></div></div>\
                 <div role=combobox tabindex=0 aria-label=Pick aria-controls=opts>pick</div>\
                 <div id=opts role=listbox><button role=option>Go</button>\
                 <div role=option onclick='log.push(`chose`)'>Plum</div></div></form>\
                 <script>window.log=[];\
                 for(const n of ['x-send','x-type'])document.querySelector(n).attachShadow({mode:'open',delegatesFocus:true})\
                 .innerHTML='<button aria-label=Core'+n.slice(2)+'>Core</button>';\
                 for(const n of ['x-slot','x-word','x-kind']){const e=document.querySelector(n);\
                 e.attachShadow({mode:'open'}).innerHTML='<button type=button><slot></slot></button>';\
                 e.shadowRoot.firstChild.onclick=()=>log.push(n)};\
                 document.querySelector('x-send').shadowRoot.firstChild.onclick=()=>g.requestSubmit();\
                 g.onsubmit=e=>{e.preventDefault();log.push('sent')};\
                 f.onsubmit=e=>{e.preventDefault();log.push('sent')};</script>"
                    .to_owned(),
            ),
            "/agent-editor" => ("200 OK", "", include_str!("agent_editor.html").to_owned()),
            "/agent-editor-framed" => (
                "200 OK",
                "",
                format!(
                    "<!doctype html><title>framed editor</title><iframe width=700 height=500 \
                     src='http://localhost:{port}/agent-editor'></iframe>"
                ),
            ),
            // #156: two frames of another origin (`localhost`), and something the page draws over one.
            "/agent-framed" => (
                "200 OK",
                "",
                format!(
                    "<!doctype html><title>framed</title><body style='margin:0'>\
                     <iframe src='http://localhost:{port}/agent-leaf-clear' \
                     style='position:absolute;left:0;top:0;width:220px;height:80px'></iframe>\
                     <iframe src='http://localhost:{port}/agent-leaf-under' \
                     style='position:absolute;left:260px;top:0;width:220px;height:80px'></iframe>\
                     <div style='position:absolute;left:260px;top:0;width:260px;height:100px;\
                     background:#eee'>Cookies</div>"
                ),
            ),
            // Another site's frame, in it one of that site, in that one a frame of this site.
            "/agent-nested" => (
                "200 OK",
                "",
                format!("<!doctype html><title>nested</title><iframe src='http://localhost:{port}/agent-nested-1'></iframe>"),
            ),
            "/agent-nested-1" => (
                "200 OK",
                "",
                "<!doctype html><button>outer</button><iframe src='/agent-nested-2'></iframe>"
                    .to_owned(),
            ),
            "/agent-nested-2" => (
                "200 OK",
                "",
                format!("<!doctype html><iframe src='http://127.0.0.1:{port}/agent-leaf-deep'></iframe>"),
            ),
            "/agent-leaf-clear" | "/agent-leaf-under" | "/agent-leaf-deep" => (
                "200 OK",
                "",
                format!(
                    "<!doctype html><title>leaf</title>\
                     <button onclick=\"this.textContent+=' clicked'\">{}</button>",
                    path.trim_start_matches("/agent-leaf-")
                ),
            ),
            "/second" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Second Page</title></head><body><h1>Second</h1></body></html>"
                    .to_owned(),
            ),
            "/not-found" => (
                "404 Not Found",
                "",
                "<!doctype html><html><head><title>Missing Page</title></head><body><h1>404</h1></body></html>"
                    .to_owned(),
            ),
            "/cached-hit" => {
                let n = CACHED_HIT_COUNT
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    .saturating_add(1);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
                     Cache-Control: public, max-age=3600\r\nConnection: close\r\n\r\n\
                     <!doctype html><html><head><title>Cached</title></head><body>HIT={n}</body></html>"
                );
                let _ = stream.write_all(head.as_bytes());
                return;
            }
            "/long-title" => {
                let title = "A".repeat(1_250);
                (
                    "200 OK",
                    "",
                    format!("<!doctype html><html><head><title>{title}</title></head><body>Long title</body></html>"),
                )
            }
            "/media" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Media Page</title></head><body>\
                 <canvas id=\"c\" width=\"320\" height=\"180\"></canvas>\
                 <video id=\"v\" autoplay muted playsinline width=\"320\" height=\"180\"></video>\
                 <script>\
                 const c = document.getElementById('c');\
                 const ctx = c.getContext('2d');\
                 let tick = 0;\
                 setInterval(() => { ctx.fillStyle = (tick++ % 2 === 0) ? '#09f' : '#f90'; ctx.fillRect(0, 0, 320, 180); }, 100);\
                 const v = document.getElementById('v');\
                 v.srcObject = c.captureStream(10);\
                 v.play().catch(() => {});\
                 </script></body></html>"
                    .to_owned(),
            ),
            "/cookie/set" => (
                "200 OK",
                "Set-Cookie: emblem_iso=normal_val; Path=/\r\n",
                "<!doctype html><html><head><title>Cookie Set</title></head><body>set</body></html>"
                    .to_owned(),
            ),
            "/cookie/set-p2" => (
                "200 OK",
                "Set-Cookie: emblem_iso=p2_val; Path=/\r\n",
                "<!doctype html><html><head><title>Cookie P2</title></head><body>set-p2</body></html>"
                    .to_owned(),
            ),
            "/cookie/read" => (
                "200 OK",
                "",
                format!(
                    "<!doctype html><html><head><title>Cookie Read</title></head><body><pre id=\"c\">{cookie}</pre></body></html>"
                ),
            ),
            p if p == PRIVATE_PATH => (
                "200 OK",
                "",
                format!(
                    "<!doctype html><html><head><title>{PRIVATE_TITLE}</title></head><body><p>secret</p></body></html>"
                ),
            ),
            "/dialogs" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Dialogs</title></head><body>\
                 <script>\
                 window.runAlert = () => { alert('hello-alert'); window.alertDone = true; };\
                 window.runConfirm = () => { window.confirmRes = confirm('are-you-sure'); };\
                 window.runPrompt = () => { window.promptRes = prompt('your-name', 'default-val'); };\
                 </script></body></html>"
                    .to_owned(),
            ),
            "/opaque-prompt" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Opaque</title></head><body>\
                 <iframe sandbox=\"allow-scripts allow-modals\" srcdoc=\"<script>prompt('spoof-from-srcdoc');</script>\"></iframe>\
                 </body></html>"
                    .to_owned(),
            ),
            "/basic-auth" => {
                // Base64("alice:secret") == "YWxpY2U6c2VjcmV0"
                if auth == "Basic YWxpY2U6c2VjcmV0" {
                    (
                        "200 OK",
                        "",
                        "<!doctype html><html><head><title>Auth OK</title></head><body>AUTH_OK</body></html>"
                            .to_owned(),
                    )
                } else {
                    (
                        "401 Unauthorized",
                        "WWW-Authenticate: Basic realm=\"EmblemTest\"\r\n",
                        "<!doctype html><html><head><title>Denied</title></head><body>401</body></html>"
                            .to_owned(),
                    )
                }
            }
            "/popup-onload" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Popup Onload</title></head><body>\
                 <script>window.open('/popup-child');</script></body></html>"
                    .to_owned(),
            ),
            "/popup-host" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Popup Host</title></head><body>\
                 <script>\
                 window.openChild = () => { window.childWin = window.open('/popup-child'); return !!window.childWin; };\
                 window.openMail = () => { window.open('mailto:hello@example.com'); };\
                 </script></body></html>"
                    .to_owned(),
            ),
            "/popup-dl-host" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Popup Download Host</title></head><body>\
                 <script>\
                 window.openProgram = () => !!window.open('/dl/unknown?popup');\
                 window.openDl = (q) => { window.dlWin = window.open('/dl/big?' + q); return !!window.dlWin; };\
                 </script></body></html>"
                    .to_owned(),
            ),
            "/popup-child" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Popup Child</title></head><body>\
                 <script>window.closeSelf = () => { window.close(); };</script></body></html>"
                    .to_owned(),
            ),
            "/find-page" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Find Page</title></head><body>\
                 <p>alpha beta Alpha gamma alphabet alpha-one ALPHA</p></body></html>"
                    .to_owned(),
            ),
            "/dl/host" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>DL Host</title></head><body>\
                 <a id=\"get\" href=\"/dl/report.bin\" download>Get</a>\
                 <script>\
                 window.startDriveBy = () => { setTimeout(() => { location.href = '/dl/report.bin'; }, 40); };\
                 window.clickDownload = () => { document.getElementById('get').click(); };\
                 </script></body></html>"
                    .to_owned(),
            ),
            "/icons-multi" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Icons Multi</title>\
                 <link rel=\"icon\" sizes=\"16x16\" href=\"/icon-16.png\" type=\"image/png\">\
                 <link rel=\"icon\" sizes=\"64x64\" href=\"/icon-64.png\" type=\"image/png\">\
                 <link rel=\"apple-touch-icon\" sizes=\"180x180\" href=\"/apple-180.png\">\
                 </head><body><h1>Icons</h1></body></html>"
                    .to_owned(),
            ),
            "/tall" => (
                "200 OK",
                "",
                "<!doctype html><html><head><title>Tall Page</title>\
                 <style>html { scroll-behavior: smooth; } body { margin: 0; } #box { width: 2400px; height: 4000px; }</style>\
                 </head><body><div id=\"box\">Tall Content</div></body></html>"
                    .to_owned(),
            ),
            _ => match live_work::page(&path, port) {
                Some(page) => ("200 OK", "", page),
                None => (
                    "404 Not Found",
                    "",
                    "<!doctype html><html><head><title>Not Found</title></head><body>404</body></html>"
                        .to_owned(),
                ),
            },
        };

        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
             Cache-Control: no-store\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
            body.len()
        );
        let _w = stream.write_all(response.as_bytes());
    }

    // ---- Win32 hidden host HWND + STA message pump harness ------------------------------------

    static HOST_CLASS: OnceLock<bool> = OnceLock::new();

    // SAFETY: Win32 `WNDPROC` ABI; body starts with `wv::guard`.
    unsafe extern "system" fn host_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        wv::guard(|| {
            // SAFETY: delegates all messages to default Win32 window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        })
    }

    fn create_host_window() -> Result<HWND, String> {
        // SAFETY: queries current process `HMODULE`.
        let hinstance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
        let registered = *HOST_CLASS.get_or_init(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(host_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: w!("EmblemWv2TestHost"),
                ..WNDCLASSW::default()
            };
            // SAFETY: registers hidden test-host window class with guarded WndProc.
            unsafe { RegisterClassW(&wc) != 0 }
        });
        if !registered {
            return Err("RegisterClassW failed for test host".to_owned());
        }
        // SAFETY: creates an off-screen/hidden top-level host window for WebView2 controllers.
        unsafe {
            CreateWindowExW(
                Default::default(),
                w!("EmblemWv2TestHost"),
                w!("EmblemWv2TestHost"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                -32000,
                -32000,
                800,
                600,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW host failed: {e}"))
    }

    /// A right click at (`x`, `y`) of the page in `container`, as Windows would post it to WebView2.
    fn right_click(container: HWND, x: u16, y: u16) -> bool {
        let mut hwnd = container;
        for class in [w!("Chrome_WidgetWin_0"), w!("Chrome_WidgetWin_1")] {
            // SAFETY: looks for a child window by class; both strings are static.
            let Ok(child) = (unsafe { FindWindowExW(Some(hwnd), None, class, None) }) else {
                return false;
            };
            hwnd = child;
        }
        let at = LPARAM(isize::try_from((u32::from(y) << 16) | u32::from(x)).unwrap_or(0));
        const RIGHT_HELD: usize = 2;
        [
            (WM_MOUSEMOVE, 0),
            (WM_RBUTTONDOWN, RIGHT_HELD),
            (WM_RBUTTONUP, 0),
        ]
        .into_iter()
        .all(|(msg, held)| {
            // SAFETY: posts plain mouse messages to WebView2's own window.
            unsafe { PostMessageW(Some(hwnd), msg, WPARAM(held), at) }.is_ok()
        })
    }

    fn pump_once(wait_ms: u32) {
        let mut msg = MSG::default();
        // SAFETY: drains all pending Win32/COM messages on this STA UI thread.
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: standard Win32 message translation.
            let _t = unsafe { TranslateMessage(&msg) };
            // SAFETY: standard Win32 message dispatch.
            let _d = unsafe { DispatchMessageW(&msg) };
        }
        if wait_ms > 0 {
            // SAFETY: sleeps until a Win32/COM message arrives or `wait_ms` elapses.
            let _w = unsafe { MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT) };
            // SAFETY: drains newly arrived messages immediately.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                // SAFETY: standard Win32 message translation.
                let _t = unsafe { TranslateMessage(&msg) };
                // SAFETY: standard Win32 message dispatch.
                let _d = unsafe { DispatchMessageW(&msg) };
            }
        }
    }

    struct Harness {
        _dir: tempfile::TempDir,
        profile_dir: std::path::PathBuf,
        host_hwnd: HWND,
        engine: WvEngine,
        events: Rc<RefCell<Vec<WebEvent>>>,
        next_reply: u64,
    }

    impl Harness {
        fn new() -> Result<Self, String> {
            Self::new_with_prewarm(None)
        }

        fn new_with_prewarm(warm_store: Option<&StoreKey>) -> Result<Self, String> {
            let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
            let profile_dir = dir.path().to_path_buf();
            if let Some(store) = warm_store {
                emblem_web_wv2::prewarm_environment(&profile_dir, Some(store));
            }
            let host_hwnd = create_host_window()?;
            let events: Rc<RefCell<Vec<WebEvent>>> = Rc::new(RefCell::new(Vec::new()));
            let sink_events = Rc::clone(&events);
            let world = World::parse("wv2-test").map_err(|e| e.to_string())?;
            let engine = WvEngine::new(
                &world,
                profile_dir.clone(),
                None,
                Box::new(move |ev| sink_events.borrow_mut().push(ev)),
                DownloadSetup {
                    dir: profile_dir.join("Downloads"),
                    first_id: DownloadId(1),
                },
            )
            .map_err(|e| e.to_string())?;
            Ok(Self {
                _dir: dir,
                profile_dir,
                host_hwnd,
                engine,
                events,
                next_reply: 1,
            })
        }

        fn place(&self, surface: SurfaceId) {
            if let Some(child) = self.engine.native_view(surface) {
                // SAFETY: reparents the WebView2 container under our host window and sizes it.
                let _p = unsafe { SetParent(child, Some(self.host_hwnd)) };
                // SAFETY: shows and sizes the container to 800x600 without activating it.
                let _pos = unsafe {
                    SetWindowPos(
                        child,
                        Some(HWND_TOP),
                        0,
                        0,
                        800,
                        600,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    )
                };
                // SAFETY: sends `WM_SHOWWINDOW` so WebView2 transitions visibility & memory level.
                let _sh = unsafe { ShowWindow(child, SW_SHOWNOACTIVATE) };
            }
        }

        fn hide(&self, surface: SurfaceId) {
            if let Some(child) = self.engine.native_view(surface) {
                // SAFETY: hides the container so WebView2 drops to LOW memory level.
                let _sh = unsafe { ShowWindow(child, SW_HIDE) };
            }
        }

        fn apply(&mut self, effect: &Effect) -> Result<Option<SurfaceId>, String> {
            self.engine.apply(effect).map_err(|e| e.to_string())
        }

        fn take_events(&self) -> Vec<WebEvent> {
            std::mem::take(&mut *self.events.borrow_mut())
        }

        fn wait_for(
            &self,
            timeout_ms: u64,
            mut pred: impl FnMut(&WebEvent) -> bool,
        ) -> Option<WebEvent> {
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            loop {
                {
                    let mut q = self.events.borrow_mut();
                    if let Some(idx) = q.iter().position(&mut pred) {
                        return Some(q.remove(idx));
                    }
                }
                if Instant::now() >= deadline {
                    return None;
                }
                pump_once(15);
            }
        }

        fn pump_for(&self, ms: u64) {
            let deadline = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < deadline {
                pump_once(15);
            }
        }

        fn eval(&mut self, tab: TabId, script: &str) -> Result<String, String> {
            let reply = ReplyId(self.next_reply);
            self.next_reply = self.next_reply.saturating_add(1);
            self.apply(&Effect::Eval {
                tab,
                script: script.to_owned(),
                reply,
                max_units: MAX_EVAL,
            })?;
            let ev = self
                .wait_for(
                    10_000,
                    |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
                )
                .ok_or_else(|| "EvalResult timed out".to_owned())?;
            match ev {
                WebEvent::EvalResult { value, .. } => value,
                _ => Err("unexpected event".to_owned()),
            }
        }

        /// Runs one agent effect and returns its JSON answer.
        fn agent(&mut self, effect: impl FnOnce(ReplyId) -> Effect) -> Result<String, String> {
            let reply = ReplyId(self.next_reply);
            self.next_reply = self.next_reply.saturating_add(1);
            self.apply(&effect(reply))?;
            match self.wait_for(
                10_000,
                |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
            ) {
                Some(WebEvent::EvalResult { value, .. }) => value,
                _ => Err("the agent's answer timed out".to_owned()),
            }
        }

        fn find(
            &mut self,
            tab: TabId,
            text: &str,
            case: bool,
            word: bool,
            step: FindStep,
        ) -> Result<FindStatus, String> {
            let query = FindQuery::parse(text)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "empty find query".to_owned())?;
            let reply = ReplyId(self.next_reply);
            self.next_reply = self.next_reply.saturating_add(1);
            self.apply(&Effect::Find {
                tab,
                query,
                case,
                word,
                step,
                reply,
            })?;
            let ev = self
                .wait_for(
                    10_000,
                    |e| matches!(e, WebEvent::FindResult { reply: r, .. } if *r == reply),
                )
                .ok_or_else(|| "FindResult timed out".to_owned())?;
            match ev {
                WebEvent::FindResult { value, .. } => value,
                _ => Err("unexpected event".to_owned()),
            }
        }

        fn shutdown(self) {
            // Destroy engine before host HWND so WebView2 controllers close cleanly.
            drop(self.engine);
            pump_once(50);
            // SAFETY: destroys our test-owned host window.
            let _d = unsafe { DestroyWindow(self.host_hwnd) };
            pump_once(20);
        }
    }

    fn url(port: u16, path: &str) -> SiteUrl {
        SiteUrl::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap_or_else(|_| {
            // Fallback unreachable for valid loopback URLs; avoids `unwrap`.
            SiteUrl::parse("about:blank")
                .ok()
                .into_iter()
                .next()
                .unwrap_or_else(unreachable_site_url_fallback)
        })
    }

    fn unreachable_site_url_fallback() -> SiteUrl {
        // Parse a guaranteed-valid literal without calling `unwrap`/`expect`/`panic`.
        match SiteUrl::parse("http://127.0.0.1/") {
            Ok(u) => u,
            Err(_) => std::process::exit(99),
        }
    }

    /// Keeps every core busy, below normal priority, until dropped (30 s at most).
    struct BusyPc(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl BusyPc {
        fn start() -> Self {
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let until = Instant::now() + Duration::from_secs(30);
            for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
                let stop = std::sync::Arc::clone(&stop);
                std::thread::spawn(move || {
                    // SAFETY: lowers the priority of this thread only, through its pseudo handle.
                    let _set = unsafe {
                        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL)
                    };
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) && Instant::now() < until
                    {
                        std::hint::spin_loop();
                    }
                });
            }
            Self(stop)
        }
    }

    impl Drop for BusyPc {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn create_and_load(
        h: &mut Harness,
        tab: TabId,
        target: SiteUrl,
        private: bool,
        store: StoreKey,
        r: &mut Report,
    ) -> Option<SurfaceId> {
        let surf = match h.apply(&Effect::CreateView {
            tab,
            url: Some(target),
            private,
            share_store_with: None,
            store,
        }) {
            Ok(Some(s)) => s,
            other => {
                r.check(false, &format!("CreateView({tab:?}) failed: {other:?}"));
                return None;
            }
        };
        h.place(surf);
        let done = h.wait_for(
            15_000,
            |e| matches!(e, WebEvent::LoadFinished { tab: t } if *t == tab),
        );
        r.check(done.is_some(), &format!("LoadFinished for {tab:?}"));
        Some(surf)
    }

    /// Recursively searches every file under `root` for `needles` (ASCII/UTF-8 or UTF-16LE).
    fn scan_dir_for_needles(root: &Path, needles: &[&str]) -> Vec<String> {
        let mut hits = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        let utf16_needles: Vec<(String, Vec<u8>)> = needles
            .iter()
            .map(|n| {
                let bytes: Vec<u8> = n.encode_utf16().flat_map(u16::to_le_bytes).collect();
                ((*n).to_owned(), bytes)
            })
            .collect();
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                } else if meta.is_file() && meta.len() <= 32 * 1024 * 1024 {
                    let Ok(bytes) = std::fs::read(&path) else {
                        continue;
                    };
                    for &needle in needles {
                        if bytes.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                            hits.push(format!("UTF-8 '{needle}' in {}", path.display()));
                        }
                    }
                    for (label, pat) in &utf16_needles {
                        if !pat.is_empty() && bytes.windows(pat.len()).any(|w| w == pat.as_slice())
                        {
                            hits.push(format!("UTF-16LE '{label}' in {}", path.display()));
                        }
                    }
                }
            }
        }
        hits
    }

    // ---- individual live tests ----------------------------------------------------------------

    fn run_test(name: &str, port: u16, r: &mut Report) {
        if live_work::run(name, port, r) {
            return;
        }
        if name == "prewarm_warm_spare_adopts_and_shutdown_unlocks" {
            // 1. Pre-warmed controller for `StoreKey::World` is adopted cleanly by the first tab.
            let mut h1 = match Harness::new_with_prewarm(Some(&StoreKey::World)) {
                Ok(h) => h,
                Err(e) => {
                    r.check(
                        false,
                        &format!("Harness::new_with_prewarm(World) failed: {e}"),
                    );
                    return;
                }
            };
            let wv_dir1 = h1.profile_dir.join("WebView2");
            if create_and_load(&mut h1, T1, url(port, "/"), false, StoreKey::World, r).is_some() {
                let title = h1.eval(T1, "document.title");
                r.check(
                    title.as_deref() == Ok("Home Page"),
                    &format!("prewarmed tab title: {title:?}"),
                );
                let found = h1.find(T1, "Home", false, false, FindStep::Start);
                r.check(
                    matches!(found, Ok(FindStatus { total, .. }) if total >= 1),
                    &format!("prewarmed tab native find works: {found:?}"),
                );
            }
            // Explicit shutdown unlocks `<profile>\WebView2` promptly (Issue #53).
            h1.engine.shutdown();
            let t_unlock = Instant::now();
            let mut unlocked = false;
            while t_unlock.elapsed() < Duration::from_secs(3) {
                pump_once(25);
                if std::fs::remove_dir_all(&wv_dir1).is_ok() || !wv_dir1.exists() {
                    unlocked = true;
                    break;
                }
            }
            r.check(
                unlocked,
                &format!(
                    "WebView2 folder unlocked promptly after shutdown ({} ms)",
                    t_unlock.elapsed().as_millis()
                ),
            );
            h1.shutdown();

            // 2. Mismatched pre-warmed store (`Profile(p2)`) is discarded cleanly when first tab
            //    opens on `StoreKey::World`.
            if let Ok(p2) = ProfileId::parse("p2") {
                let p2_store = StoreKey::Profile(p2);
                match Harness::new_with_prewarm(Some(&p2_store)) {
                    Ok(mut h2) => {
                        if create_and_load(
                            &mut h2,
                            T1,
                            url(port, "/second"),
                            false,
                            StoreKey::World,
                            r,
                        )
                        .is_some()
                        {
                            let title = h2.eval(T1, "document.title");
                            r.check(
                                title.as_deref() == Ok("Second Page"),
                                &format!("mismatched spare fallback title: {title:?}"),
                            );
                        }
                        h2.shutdown();
                    }
                    Err(e) => {
                        r.check(false, &format!("Harness::new_with_prewarm(p2) failed: {e}"));
                    }
                }
            }
            return;
        }

        let mut h = match Harness::new() {
            Ok(h) => h,
            Err(e) => {
                r.check(false, &format!("Harness::new failed: {e}"));
                return;
            }
        };

        match name {
            "navigate_commit_title_eval_and_back_forward" => {
                let Some(_s) =
                    create_and_load(&mut h, T1, url(port, "/"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                let title = h.eval(T1, "document.title");
                r.check(
                    title.as_deref() == Ok("Home Page"),
                    &format!("home title: {title:?}"),
                );

                let _ = h.take_events();
                let nav_ok = h
                    .apply(&Effect::Navigate {
                        tab: T1,
                        url: url(port, "/second"),
                    })
                    .is_ok();
                r.check(nav_ok, "Navigate(/second)");
                let fin = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                r.check(fin.is_some(), "LoadFinished(/second)");
                let title2 = h.eval(T1, "document.title");
                r.check(
                    title2.as_deref() == Ok("Second Page"),
                    &format!("second title: {title2:?}"),
                );

                // Back -> Home Page
                let _ = h.take_events();
                r.check(h.apply(&Effect::Back { tab: T1 }).is_ok(), "Back");
                let back_fin = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                r.check(back_fin.is_some(), "Back LoadFinished");
                let title_back = h.eval(T1, "document.title");
                r.check(
                    title_back.as_deref() == Ok("Home Page"),
                    &format!("back title: {title_back:?}"),
                );

                // Forward -> Second Page
                let _ = h.take_events();
                r.check(h.apply(&Effect::Forward { tab: T1 }).is_ok(), "Forward");
                let fwd_fin = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                r.check(fwd_fin.is_some(), "Forward LoadFinished");
                let title_fwd = h.eval(T1, "document.title");
                r.check(
                    title_fwd.as_deref() == Ok("Second Page"),
                    &format!("forward title: {title_fwd:?}"),
                );
            }

            "refused_load_emits_load_failed_before_load_finished" => {
                // Bind and immediately drop a loopback listener to obtain a guaranteed refused port.
                let closed_port = TcpListener::bind("127.0.0.1:0")
                    .and_then(|l| l.local_addr().map(|a| a.port()))
                    .unwrap_or(1);
                let bad_url = url(closed_port, "/unreachable");
                let surf = h.apply(&Effect::CreateView {
                    tab: T1,
                    url: Some(bad_url.clone()),
                    private: false,
                    share_store_with: None,
                    store: StoreKey::World,
                });
                if let Ok(Some(s)) = surf {
                    h.place(s);
                } else {
                    r.check(false, &format!("CreateView failed: {surf:?}"));
                    h.shutdown();
                    return;
                }
                let deadline = Instant::now() + Duration::from_secs(15);
                let mut saw_failed_idx = None;
                let mut saw_finished_idx = None;
                let mut seen = Vec::new();
                while Instant::now() < deadline && saw_finished_idx.is_none() {
                    pump_once(20);
                    seen.extend(h.take_events());
                    for (i, ev) in seen.iter().enumerate() {
                        if saw_failed_idx.is_none()
                            && matches!(
                                ev,
                                WebEvent::LoadFailed {
                                    tab: T1,
                                    why: LoadFailure::Refused | LoadFailure::Other,
                                    ..
                                }
                            )
                        {
                            saw_failed_idx = Some(i);
                        }
                        if matches!(ev, WebEvent::LoadFinished { tab: T1 }) {
                            saw_finished_idx = Some(i);
                        }
                    }
                }
                r.check(
                    saw_failed_idx.is_some(),
                    &format!("expected LoadFailed, got {seen:?}"),
                );
                r.check(
                    saw_finished_idx.is_some(),
                    &format!("expected LoadFinished, got {seen:?}"),
                );
                if let (Some(f), Some(fin)) = (saw_failed_idx, saw_finished_idx) {
                    r.check(
                        f < fin,
                        &format!("LoadFailed({f}) must precede LoadFinished({fin})"),
                    );
                }
            }

            "sleep_and_restore_preserves_url_and_blank_ends_load" => {
                let Some(s1) =
                    create_and_load(&mut h, T1, url(port, "/second"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                // Hide -> drops to LOW memory target; then sleep with snapshot: true.
                h.hide(s1);
                pump_once(50);
                r.check(
                    h.apply(&Effect::DestroyView {
                        tab: T1,
                        snapshot: true,
                    })
                    .is_ok(),
                    "DestroyView(snapshot: true)",
                );
                r.check(h.engine.native_view(s1).is_none(), "slept view removed");

                // Restore -> reloads /second cleanly.
                let _ = h.take_events();
                let restored = h.apply(&Effect::RestoreView { tab: T1 });
                if let Ok(Some(s2)) = restored {
                    r.check(s2 != s1, "restored view gets a fresh SurfaceId");
                    h.place(s2);
                    let fin = h.wait_for(15_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                    r.check(fin.is_some(), "restored tab emits LoadFinished");
                    let saw_commit = h.take_events().iter().any(|e| {
                        matches!(
                            e,
                            WebEvent::Committed { tab, url: u }
                                if *tab == T1 && u.as_str().ends_with("/second")
                        )
                    });
                    r.check(
                        saw_commit,
                        "restored tab emits Committed for its restored URL (clears stale failures)",
                    );
                    let title = h.eval(T1, "document.title");
                    r.check(
                        title.as_deref() == Ok("Second Page"),
                        &format!("restored title: {title:?}"),
                    );
                } else {
                    r.check(false, &format!("RestoreView failed: {restored:?}"));
                }

                // Blank tab sleep + restore -> emits LoadFinished immediately without hanging.
                let blank = h.apply(&Effect::CreateView {
                    tab: T2,
                    url: None,
                    private: false,
                    share_store_with: None,
                    store: StoreKey::World,
                });
                r.check(blank.is_ok(), "CreateView(blank)");
                r.check(
                    h.apply(&Effect::DestroyView {
                        tab: T2,
                        snapshot: true,
                    })
                    .is_ok(),
                    "DestroyView(blank, snapshot: true)",
                );
                let _ = h.take_events();
                let restored_blank = h.apply(&Effect::RestoreView { tab: T2 });
                r.check(restored_blank.is_ok(), "RestoreView(blank)");
                let fin_blank = h.wait_for(2_000, |e| *e == WebEvent::LoadFinished { tab: T2 });
                r.check(
                    fin_blank.is_some(),
                    "blank restore emits LoadFinished immediately",
                );
            }

            "private_tab_isolates_cookies_and_writes_nothing_to_disk" => {
                // 1. Normal tab sets a cookie.
                let Some(_s1) = create_and_load(
                    &mut h,
                    T1,
                    url(port, "/cookie/set"),
                    false,
                    StoreKey::World,
                    r,
                ) else {
                    h.shutdown();
                    return;
                };
                // 2. Private tab reads cookies -> must NOT see the normal tab's cookie.
                let Some(_s2) = create_and_load(
                    &mut h,
                    T2,
                    url(port, "/cookie/read"),
                    true,
                    StoreKey::World,
                    r,
                ) else {
                    h.shutdown();
                    return;
                };
                let priv_cookie = h.eval(T2, "document.getElementById('c').textContent");
                r.check(
                    priv_cookie
                        .as_deref()
                        .is_ok_and(|c| !c.contains("normal_val")),
                    &format!("private tab saw normal cookie: {priv_cookie:?}"),
                );

                // 3. Private tab visits unique sentinel URL + title, then closes.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::Navigate {
                        tab: T2,
                        url: url(port, PRIVATE_PATH),
                    })
                    .is_ok(),
                    "private navigate to sentinel",
                );
                let fin = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T2 });
                r.check(fin.is_some(), "private sentinel LoadFinished");
                let title = h.eval(T2, "document.title");
                r.check(
                    title.as_deref() == Ok(PRIVATE_TITLE),
                    &format!("private title loaded: {title:?}"),
                );
                r.check(
                    h.apply(&Effect::DestroyView {
                        tab: T2,
                        snapshot: false,
                    })
                    .is_ok(),
                    "close private tab",
                );

                // Shut down engine completely so WebView2 flushes all disk buffers, then scan the
                // entire world folder (including `WebView2\`) for zero sentinel bytes (R4).
                let profile_dir = h.profile_dir.clone();
                let dir_guard = h._dir;
                drop(h.engine);
                pump_once(100);
                // SAFETY: destroys our test-owned host window.
                let _d = unsafe { DestroyWindow(h.host_hwnd) };
                std::thread::sleep(Duration::from_millis(500));

                let hits = scan_dir_for_needles(&profile_dir, &[PRIVATE_PATH, PRIVATE_TITLE]);
                r.check(
                    hits.is_empty(),
                    &format!("R4 leak! private sentinel found on disk: {hits:?}"),
                );
                drop(dir_guard);
                return;
            }

            "distinct_profiles_isolate_cookies_and_erase_store_cleans_profile" => {
                let Ok(p2) = ProfileId::parse("p2") else {
                    r.check(false, "ProfileId::parse failed");
                    h.shutdown();
                    return;
                };
                let p2_store = StoreKey::Profile(p2);

                // World store sets `normal_val`.
                let Some(_s1) = create_and_load(
                    &mut h,
                    T1,
                    url(port, "/cookie/set"),
                    false,
                    StoreKey::World,
                    r,
                ) else {
                    h.shutdown();
                    return;
                };
                // Profile p2 reads cookies -> must NOT see `normal_val`, then sets `p2_val`.
                let Some(_s2) = create_and_load(
                    &mut h,
                    T2,
                    url(port, "/cookie/read"),
                    false,
                    p2_store.clone(),
                    r,
                ) else {
                    h.shutdown();
                    return;
                };
                let p2_before = h.eval(T2, "document.getElementById('c').textContent");
                r.check(
                    p2_before
                        .as_deref()
                        .is_ok_and(|c| !c.contains("normal_val")),
                    &format!("p2 saw world cookie: {p2_before:?}"),
                );
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::Navigate {
                        tab: T2,
                        url: url(port, "/cookie/set-p2"),
                    })
                    .is_ok(),
                    "p2 set cookie",
                );
                r.check(
                    h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T2 })
                        .is_some(),
                    "p2 set-p2 LoadFinished",
                );

                // World tab reads cookies -> sees `normal_val`, NOT `p2_val`.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::Navigate {
                        tab: T1,
                        url: url(port, "/cookie/read"),
                    })
                    .is_ok(),
                    "world read cookie",
                );
                r.check(
                    h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 })
                        .is_some(),
                    "world read LoadFinished",
                );
                let world_cookie = h.eval(T1, "document.getElementById('c').textContent");
                r.check(
                    world_cookie
                        .as_deref()
                        .is_ok_and(|c| c.contains("normal_val") && !c.contains("p2_val")),
                    &format!("world cookie isolation: {world_cookie:?}"),
                );

                // EraseStore(World) must return Err; EraseStore(p2) succeeds.
                r.check(
                    h.apply(&Effect::EraseStore {
                        key: StoreKey::World,
                    })
                    .is_err(),
                    "EraseStore(World) refused",
                );
                r.check(
                    h.apply(&Effect::EraseStore { key: p2_store }).is_ok(),
                    "EraseStore(p2) succeeds",
                );
            }

            "kill_content_crashes_and_reloads_cleanly" => {
                let Some(_s1) =
                    create_and_load(&mut h, T1, url(port, "/"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::KillContentForTest { tab: T1 }).is_ok(),
                    "KillContentForTest",
                );
                let crashed = h.wait_for(10_000, |e| *e == WebEvent::ContentCrashed { tab: T1 });
                r.check(crashed.is_some(), "Page.crash -> WebEvent::ContentCrashed");

                // Single automatic reload recovers cleanly on the same view (R5).
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::Reload { tab: T1 }).is_ok(),
                    "Reload after crash",
                );
                let recovered = h.wait_for(15_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                r.check(recovered.is_some(), "Reload after crash emits LoadFinished");
                let title = h.eval(T1, "document.title");
                r.check(
                    title.as_deref() == Ok("Home Page"),
                    &format!("recovered title: {title:?}"),
                );
            }

            "dialogs_alert_confirm_prompt_and_opaque_frame" => {
                let Some(_s1) =
                    create_and_load(&mut h, T1, url(port, "/dialogs"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };

                // 1. alert()
                let _ = h.take_events();
                let _ = h.apply(&Effect::Eval {
                    tab: T1,
                    script: "setTimeout(() => window.runAlert(), 0); 'ok'".to_owned(),
                    reply: ReplyId(9001),
                    max_units: MAX_EVAL,
                });
                let alert_ev = h.wait_for(10_000, |e| {
                    matches!(
                        e,
                        WebEvent::Dialog {
                            tab: T1,
                            kind: DialogKind::Alert { .. },
                            ..
                        }
                    )
                });
                if let Some(WebEvent::Dialog {
                    id,
                    kind: DialogKind::Alert { message },
                    ..
                }) = alert_ev
                {
                    r.check(message == "hello-alert", &format!("alert msg: {message}"));
                    r.check(
                        h.apply(&Effect::AnswerDialog {
                            id,
                            answer: DialogAnswer::Accept,
                        })
                        .is_ok(),
                        "AnswerDialog(alert)",
                    );
                } else {
                    r.check(false, &format!("expected Alert dialog, got {alert_ev:?}"));
                }
                let alert_done = h.eval(T1, "String(window.alertDone)");
                r.check(
                    alert_done.as_deref() == Ok("true"),
                    &format!("alertDone: {alert_done:?}"),
                );

                // 2. confirm() -> Cancel -> false
                let _ = h.take_events();
                let _ = h.apply(&Effect::Eval {
                    tab: T1,
                    script: "setTimeout(() => window.runConfirm(), 0); 'ok'".to_owned(),
                    reply: ReplyId(9002),
                    max_units: MAX_EVAL,
                });
                let confirm_ev = h.wait_for(10_000, |e| {
                    matches!(
                        e,
                        WebEvent::Dialog {
                            tab: T1,
                            kind: DialogKind::Confirm { .. },
                            ..
                        }
                    )
                });
                if let Some(WebEvent::Dialog { id, .. }) = confirm_ev {
                    r.check(
                        h.apply(&Effect::AnswerDialog {
                            id,
                            answer: DialogAnswer::Cancel,
                        })
                        .is_ok(),
                        "AnswerDialog(confirm cancel)",
                    );
                } else {
                    r.check(
                        false,
                        &format!("expected Confirm dialog, got {confirm_ev:?}"),
                    );
                }
                let confirm_res = h.eval(T1, "String(window.confirmRes)");
                r.check(
                    confirm_res.as_deref() == Ok("false"),
                    &format!("confirmRes: {confirm_res:?}"),
                );

                // 3. prompt() -> Text("emblem-win")
                let _ = h.take_events();
                let _ = h.apply(&Effect::Eval {
                    tab: T1,
                    script: "setTimeout(() => window.runPrompt(), 0); 'ok'".to_owned(),
                    reply: ReplyId(9003),
                    max_units: MAX_EVAL,
                });
                let prompt_ev = h.wait_for(10_000, |e| {
                    matches!(
                        e,
                        WebEvent::Dialog {
                            tab: T1,
                            kind: DialogKind::Prompt { .. },
                            ..
                        }
                    )
                });
                if let Some(WebEvent::Dialog {
                    id,
                    kind: DialogKind::Prompt { default, .. },
                    ..
                }) = prompt_ev
                {
                    r.check(
                        default == "default-val",
                        &format!("prompt default: {default}"),
                    );
                    r.check(
                        h.apply(&Effect::AnswerDialog {
                            id,
                            answer: DialogAnswer::Text("emblem-win".to_owned()),
                        })
                        .is_ok(),
                        "AnswerDialog(prompt)",
                    );
                } else {
                    r.check(false, &format!("expected Prompt dialog, got {prompt_ev:?}"));
                }
                let prompt_res = h.eval(T1, "String(window.promptRes)");
                r.check(
                    prompt_res.as_deref() == Ok("emblem-win"),
                    &format!("promptRes: {prompt_res:?}"),
                );

                // 4. Opaque sandboxed srcdoc iframe -> dialog must NOT be shown.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::Navigate {
                        tab: T1,
                        url: url(port, "/opaque-prompt"),
                    })
                    .is_ok(),
                    "Navigate(/opaque-prompt)",
                );
                r.check(
                    h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 })
                        .is_some(),
                    "opaque-prompt LoadFinished",
                );
                h.pump_for(300);
                let stray_dialog = h
                    .take_events()
                    .into_iter()
                    .any(|e| matches!(e, WebEvent::Dialog { .. }));
                r.check(!stray_dialog, "opaque srcdoc iframe never shows Dialog");
            }

            "basic_auth_round_trip" => {
                let surf = h.apply(&Effect::CreateView {
                    tab: T1,
                    url: Some(url(port, "/basic-auth")),
                    private: false,
                    share_store_with: None,
                    store: StoreKey::World,
                });
                if let Ok(Some(s)) = surf {
                    h.place(s);
                } else {
                    r.check(false, &format!("CreateView failed: {surf:?}"));
                    h.shutdown();
                    return;
                }
                let auth_ev = h.wait_for(15_000, |e| {
                    matches!(
                        e,
                        WebEvent::Dialog {
                            tab: T1,
                            kind: DialogKind::BasicAuth { .. },
                            ..
                        }
                    )
                });
                if let Some(WebEvent::Dialog {
                    id,
                    kind: DialogKind::BasicAuth { realm, host },
                    ..
                }) = auth_ev
                {
                    r.check(realm == "EmblemTest", &format!("realm: {realm}"));
                    r.check(host == "127.0.0.1", &format!("host: {host}"));
                    let _ = h.take_events();
                    r.check(
                        h.apply(&Effect::AnswerDialog {
                            id,
                            answer: DialogAnswer::Credentials {
                                user: "alice".to_owned(),
                                password: Secret::new("secret"),
                            },
                        })
                        .is_ok(),
                        "AnswerDialog(BasicAuth)",
                    );
                } else {
                    r.check(
                        false,
                        &format!("expected BasicAuth dialog, got {auth_ev:?}"),
                    );
                    h.shutdown();
                    return;
                }
                let fin = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                r.check(fin.is_some(), "LoadFinished after BasicAuth");
                let body = h.eval(T1, "document.body.textContent.trim()");
                if body.as_deref() != Ok("AUTH_OK") {
                    let href = h.eval(T1, "location.href");
                    let rest = h.take_events();
                    r.check(
                        false,
                        &format!("auth body: {body:?}, href={href:?}, events={rest:?}"),
                    );
                } else {
                    r.check(true, "auth body == AUTH_OK");
                }
            }

            "popup_without_gesture_blocked_and_with_gesture_adopted_and_closes" => {
                // 1. Page calls `window.open` on load with no user gesture -> surface: None, gesture: false.
                let surf = h.apply(&Effect::CreateView {
                    tab: T1,
                    url: Some(url(port, "/popup-onload")),
                    private: false,
                    share_store_with: None,
                    store: StoreKey::World,
                });
                if let Ok(Some(s)) = surf {
                    h.place(s);
                } else {
                    r.check(false, &format!("CreateView failed: {surf:?}"));
                    h.shutdown();
                    return;
                }
                let blocked =
                    h.wait_for(15_000, |e| matches!(e, WebEvent::Opened { opener: T1, .. }));
                r.check(
                    matches!(
                        blocked,
                        Some(WebEvent::Opened {
                            opener: T1,
                            surface: None,
                            gesture: false,
                            ..
                        })
                    ),
                    &format!("expected blocked popup without gesture, got {blocked:?}"),
                );
                let _ = h.wait_for(5_000, |e| *e == WebEvent::LoadFinished { tab: T1 });

                // 2. Navigate to `/popup-host`, mark GestureForTest -> pending popup surface + AdoptView + CloseRequested.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::Navigate {
                        tab: T1,
                        url: url(port, "/popup-host"),
                    })
                    .is_ok(),
                    "Navigate(/popup-host)",
                );
                r.check(
                    h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 })
                        .is_some(),
                    "popup-host LoadFinished",
                );
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::GestureForTest { tab: T1 }).is_ok(),
                    "GestureForTest",
                );
                let _ = h.eval(T1, "window.openChild()");
                let opened =
                    h.wait_for(10_000, |e| matches!(e, WebEvent::Opened { opener: T1, .. }));
                let Some(WebEvent::Opened {
                    surface: Some(popup_surface),
                    gesture: true,
                    ..
                }) = opened
                else {
                    r.check(
                        false,
                        &format!("expected pending popup surface, got {opened:?}"),
                    );
                    h.shutdown();
                    return;
                };
                r.check(true, "Opened with pending surface");

                // 3. AdoptView -> child page loads -> window.close() -> CloseRequested.
                let adopted = h.apply(&Effect::AdoptView {
                    tab: T2,
                    surface: popup_surface,
                });
                r.check(
                    adopted == Ok(Some(popup_surface)),
                    &format!("AdoptView: {adopted:?}"),
                );
                h.place(popup_surface);
                let child_fin = h.wait_for(15_000, |e| *e == WebEvent::LoadFinished { tab: T2 });
                r.check(child_fin.is_some(), "adopted popup LoadFinished");
                let child_title = h.eval(T2, "document.title");
                r.check(
                    child_title.as_deref() == Ok("Popup Child"),
                    &format!("popup title: {child_title:?}"),
                );

                let _ = h.take_events();
                let _ = h.eval(T2, "window.closeSelf()");
                let close_req = h.wait_for(10_000, |e| *e == WebEvent::CloseRequested { tab: T2 });
                r.check(close_req.is_some(), "window.close() -> CloseRequested");
            }

            "allowed_site_popup_and_external_mailto_scheme" => {
                // Allow `127.0.0.1` -> gestureless `/popup-onload` gets a live pending surface!
                let mut sites = BTreeSet::new();
                sites.insert("127.0.0.1".to_owned());
                h.engine.set_popup_sites(&sites);

                let surf = h.apply(&Effect::CreateView {
                    tab: T1,
                    url: Some(url(port, "/popup-onload")),
                    private: false,
                    share_store_with: None,
                    store: StoreKey::World,
                });
                if let Ok(Some(s)) = surf {
                    h.place(s);
                } else {
                    r.check(false, &format!("CreateView failed: {surf:?}"));
                    h.shutdown();
                    return;
                }
                let opened =
                    h.wait_for(15_000, |e| matches!(e, WebEvent::Opened { opener: T1, .. }));
                if let Some(WebEvent::Opened {
                    surface: Some(surf),
                    gesture: false,
                    ..
                }) = opened
                {
                    r.check(true, "allowed site opened pending surface without gesture");
                    r.check(
                        h.apply(&Effect::RejectView { surface: surf }).is_ok(),
                        "RejectView cleans up pending surface",
                    );
                } else {
                    r.check(
                        false,
                        &format!("expected allowed-site pending surface, got {opened:?}"),
                    );
                }
                let _ = h.wait_for(5_000, |e| *e == WebEvent::LoadFinished { tab: T1 });

                // External mailto: scheme -> ExternalScheme (never navigated inside WebView2).
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::Navigate {
                        tab: T1,
                        url: url(port, "/popup-host"),
                    })
                    .is_ok(),
                    "Navigate(/popup-host)",
                );
                r.check(
                    h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 })
                        .is_some(),
                    "popup-host LoadFinished",
                );
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::GestureForTest { tab: T1 }).is_ok(),
                    "GestureForTest for mailto",
                );
                let _ = h.eval(T1, "window.openMail()");
                let ext = h.wait_for(10_000, |e| {
                    matches!(e, WebEvent::ExternalScheme { tab: T1, .. })
                });
                r.check(
                    matches!(
                        ext,
                        Some(WebEvent::ExternalScheme {
                            tab: T1,
                            ref url,
                            gesture: true
                        }) if url.scheme() == "mailto"
                    ),
                    &format!("expected ExternalScheme(mailto, gesture: true), got {ext:?}"),
                );
                // Avoid unused-constant warning on T3 while keeping consistent tab constants.
                let _ = T3;
            }

            "warm_new_tab_and_guard_survives_panic" => {
                // Warm up the shared WebView2 environment with tab 1.
                let Some(_s1) =
                    create_and_load(&mut h, T1, url(port, "/"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                // Measure warm new-tab `CreateView` (sync return) and end-to-end `LoadFinished`.
                let _ = h.take_events();
                let t0 = Instant::now();
                let s2 = h.apply(&Effect::CreateView {
                    tab: T2,
                    url: Some(url(port, "/second")),
                    private: false,
                    share_store_with: None,
                    store: StoreKey::World,
                });
                let create_us = t0.elapsed().as_micros();
                if let Ok(Some(surf)) = s2 {
                    h.place(surf);
                    let fin = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T2 });
                    let total_ms = t0.elapsed().as_millis();
                    println!(
                        "  warm new tab: CreateView={create_us} us, LoadFinished={total_ms} ms"
                    );
                    r.check(fin.is_some(), "warm new tab LoadFinished");
                } else {
                    r.check(false, &format!("warm CreateView failed: {s2:?}"));
                }

                // Prove R5: `wv::guard` catches an unwinding callback cleanly and the live view
                // keeps evaluating JS afterwards.
                let caught: u32 = wv::guard(|| {
                    std::panic::resume_unwind(Box::new("simulated COM callback panic"));
                });
                r.check(caught == 0, "wv::guard caught unwind and returned default");
                let alive = h.eval(T2, "document.title");
                r.check(
                    alive.as_deref() == Ok("Second Page"),
                    &format!("live WebView2 survived guarded panic: {alive:?}"),
                );
            }

            "find_on_page_counts_steps_modes_and_clears" => {
                let Some(_s1) = create_and_load(
                    &mut h,
                    T1,
                    url(port, "/find-page"),
                    false,
                    StoreKey::World,
                    r,
                ) else {
                    h.shutdown();
                    return;
                };

                // 1. Plain case-insensitive substring search: 5 matches (`alpha`, `Alpha`,
                //    `alphabet`, `alpha-one`, `ALPHA`).
                let s0 = h.find(T1, "alpha", false, false, FindStep::Start);
                r.check(
                    s0 == Ok(FindStatus {
                        index: 1,
                        total: 5,
                        capped: false,
                    }),
                    &format!("find Start('alpha'): {s0:?}"),
                );
                let s1 = h.find(T1, "alpha", false, false, FindStep::Next);
                r.check(
                    s1 == Ok(FindStatus {
                        index: 2,
                        total: 5,
                        capped: false,
                    }),
                    &format!("find Next -> 2/5: {s1:?}"),
                );
                let s2 = h.find(T1, "alpha", false, false, FindStep::Next);
                r.check(
                    s2 == Ok(FindStatus {
                        index: 3,
                        total: 5,
                        capped: false,
                    }),
                    &format!("find Next -> 3/5: {s2:?}"),
                );
                let s_prev = h.find(T1, "alpha", false, false, FindStep::Prev);
                r.check(
                    s_prev
                        == Ok(FindStatus {
                            index: 2,
                            total: 5,
                            capped: false,
                        }),
                    &format!("find Prev -> 2/5: {s_prev:?}"),
                );

                // 2. Case-sensitive: 3 matches (`alpha`, `alphabet`, `alpha-one`).
                let cs = h.find(T1, "alpha", true, false, FindStep::Start);
                r.check(
                    cs == Ok(FindStatus {
                        index: 1,
                        total: 3,
                        capped: false,
                    }),
                    &format!("find case-sensitive: {cs:?}"),
                );

                // 3. Whole-word (case-insensitive): 4 matches (`alpha`, `Alpha`, `alpha-one`, `ALPHA`).
                let ww = h.find(T1, "alpha", false, true, FindStep::Start);
                r.check(
                    ww == Ok(FindStatus {
                        index: 1,
                        total: 4,
                        capped: false,
                    }),
                    &format!("find whole-word: {ww:?}"),
                );

                // 4. Case-sensitive + whole-word: 2 matches (`alpha`, `alpha-one`), plus wrap-around.
                let both = h.find(T1, "alpha", true, true, FindStep::Start);
                r.check(
                    both == Ok(FindStatus {
                        index: 1,
                        total: 2,
                        capped: false,
                    }),
                    &format!("find case+word: {both:?}"),
                );
                let both_2 = h.find(T1, "alpha", true, true, FindStep::Next);
                r.check(
                    both_2
                        == Ok(FindStatus {
                            index: 2,
                            total: 2,
                            capped: false,
                        }),
                    &format!("find case+word Next -> 2/2: {both_2:?}"),
                );
                let both_wrap = h.find(T1, "alpha", true, true, FindStep::Next);
                r.check(
                    both_wrap
                        == Ok(FindStatus {
                            index: 1,
                            total: 2,
                            capped: false,
                        }),
                    &format!("find case+word wrap -> 1/2: {both_wrap:?}"),
                );

                // 5. No match -> FindStatus::NONE.
                let miss = h.find(T1, "no-such-term-xyz", false, false, FindStep::Start);
                r.check(
                    miss == Ok(FindStatus::NONE),
                    &format!("find miss -> NONE: {miss:?}"),
                );

                // 6. FindEnd clears active search cleanly and a fresh search works afterwards.
                r.check(
                    h.apply(&Effect::FindEnd { tab: T1 }).is_ok(),
                    "Effect::FindEnd succeeds",
                );
                let beta = h.find(T1, "beta", false, false, FindStep::Start);
                r.check(
                    beta == Ok(FindStatus {
                        index: 1,
                        total: 1,
                        capped: false,
                    }),
                    &format!("find after FindEnd ('beta'): {beta:?}"),
                );
                // Stepping on a single-match query must reply promptly with 1/1 without hanging.
                let beta_next = h.find(T1, "beta", false, false, FindStep::Next);
                r.check(
                    beta_next
                        == Ok(FindStatus {
                            index: 1,
                            total: 1,
                            capped: false,
                        }),
                    &format!("find Next on single match ('beta'): {beta_next:?}"),
                );

                // 7. Cross-document navigation clears previous find state cleanly.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::Navigate {
                        tab: T1,
                        url: url(port, "/second"),
                    })
                    .is_ok(),
                    "Navigate(/second) during find",
                );
                r.check(
                    h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 })
                        .is_some(),
                    "LoadFinished(/second)",
                );
                let on_second_miss = h.find(T1, "alpha", false, false, FindStep::Start);
                r.check(
                    on_second_miss == Ok(FindStatus::NONE),
                    &format!("find 'alpha' on /second -> NONE: {on_second_miss:?}"),
                );
                let on_second_hit = h.find(T1, "Second", true, true, FindStep::Start);
                r.check(
                    on_second_hit
                        == Ok(FindStatus {
                            index: 1,
                            total: 1,
                            capped: false,
                        }),
                    &format!("find 'Second' on /second -> 1/1: {on_second_hit:?}"),
                );
                r.check(
                    h.apply(&Effect::FindEnd { tab: T1 }).is_ok(),
                    "final FindEnd succeeds",
                );
            }

            "page_zoom_scales_and_resets_factor" => {
                let Some(_s1) =
                    create_and_load(&mut h, T1, url(port, "/"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };

                let base_w: f64 = h
                    .eval(T1, "String(window.innerWidth)")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                let base_dpr: f64 = h
                    .eval(T1, "String(window.devicePixelRatio)")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                r.check(base_w > 100.0, &format!("baseline innerWidth={base_w}"));
                r.check(base_dpr > 0.0, &format!("baseline dpr={base_dpr}"));

                // 200% zoom -> CSS viewport width halves, DPR doubles.
                r.check(
                    h.apply(&Effect::SetPageZoom {
                        tab: T1,
                        permille: 2000,
                    })
                    .is_ok(),
                    "SetPageZoom(2000)",
                );
                h.pump_for(150);
                let w200: f64 = h
                    .eval(T1, "String(window.innerWidth)")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                let dpr200: f64 = h
                    .eval(T1, "String(window.devicePixelRatio)")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                r.check(
                    w200 > 0.0 && w200 <= base_w * 0.6,
                    &format!("200% zoom halves innerWidth: base={base_w}, zoomed={w200}"),
                );
                r.check(
                    dpr200 >= base_dpr * 1.8,
                    &format!("200% zoom doubles dpr: base={base_dpr}, zoomed={dpr200}"),
                );

                // 50% zoom -> CSS viewport width roughly doubles.
                r.check(
                    h.apply(&Effect::SetPageZoom {
                        tab: T1,
                        permille: 500,
                    })
                    .is_ok(),
                    "SetPageZoom(500)",
                );
                h.pump_for(150);
                let w50: f64 = h
                    .eval(T1, "String(window.innerWidth)")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                r.check(
                    w50 >= base_w * 1.6,
                    &format!("50% zoom widens innerWidth: base={base_w}, zoomed={w50}"),
                );

                // Reset to 100% -> matches baseline within 2 px.
                r.check(
                    h.apply(&Effect::SetPageZoom {
                        tab: T1,
                        permille: 1000,
                    })
                    .is_ok(),
                    "SetPageZoom(1000)",
                );
                h.pump_for(150);
                let w100: f64 = h
                    .eval(T1, "String(window.innerWidth)")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0.0);
                r.check(
                    (w100 - base_w).abs() <= 2.0,
                    &format!("100% zoom restores baseline: base={base_w}, restored={w100}"),
                );
            }

            "downloads_trusted_collision_disposition_and_seed" => {
                let Some(_s1) =
                    create_and_load(&mut h, T1, url(port, "/"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                let dl_dir = h.engine.downloads_dir().to_path_buf();

                // 1. First trusted `StartDownload` -> saves `report.bin` inside world's Downloads dir.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::StartDownload {
                        tab: T1,
                        url: url(port, "/dl/report.bin"),
                    })
                    .is_ok(),
                    "StartDownload(report.bin #1)",
                );
                let started1 = h.wait_for(15_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T1, .. })
                });
                let Some(WebEvent::DownloadStarted {
                    id: id1,
                    name: name1,
                    path: path1,
                    ..
                }) = started1
                else {
                    r.check(
                        false,
                        &format!("expected DownloadStarted #1, got {started1:?}"),
                    );
                    h.shutdown();
                    return;
                };
                r.check(id1 == DownloadId(1), &format!("id1={id1:?}"));
                r.check(name1 == "report.bin", &format!("name1={name1}"));
                r.check(
                    Path::new(&path1).parent() == Some(dl_dir.as_path()),
                    &format!("path1 inside downloads dir: {path1}"),
                );
                let fin1 = h.wait_for(15_000, |e| *e == WebEvent::DownloadFinished { id: id1 });
                r.check(fin1.is_some(), "DownloadFinished #1");
                let bytes1 = std::fs::read(&path1).unwrap_or_default();
                r.check(
                    bytes1.len() == 4096
                        && bytes1.first() == Some(&0)
                        && bytes1.get(250) == Some(&250),
                    &format!("file #1 bytes len={}", bytes1.len()),
                );
                // Ensure converting navigation to download emitted no bogus LoadFailed.
                let evs = h.take_events();
                let bogus_fail: Vec<_> = evs
                    .iter()
                    .filter(|e| matches!(e, WebEvent::LoadFailed { .. }))
                    .collect();
                r.check(
                    bogus_fail.is_empty(),
                    &format!("no bogus LoadFailed on download navigation: {bogus_fail:?}"),
                );

                // 2. Second download of same filename picks `report (2).bin`, never overwrites.
                r.check(
                    h.apply(&Effect::StartDownload {
                        tab: T1,
                        url: url(port, "/dl/report.bin"),
                    })
                    .is_ok(),
                    "StartDownload(report.bin #2)",
                );
                let started2 = h.wait_for(15_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T1, .. })
                });
                if let Some(WebEvent::DownloadStarted {
                    id: id2,
                    name: name2,
                    path: path2,
                    ..
                }) = started2
                {
                    r.check(
                        name2 == "report (2).bin",
                        &format!("collision name2={name2}"),
                    );
                    r.check(path2 != path1, "collision picked distinct path");
                    r.check(
                        h.wait_for(15_000, |e| *e == WebEvent::DownloadFinished { id: id2 })
                            .is_some(),
                        "DownloadFinished #2",
                    );
                    r.check(
                        std::fs::read(&path2).map_or(0, |b| b.len()) == 4096,
                        "collision file #2 has full 4096 bytes",
                    );
                } else {
                    r.check(
                        false,
                        &format!("expected DownloadStarted #2, got {started2:?}"),
                    );
                }

                // 3. `seed_download_ids` raises counter and never lowers it; Content-Disposition
                //    path traversal (`../../safe-custom.txt`) sanitizes to `safe-custom.txt`.
                h.engine.seed_download_ids(100);
                h.engine.seed_download_ids(5);
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::StartDownload {
                        tab: T1,
                        url: url(port, "/dl/custom"),
                    })
                    .is_ok(),
                    "StartDownload(/dl/custom)",
                );
                let started3 = h.wait_for(15_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T1, .. })
                });
                if let Some(WebEvent::DownloadStarted {
                    id: id3,
                    name: name3,
                    path: path3,
                    ..
                }) = started3
                {
                    r.check(id3 == DownloadId(100), &format!("seeded id3={id3:?}"));
                    r.check(
                        name3 == "safe-custom.txt",
                        &format!("sanitized name3={name3}"),
                    );
                    r.check(
                        Path::new(&path3).parent() == Some(dl_dir.as_path()),
                        &format!("traversal stayed in downloads dir: {path3}"),
                    );
                    r.check(
                        h.wait_for(15_000, |e| *e == WebEvent::DownloadFinished { id: id3 })
                            .is_some(),
                        "DownloadFinished #3",
                    );
                    r.check(
                        std::fs::read(&path3).as_deref().ok()
                            == Some(b"CUSTOM_PAYLOAD_OK".as_slice()),
                        "custom file bytes match",
                    );
                } else {
                    r.check(
                        false,
                        &format!("expected DownloadStarted #3, got {started3:?}"),
                    );
                }
                r.check(
                    h.engine.downloads_held() == 0,
                    &format!(
                        "all finished downloads dropped: held={}",
                        h.engine.downloads_held()
                    ),
                );
            }

            "downloads_untrusted_dialog_allow_privacy_and_gesture" => {
                let Some(_s1) =
                    create_and_load(&mut h, T1, url(port, "/dl/host"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };

                // 1. Script-driven drive-by download with no gesture -> DialogKind::Download;
                //    Cancel prevents any DownloadStarted or file on disk.
                let _ = h.take_events();
                let _ = h.eval(T1, "window.startDriveBy(); 'ok'");
                let dlg1 = h.wait_for(10_000, |e| {
                    matches!(
                        e,
                        WebEvent::Dialog {
                            tab: T1,
                            kind: DialogKind::Download { .. },
                            ..
                        }
                    )
                });
                if let Some(WebEvent::Dialog {
                    id,
                    kind: DialogKind::Download { site, name },
                    ..
                }) = dlg1
                {
                    r.check(site == "127.0.0.1", &format!("dialog site={site}"));
                    r.check(name == "report.bin", &format!("dialog name={name}"));
                    r.check(
                        h.apply(&Effect::AnswerDialog {
                            id,
                            answer: DialogAnswer::Cancel,
                        })
                        .is_ok(),
                        "AnswerDialog(Download Cancel)",
                    );
                } else {
                    let rest = h.take_events();
                    r.check(
                        false,
                        &format!("expected Download dialog #1, got {dlg1:?}; events={rest:?}"),
                    );
                    h.shutdown();
                    return;
                }
                h.pump_for(300);
                let any_started = h
                    .take_events()
                    .into_iter()
                    .any(|e| matches!(e, WebEvent::DownloadStarted { .. }));
                r.check(
                    !any_started,
                    "cancelled download never emitted DownloadStarted",
                );
                r.check(
                    h.engine.downloads_held() == 0,
                    &format!(
                        "cancelled download dropped: held={}",
                        h.engine.downloads_held()
                    ),
                );

                // 2. GestureForTest + `<a download>` click -> trusted, downloads without dialog.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::GestureForTest { tab: T1 }).is_ok(),
                    "GestureForTest before <a download>",
                );
                let _ = h.eval(T1, "window.clickDownload(); 'ok'");
                let g_start = h.wait_for(10_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T1, .. })
                });
                if let Some(WebEvent::DownloadStarted { id, .. }) = g_start {
                    r.check(true, "gesture download started without dialog");
                    r.check(
                        h.wait_for(10_000, |e| *e == WebEvent::DownloadFinished { id })
                            .is_some(),
                        "gesture download finished",
                    );
                } else {
                    r.check(
                        false,
                        &format!("expected gesture DownloadStarted, got {g_start:?}"),
                    );
                }

                // 3. Untrusted drive-by -> Accept -> downloads AND remembers site for normal tabs.
                let _ = h.take_events();
                let _ = h.eval(T1, "window.startDriveBy(); 'ok'");
                let dlg2 = h.wait_for(10_000, |e| {
                    matches!(
                        e,
                        WebEvent::Dialog {
                            tab: T1,
                            kind: DialogKind::Download { .. },
                            ..
                        }
                    )
                });
                if let Some(WebEvent::Dialog { id, .. }) = dlg2 {
                    r.check(
                        h.apply(&Effect::AnswerDialog {
                            id,
                            answer: DialogAnswer::Accept,
                        })
                        .is_ok(),
                        "AnswerDialog(Download Accept)",
                    );
                } else {
                    r.check(false, &format!("expected Download dialog #2, got {dlg2:?}"));
                    h.shutdown();
                    return;
                }
                let a_start = h.wait_for(10_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T1, .. })
                });
                if let Some(WebEvent::DownloadStarted { id, .. }) = a_start {
                    r.check(
                        h.wait_for(10_000, |e| *e == WebEvent::DownloadFinished { id })
                            .is_some(),
                        "accepted download finished",
                    );
                } else {
                    r.check(
                        false,
                        &format!("expected accepted DownloadStarted, got {a_start:?}"),
                    );
                }

                // 4. Subsequent drive-by on same site in normal tab proceeds without asking.
                let _ = h.take_events();
                let _ = h.eval(T1, "window.startDriveBy(); 'ok'");
                let repeat_start = h.wait_for(10_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T1, .. })
                });
                if let Some(WebEvent::DownloadStarted { id, .. }) = repeat_start {
                    r.check(true, "remembered site downloaded without re-asking");
                    let _ = h.wait_for(10_000, |e| *e == WebEvent::DownloadFinished { id });
                } else {
                    r.check(
                        false,
                        &format!("expected repeat DownloadStarted, got {repeat_start:?}"),
                    );
                }

                // 5. Private tab on the same site MUST still ask (R4 privacy partition).
                let Some(_s2) =
                    create_and_load(&mut h, T2, url(port, "/dl/host"), true, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                let _ = h.take_events();
                let _ = h.eval(T2, "window.startDriveBy(); 'ok'");
                let priv_dlg = h.wait_for(10_000, |e| {
                    matches!(
                        e,
                        WebEvent::Dialog {
                            tab: T2,
                            kind: DialogKind::Download { .. },
                            ..
                        }
                    )
                });
                if let Some(WebEvent::Dialog { id, .. }) = priv_dlg {
                    r.check(true, "private tab still asked (R4 privacy partition)");
                    let _ = h.apply(&Effect::AnswerDialog {
                        id,
                        answer: DialogAnswer::Cancel,
                    });
                } else {
                    r.check(
                        false,
                        &format!("expected private tab Download dialog, got {priv_dlg:?}"),
                    );
                }
            }

            "downloads_progress_pause_resume_cancel_and_erase_store" => {
                let Some(_s1) =
                    create_and_load(&mut h, T1, url(port, "/"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };

                // 1. WatchDownloads(true) + StartDownload(/dl/slow) -> Progress + Pause + Resume -> Finished.
                r.check(
                    h.apply(&Effect::WatchDownloads { on: true }).is_ok(),
                    "WatchDownloads(true)",
                );
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::StartDownload {
                        tab: T1,
                        url: url(port, "/dl/slow"),
                    })
                    .is_ok(),
                    "StartDownload(/dl/slow #1)",
                );
                let started = h.wait_for(15_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T1, .. })
                });
                let Some(WebEvent::DownloadStarted {
                    id: id1,
                    path: path1,
                    ..
                }) = started
                else {
                    r.check(
                        false,
                        &format!("expected slow DownloadStarted #1, got {started:?}"),
                    );
                    h.shutdown();
                    return;
                };

                let prog = h.wait_for(10_000, |e| {
                    matches!(
                        e,
                        WebEvent::DownloadProgress {
                            id,
                            done,
                            total: Some(131_072),
                        } if *id == id1 && *done > 0
                    )
                });
                r.check(
                    prog.is_some(),
                    &format!("received DownloadProgress: {prog:?}"),
                );

                // Pause mid-transfer -> must stay held and NOT emit DownloadFailed.
                r.check(
                    h.apply(&Effect::PauseDownload { id: id1 }).is_ok(),
                    "PauseDownload(#1)",
                );
                h.pump_for(400);
                let failed_on_pause = h
                    .take_events()
                    .into_iter()
                    .any(|e| matches!(e, WebEvent::DownloadFailed { id, .. } if id == id1));
                r.check(!failed_on_pause, "PauseDownload emitted no DownloadFailed");
                r.check(
                    h.engine.downloads_held() == 1,
                    &format!(
                        "paused download remains held: {}",
                        h.engine.downloads_held()
                    ),
                );

                // Resume -> completes with exact 131_072 bytes.
                r.check(
                    h.apply(&Effect::ResumeDownload { id: id1 }).is_ok(),
                    "ResumeDownload(#1)",
                );
                let fin1 = h.wait_for(15_000, |e| *e == WebEvent::DownloadFinished { id: id1 });
                r.check(fin1.is_some(), "resumed slow download finished");
                let bytes1 = std::fs::read(&path1).unwrap_or_default();
                r.check(
                    bytes1.len() == 131_072,
                    &format!("resumed file size={}", bytes1.len()),
                );

                // 2. CancelDownload mid-stream -> stops cleanly, removes partial file, held == 0.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::StartDownload {
                        tab: T1,
                        url: url(port, "/dl/slow"),
                    })
                    .is_ok(),
                    "StartDownload(/dl/slow #2 for cancel)",
                );
                let started2 = h.wait_for(15_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T1, .. })
                });
                if let Some(WebEvent::DownloadStarted {
                    id: id2,
                    path: path2,
                    ..
                }) = started2
                {
                    let _ = h.wait_for(5_000, |e| {
                        matches!(e, WebEvent::DownloadProgress { id, done, .. } if *id == id2 && *done > 0)
                    });
                    r.check(
                        h.apply(&Effect::CancelDownload { id: id2 }).is_ok(),
                        "CancelDownload(#2)",
                    );
                    h.pump_for(300);
                    r.check(
                        h.engine.downloads_held() == 0,
                        &format!(
                            "cancelled download dropped: held={}",
                            h.engine.downloads_held()
                        ),
                    );
                    r.check(
                        !Path::new(&path2).exists(),
                        &format!("cancelled partial file removed: {path2}"),
                    );
                } else {
                    r.check(
                        false,
                        &format!("expected slow DownloadStarted #2, got {started2:?}"),
                    );
                }

                // 3. EraseStore cancels downloads belonging to that store (leaving World unaffected).
                let Ok(p2_id) = ProfileId::parse("dl-erase-test") else {
                    r.check(false, "ProfileId::parse(dl-erase-test)");
                    h.shutdown();
                    return;
                };
                let p2_store = StoreKey::Profile(p2_id);
                let Some(_s2) =
                    create_and_load(&mut h, T2, url(port, "/"), false, p2_store.clone(), r)
                else {
                    h.shutdown();
                    return;
                };
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::StartDownload {
                        tab: T2,
                        url: url(port, "/dl/slow"),
                    })
                    .is_ok(),
                    "StartDownload(/dl/slow #3 on profile store)",
                );
                let started3 = h.wait_for(15_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T2, .. })
                });
                if let Some(WebEvent::DownloadStarted {
                    id: id3,
                    path: path3,
                    ..
                }) = started3
                {
                    let _ = h.wait_for(5_000, |e| {
                        matches!(e, WebEvent::DownloadProgress { id, done, .. } if *id == id3 && *done > 0)
                    });
                    let _ = h.apply(&Effect::DestroyView {
                        tab: T2,
                        snapshot: false,
                    });
                    let erased = h.apply(&Effect::EraseStore { key: p2_store });
                    let failed3 = h.wait_for(2_000, |e| {
                        *e == WebEvent::DownloadFailed {
                            id: id3,
                            resumable: false,
                        }
                    });
                    h.pump_for(250);
                    r.check(erased == Ok(None), &format!("EraseStore ok: {erased:?}"));
                    r.check(
                        failed3.is_some(),
                        "EraseStore emitted DownloadFailed(resumable: false)",
                    );
                    r.check(
                        h.engine.downloads_held() == 0,
                        &format!(
                            "erased-store download dropped: held={}",
                            h.engine.downloads_held()
                        ),
                    );
                    r.check(
                        !Path::new(&path3).exists(),
                        &format!("erased-store partial file removed: {path3}"),
                    );
                } else {
                    r.check(
                        false,
                        &format!("expected slow DownloadStarted #3, got {started3:?}"),
                    );
                }
                let _ = h.apply(&Effect::WatchDownloads { on: false });
            }

            // Needs SmartScreen on (the Windows default).
            // The answer itself is a click in Edge's panel, which a person gives.
            "an_unknown_program_is_held_and_edge_asks" => {
                let host = url(port, "/popup-dl-host");
                let Some(s1) = create_and_load(&mut h, T1, host, false, StoreKey::World, r) else {
                    h.shutdown();
                    return;
                };
                // SAFETY: shows our test-owned host window without activating it: Edge's panel
                // needs a page that is on screen.
                let _sh = unsafe { ShowWindow(h.host_hwnd, SW_SHOWNOACTIVATE) };
                let held = |h: &mut Harness, r: &mut Report| {
                    let started =
                        h.wait_for(10_000, |e| matches!(e, WebEvent::DownloadStarted { .. }));
                    let Some(WebEvent::DownloadStarted { id, path, .. }) = started else {
                        r.check(false, "DownloadStarted");
                        return None;
                    };
                    let hold = h.wait_for(15_000, |e| {
                        matches!(
                            e,
                            WebEvent::DownloadHeld { .. } | WebEvent::DownloadFinished { .. }
                        )
                    });
                    let expected = WebEvent::DownloadHeld { id, tab: Some(T1) };
                    r.check(hold == Some(expected), &format!("held, got {hold:?}"));
                    Some((id, std::path::PathBuf::from(path)))
                };
                let whole = |p: &std::path::Path| {
                    std::fs::metadata(p).is_ok_and(|m| m.len() == UNKNOWN_LEN)
                };
                let _ = h.apply(&Effect::StartDownload {
                    tab: T1,
                    url: url(port, "/dl/unknown?1"),
                });
                let Some((id, path)) = held(&mut h, r) else {
                    h.shutdown();
                    return;
                };
                r.check(whole(&path), "the held file is whole");
                r.check(
                    !h.engine.download_panel_open(T1),
                    "Edge's panel is closed until the person asks",
                );
                r.check(
                    h.apply(&Effect::AskToKeep { id, tab: T1 }).is_ok(),
                    "AskToKeep",
                );
                h.pump_for(2_500);
                r.check(h.engine.download_panel_open(T1), "Edge's panel is open");
                r.check(whole(&path), "asking changes nothing");
                r.check(
                    h.apply(&Effect::CancelDownload { id }).is_ok(),
                    "Delete while Edge asks",
                );
                h.pump_for(1_000);
                r.check(!path.exists(), "the deleted file is gone");

                // From a window that only downloads: asked about in the tab that opened it.
                let _ = h.take_events();
                let _ = h.apply(&Effect::GestureForTest { tab: T1 });
                let _ = h.eval(T1, "window.openProgram()");
                match h.wait_for(10_000, |e| matches!(e, WebEvent::Opened { .. })) {
                    Some(WebEvent::Opened {
                        surface: Some(surface),
                        ..
                    }) => {
                        // Its answer comes at once: the download has started by then.
                        h.pump_for(1_500);
                        let _ = h.apply(&Effect::RejectView { surface });
                    }
                    other => r.check(false, &format!("the window opens, got {other:?}")),
                }
                let Some((id, path)) = held(&mut h, r) else {
                    h.shutdown();
                    return;
                };
                // A page that is not on screen can't show the panel, and says so.
                h.hide(s1);
                let _ = h.apply(&Effect::AskToKeep { id, tab: T1 });
                let told = h.wait_for(12_000, |e| matches!(e, WebEvent::DownloadHeld { .. }));
                r.check(
                    told == Some(WebEvent::DownloadHeld { id, tab: None }),
                    &format!("can't ask, got {told:?}"),
                );
                // No answer: a normal quit takes the file.
                r.check(whole(&path), "still held before the quit");
                h.engine.shutdown();
                h.pump_for(1_000);
                r.check(!path.exists(), "gone after a normal quit");
            }

            "popup_download_outlives_pending_ttl_and_tab_close" => {
                // NEEDS THE WINDOWS PC (live WebView2), #115 / #84. ~90 s.
                let Some(_s1) = create_and_load(
                    &mut h,
                    T1,
                    url(port, "/popup-dl-host"),
                    false,
                    StoreKey::World,
                    r,
                ) else {
                    h.shutdown();
                    return;
                };
                let _ = h.apply(&Effect::WatchDownloads { on: true });

                // A. Never adopted: the window stays blank past `PENDING_TTL` and is pruned. The
                //    download moves to the opener T1 and must finish with every byte, as Done.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::GestureForTest { tab: T1 }).is_ok(),
                    "GestureForTest (A)",
                );
                let _ = h.eval(T1, "window.openDl('a')");
                let opened =
                    h.wait_for(10_000, |e| matches!(e, WebEvent::Opened { opener: T1, .. }));
                r.check(
                    matches!(
                        opened,
                        Some(WebEvent::Opened {
                            surface: Some(_),
                            ..
                        })
                    ),
                    &format!("A: pending popup surface, got {opened:?}"),
                );
                // `prune` runs on `apply`: keep applying a harmless effect while waiting.
                let deadline = Instant::now() + Duration::from_secs(75);
                let mut started_a: Option<(DownloadId, String)> = None;
                let mut finished_a = false;
                while Instant::now() < deadline && !finished_a {
                    let _ = h.apply(&Effect::WatchDownloads { on: true });
                    h.pump_for(500);
                    for e in h.take_events() {
                        match e {
                            WebEvent::DownloadStarted { tab, id, path, .. } => {
                                r.check(
                                    tab == T1,
                                    &format!("A: started under opener, tab={tab:?}"),
                                );
                                started_a = Some((id, path));
                            }
                            WebEvent::DownloadFinished { id }
                                if started_a.as_ref().is_some_and(|(s, _)| *s == id) =>
                            {
                                finished_a = true;
                            }
                            WebEvent::DownloadFailed { id, .. } => {
                                r.check(false, &format!("A: DownloadFailed {id:?}"));
                            }
                            _ => {}
                        }
                    }
                }
                r.check(started_a.is_some(), "A: DownloadStarted replayed under T1");
                r.check(finished_a, "A: DownloadFinished after the popup expired");
                if let Some((_, path)) = &started_a {
                    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                    r.check(
                        usize::try_from(len).ok() == Some(BIG_TOTAL),
                        &format!("A: file has every byte: {len} of {BIG_TOTAL} at {path}"),
                    );
                }

                // B. Adopted as T2, then its tab closes right after the download starts (what a
                //    page's `window.close()` does). The download must still finish, as Done.
                let _ = h.take_events();
                r.check(
                    h.apply(&Effect::GestureForTest { tab: T1 }).is_ok(),
                    "GestureForTest (B)",
                );
                let _ = h.eval(T1, "window.openDl('b')");
                let opened =
                    h.wait_for(10_000, |e| matches!(e, WebEvent::Opened { opener: T1, .. }));
                if let Some(WebEvent::Opened {
                    surface: Some(surface),
                    ..
                }) = opened
                {
                    let adopted = h.apply(&Effect::AdoptView { tab: T2, surface });
                    r.check(
                        adopted == Ok(Some(surface)),
                        &format!("B: AdoptView {adopted:?}"),
                    );
                } else {
                    r.check(false, &format!("B: pending popup surface, got {opened:?}"));
                }
                let started_b = h.wait_for(15_000, |e| {
                    matches!(e, WebEvent::DownloadStarted { tab: T2, .. })
                });
                if let Some(WebEvent::DownloadStarted { id, path, .. }) = started_b {
                    let _ = h.apply(&Effect::DestroyView {
                        tab: T2,
                        snapshot: false,
                    });
                    let fin = h.wait_for(75_000, |e| {
                        matches!(e, WebEvent::DownloadFinished { id: f } if *f == id)
                            || matches!(e, WebEvent::DownloadFailed { id: f, .. } if *f == id)
                    });
                    r.check(
                        fin == Some(WebEvent::DownloadFinished { id }),
                        &format!("B: finished after its tab closed, got {fin:?}"),
                    );
                    let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    r.check(
                        usize::try_from(len).ok() == Some(BIG_TOTAL),
                        &format!("B: file has every byte: {len} of {BIG_TOTAL}"),
                    );
                } else {
                    r.check(
                        false,
                        &format!("B: DownloadStarted under T2, got {started_b:?}"),
                    );
                }
                // The kept views go once their downloads ended (`sweep_keepers` on `apply`).
                let _ = h.apply(&Effect::WatchDownloads { on: false });
                r.check(
                    h.engine.downloads_held() == 0,
                    &format!("all downloads ended: held={}", h.engine.downloads_held()),
                );
            }

            "html5_fullscreen_and_picture_in_picture" => {
                let fs_events: Rc<RefCell<Vec<(SurfaceId, bool)>>> =
                    Rc::new(RefCell::new(Vec::new()));
                let fs_cb = Rc::clone(&fs_events);
                h.engine.set_fullscreen_handler(Box::new(move |s, on| {
                    fs_cb.borrow_mut().push((s, on));
                }));

                // 0. Capability check + NoVideo on a plain page.
                r.check(
                    h.engine.capabilities().pip,
                    "Capabilities::pip is true on Windows",
                );
                if create_and_load(&mut h, T1, url(port, "/"), false, StoreKey::World, r).is_none()
                {
                    h.shutdown();
                    return;
                }
                let reply0 = ReplyId(h.next_reply);
                h.next_reply = h.next_reply.saturating_add(1);
                let _ = h.apply(&Effect::PictureInPicture {
                    tab: T1,
                    only_start: false,
                    reply: reply0,
                });
                let no_vid = h.wait_for(
                    5_000,
                    |e| matches!(e, WebEvent::PipResult { reply, .. } if *reply == reply0),
                );
                r.check(
                    matches!(
                        no_vid,
                        Some(WebEvent::PipResult {
                            answer: PipAnswer::NoVideo,
                            ..
                        })
                    ),
                    &format!("PiP on page without video returns NoVideo: {no_vid:?}"),
                );
                r.check(
                    h.engine.pip_active(T1) == Some(false),
                    &format!(
                        "pip_active false with no video: {:?}",
                        h.engine.pip_active(T1)
                    ),
                );

                // 1. Load `/media` with a live playing `<video>` and test PiP start, isolation,
                //    forged-leave immunity, toggle stop, and real page-exit leave notification.
                let Some(surface) =
                    create_and_load(&mut h, T1, url(port, "/media"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                h.pump_for(400);

                let reply1 = ReplyId(h.next_reply);
                h.next_reply = h.next_reply.saturating_add(1);
                let _ = h.apply(&Effect::PictureInPicture {
                    tab: T1,
                    only_start: false,
                    reply: reply1,
                });
                let pip_res1 = h.wait_for(
                    5_000,
                    |e| matches!(e, WebEvent::PipResult { reply, .. } if *reply == reply1),
                );
                r.check(
                    matches!(
                        pip_res1,
                        Some(WebEvent::PipResult {
                            answer: PipAnswer::Started,
                            ..
                        })
                    ),
                    &format!("PiP started on playing video: {pip_res1:?}"),
                );
                r.check(
                    h.engine.pip_active(T1) == Some(true),
                    &format!(
                        "pip_active true while floating: {:?}",
                        h.engine.pip_active(T1)
                    ),
                );
                let pip_el = h.eval(
                    T1,
                    "(() => { const p = document.pictureInPictureElement; return p ? (p.tagName + ':' + typeof window.__emblemPipLeave) : 'null'; })()",
                );
                r.check(
                    pip_el.as_deref() == Ok("VIDEO:undefined"),
                    &format!("floating video active & binding isolated from page: {pip_el:?}"),
                );

                // Forged `leavepictureinpicture` while still floating must be ignored.
                let _ = h.take_events();
                let _ = h.eval(
                    T1,
                    "document.getElementById('v').dispatchEvent(new Event('leavepictureinpicture'))",
                );
                h.pump_for(250);
                let forged = h.take_events().into_iter().any(|e| {
                    matches!(
                        e,
                        WebEvent::PipChanged {
                            tab: T1,
                            active: false
                        }
                    )
                });
                r.check(!forged, "forged leavepictureinpicture event ignored");
                r.check(
                    h.engine.pip_active(T1) == Some(true),
                    "pip_active remains true after forged leave event",
                );

                // Second toggle stops PiP cleanly.
                let reply2 = ReplyId(h.next_reply);
                h.next_reply = h.next_reply.saturating_add(1);
                let _ = h.apply(&Effect::PictureInPicture {
                    tab: T1,
                    only_start: false,
                    reply: reply2,
                });
                let pip_res2 = h.wait_for(
                    5_000,
                    |e| matches!(e, WebEvent::PipResult { reply, .. } if *reply == reply2),
                );
                r.check(
                    matches!(
                        pip_res2,
                        Some(WebEvent::PipResult {
                            answer: PipAnswer::Stopped,
                            ..
                        })
                    ),
                    &format!("PiP stopped on second toggle: {pip_res2:?}"),
                );
                r.check(
                    h.engine.pip_active(T1) == Some(false),
                    &format!("pip_active false after stop: {:?}", h.engine.pip_active(T1)),
                );

                // `only_start: true` floats again; exiting from page fires `PipChanged(false)`.
                let reply3 = ReplyId(h.next_reply);
                h.next_reply = h.next_reply.saturating_add(1);
                let _ = h.apply(&Effect::PictureInPicture {
                    tab: T1,
                    only_start: true,
                    reply: reply3,
                });
                let pip_res3 = h.wait_for(
                    5_000,
                    |e| matches!(e, WebEvent::PipResult { reply, .. } if *reply == reply3),
                );
                r.check(
                    matches!(
                        pip_res3,
                        Some(WebEvent::PipResult {
                            answer: PipAnswer::Started,
                            ..
                        })
                    ),
                    &format!("PiP only_start floats video: {pip_res3:?}"),
                );
                let _ = h.take_events();
                let _ = h.eval(T1, "document.exitPictureInPicture().then(() => 'ok')");
                let left_ev = h.wait_for(3_000, |e| {
                    matches!(
                        e,
                        WebEvent::PipChanged {
                            tab: T1,
                            active: false
                        }
                    )
                });
                r.check(
                    left_ev.is_some(),
                    &format!("PipChanged(false) received when page exits PiP: {left_ev:?}"),
                );
                r.check(
                    h.engine.pip_active(T1) == Some(false),
                    &format!(
                        "pip_active false after leave: {:?}",
                        h.engine.pip_active(T1)
                    ),
                );

                // `float_on_leave` scenario: tab was just hidden (`ShowWindow(SW_HIDE)`) before
                // `only_start: true` runs.
                h.hide(surface);
                h.pump_for(100);
                let reply4 = ReplyId(h.next_reply);
                h.next_reply = h.next_reply.saturating_add(1);
                let _ = h.apply(&Effect::PictureInPicture {
                    tab: T1,
                    only_start: true,
                    reply: reply4,
                });
                let pip_bg = h.wait_for(
                    5_000,
                    |e| matches!(e, WebEvent::PipResult { reply, .. } if *reply == reply4),
                );
                r.check(
                    matches!(
                        pip_bg,
                        Some(WebEvent::PipResult {
                            answer: PipAnswer::Started,
                            ..
                        })
                    ),
                    &format!("float_on_leave works on hidden background tab: {pip_bg:?}"),
                );
                let _ = h.take_events();
                let _ = h.eval(T1, "document.exitPictureInPicture().then(() => 'ok')");
                let _ = h.wait_for(2_000, |e| {
                    matches!(
                        e,
                        WebEvent::PipChanged {
                            tab: T1,
                            active: false
                        }
                    )
                });

                // 2. HTML5 element fullscreen (`ContainsFullScreenElementChanged` + `exit_fullscreen`).
                // Make the off-screen (-32000,-32000) test host window visible (`SW_SHOWNOACTIVATE`)
                // so Blink considers `document.visibilityState === "visible"` and permits
                // `requestFullscreen()` without flashing anything on the desktop.
                // SAFETY: `h.host_hwnd` is our test-owned off-screen window on the UI thread.
                let _shown = unsafe { ShowWindow(h.host_hwnd, SW_SHOWNOACTIVATE) };
                h.place(surface);
                h.pump_for(100);
                fs_events.borrow_mut().clear();
                h.engine.eval_with_gesture_for_test(
                    T1,
                    "document.getElementById('v').requestFullscreen()",
                );
                let entered_deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < entered_deadline
                    && !fs_events.borrow().contains(&(surface, true))
                {
                    pump_once(20);
                }
                r.check(
                    fs_events.borrow().contains(&(surface, true)),
                    &format!(
                        "ContainsFullScreenElementChanged(true) fired: {:?}",
                        fs_events.borrow()
                    ),
                );

                h.engine.exit_fullscreen(surface);
                let exit_deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < exit_deadline
                    && !fs_events.borrow().contains(&(surface, false))
                {
                    pump_once(20);
                }
                r.check(
                    fs_events.borrow().contains(&(surface, false)),
                    &format!(
                        "exit_fullscreen triggered ContainsFullScreenElementChanged(false): {:?}",
                        fs_events.borrow()
                    ),
                );

                // 3. Destroying a tab while in HTML5 fullscreen still fires `(surface, false)` so
                //    the host window never gets stuck in fullscreen.
                fs_events.borrow_mut().clear();
                h.engine.eval_with_gesture_for_test(
                    T1,
                    "document.getElementById('v').requestFullscreen()",
                );
                let enter2 = Instant::now() + Duration::from_secs(3);
                while Instant::now() < enter2 && !fs_events.borrow().contains(&(surface, true)) {
                    pump_once(20);
                }
                let _ = h.apply(&Effect::DestroyView {
                    tab: T1,
                    snapshot: false,
                });
                r.check(
                    fs_events.borrow().last() == Some(&(surface, false)),
                    &format!(
                        "DestroyView while fullscreen notifies host exit: {:?}",
                        fs_events.borrow()
                    ),
                );
            }

            "print_ui_and_http_error_no_false_load_failed" => {
                // 1. Effect::Print on a missing tab returns Err cleanly.
                let missing = h.apply(&Effect::Print { tab: T2 });
                r.check(
                    missing.is_err(),
                    &format!("Print on tab without view must fail: {missing:?}"),
                );

                // 2. HTTP 404 server response emits LoadFinished and ZERO bogus LoadFailed.
                let Some(_s404) = create_and_load(
                    &mut h,
                    T1,
                    url(port, "/not-found"),
                    false,
                    StoreKey::World,
                    r,
                ) else {
                    h.shutdown();
                    return;
                };
                let seen_404 = h.take_events();
                let bogus_fail = seen_404
                    .iter()
                    .find(|e| matches!(e, WebEvent::LoadFailed { .. }));
                r.check(
                    bogus_fail.is_none(),
                    &format!("HTTP 404 must not emit LoadFailed: {bogus_fail:?}"),
                );
                let title_404 = h.eval(T1, "document.title");
                r.check(
                    title_404.as_deref() == Ok("Missing Page"),
                    &format!("HTTP 404 body rendered: {title_404:?}"),
                );

                // 3. Effect::Print on a live visible view succeeds via non-blocking ShowPrintUI.
                let _ = h.apply(&Effect::Navigate {
                    tab: T1,
                    url: url(port, "/"),
                });
                let fin_home = h.wait_for(15_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                r.check(fin_home.is_some(), "home loaded before Print");
                let printed = h.apply(&Effect::Print { tab: T1 });
                r.check(
                    printed == Ok(None),
                    &format!("Effect::Print on live view succeeds: {printed:?}"),
                );
                pump_once(150);
            }

            "reload_from_origin_and_long_title_clip" => {
                let caps = h.engine.capabilities();
                r.check(
                    !caps.user_scripts_at_start,
                    "user_scripts_at_start is false",
                );
                r.check(caps.kill_for_test, "kill_for_test is true in test world");

                let Some(_s1) = create_and_load(
                    &mut h,
                    T1,
                    url(port, "/cached-hit"),
                    false,
                    StoreKey::World,
                    r,
                ) else {
                    h.shutdown();
                    return;
                };
                let first = h.eval(T1, "document.body.innerText.trim()");
                r.check(
                    first.as_deref().is_ok_and(|s| s.starts_with("HIT=")),
                    &format!("first /cached-hit body: {first:?}"),
                );

                // Effect::ReloadFromOrigin bypasses the HTTP cache and completes with LoadFinished.
                let _ = h.take_events();
                let hard = h.apply(&Effect::ReloadFromOrigin { tab: T1 });
                r.check(
                    hard == Ok(None),
                    &format!("Effect::ReloadFromOrigin accepted: {hard:?}"),
                );
                let fin = h.wait_for(15_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                r.check(fin.is_some(), "ReloadFromOrigin emitted LoadFinished");
                let second = h.eval(T1, "document.body.innerText.trim()");
                r.check(
                    second.is_ok() && second != first,
                    &format!("ReloadFromOrigin bypassed cache: first={first:?} second={second:?}"),
                );

                // Page title longer than 1,000 characters is clipped to 1,000 + "…" (B-07).
                let _ = h.take_events();
                let _ = h.apply(&Effect::Navigate {
                    tab: T1,
                    url: url(port, "/long-title"),
                });
                let mut clipped_title = None;
                let deadline = Instant::now() + Duration::from_secs(15);
                let mut finished = false;
                while Instant::now() < deadline && !(finished && clipped_title.is_some()) {
                    pump_once(20);
                    for ev in h.take_events() {
                        match ev {
                            WebEvent::Title { tab: T1, title } if title.starts_with("AAA") => {
                                clipped_title = Some(title);
                            }
                            WebEvent::LoadFinished { tab: T1 } => finished = true,
                            _ => {}
                        }
                    }
                }
                r.check(finished, "/long-title finished loading");
                r.check(
                    clipped_title
                        .as_deref()
                        .is_some_and(|t| t.chars().count() == 1_001 && t.ends_with("A\u{2026}")),
                    &format!(
                        "long title clipped to 1000 chars + ellipsis (len={:?})",
                        clipped_title.as_ref().map(|t| t.chars().count())
                    ),
                );
            }

            "icon_links_collector_returns_declared_icons_and_skips_private" => {
                // 1. Non-private tab collects all <link rel=icon> and <link rel=apple-touch-icon>
                //    entries in isolated CDP world without losing high-res candidates (G-11).
                let Some(_s1) = create_and_load(
                    &mut h,
                    T1,
                    url(port, "/icons-multi"),
                    false,
                    StoreKey::World,
                    r,
                ) else {
                    h.shutdown();
                    return;
                };
                let ev = h.wait_for(10_000, |e| matches!(e, WebEvent::IconLinks { tab: T1, .. }));
                if let Some(WebEvent::IconLinks { page, links, .. }) = ev {
                    r.check(
                        page.as_str().ends_with("/icons-multi"),
                        &format!("IconLinks page matches /icons-multi: {page:?}"),
                    );
                    r.check(
                        links.len() == 3,
                        &format!(
                            "expected 3 declared icon links, got {}: {links:?}",
                            links.len()
                        ),
                    );
                    r.check(
                        links.iter().any(|l| {
                            l.href.as_str().ends_with("/icon-16.png") && l.sizes == "16x16"
                        }),
                        &format!("includes 16x16 png icon: {links:?}"),
                    );
                    r.check(
                        links.iter().any(|l| {
                            l.href.as_str().ends_with("/icon-64.png") && l.sizes == "64x64"
                        }),
                        &format!("includes 64x64 png icon: {links:?}"),
                    );
                    r.check(
                        links.iter().any(|l| {
                            l.href.as_str().ends_with("/apple-180.png")
                                && l.rel == "apple-touch-icon"
                        }),
                        &format!("includes apple-touch-icon: {links:?}"),
                    );
                    let picked = emblem_domain::icons::pick(&links);
                    r.check(
                        picked
                            .as_ref()
                            .is_some_and(|u| !u.as_str().ends_with("/icon-16.png")),
                        &format!("domain icon picker prefers higher-res icon: {picked:?}"),
                    );
                } else {
                    r.check(false, "expected WebEvent::IconLinks for T1");
                }

                // 2. Private tab never emits WebEvent::IconLinks (R4).
                let _ = h.take_events();
                let Some(_s2) = create_and_load(
                    &mut h,
                    T2,
                    url(port, "/icons-multi"),
                    true,
                    StoreKey::World,
                    r,
                ) else {
                    h.shutdown();
                    return;
                };
                h.pump_for(300);
                let private_icons = h
                    .take_events()
                    .into_iter()
                    .any(|e| matches!(e, WebEvent::IconLinks { tab: T2, .. }));
                r.check(
                    !private_icons,
                    "private tab emits zero IconLinks events (R4)",
                );
            }

            "sleep_and_restore_preserves_scroll_position" => {
                let Some(s1) =
                    create_and_load(&mut h, T1, url(port, "/tall"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                // Scroll inside a smooth-scroll document so we prove capture + instant wake restore.
                let scrolled = h.eval(
                    T1,
                    "(() => { window.scrollTo({ left: 120, top: 600, behavior: 'instant' }); \
                     return Math.round(window.scrollX) + ',' + Math.round(window.scrollY); })()",
                );
                r.check(
                    scrolled.as_deref() == Ok("120,600"),
                    &format!("scrolled before sleep: {scrolled:?}"),
                );

                h.hide(s1);
                pump_once(30);
                r.check(
                    h.apply(&Effect::DestroyView {
                        tab: T1,
                        snapshot: true,
                    })
                    .is_ok(),
                    "DestroyView(snapshot: true) on scrolled tab",
                );
                r.check(
                    h.engine.native_view(s1).is_none(),
                    "sleeping view removed from active views immediately (R1)",
                );

                // Await async retiring scroll capture completion cleanly.
                let deadline = Instant::now() + Duration::from_secs(3);
                while h.engine.retiring_count() > 0 && Instant::now() < deadline {
                    pump_once(15);
                }
                r.check(
                    h.engine.retiring_count() == 0,
                    "retiring view settled and destroyed after scroll capture",
                );

                let _ = h.take_events();
                let restored = h.apply(&Effect::RestoreView { tab: T1 });
                if let Ok(Some(s2)) = restored {
                    r.check(s2 != s1, "restored scrolled tab gets fresh SurfaceId");
                    h.place(s2);
                    let fin = h.wait_for(15_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                    r.check(fin.is_some(), "restored scrolled tab emits LoadFinished");

                    // Scroll must already be restored by the time LoadFinished fires (even with CSS smooth scroll).
                    let pos = h.eval(
                        T1,
                        "Math.round(window.scrollX) + ',' + Math.round(window.scrollY)",
                    );
                    r.check(
                        pos.as_deref() == Ok("120,600"),
                        &format!("restored scroll position matches 120,600: {pos:?}"),
                    );

                    // One-shot guarantee: navigating to another page starts at 0,0.
                    let _ = h.take_events();
                    r.check(
                        h.apply(&Effect::Navigate {
                            tab: T1,
                            url: url(port, "/second"),
                        })
                        .is_ok(),
                        "Navigate(/second) after wake",
                    );
                    let fin2 = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                    r.check(fin2.is_some(), "LoadFinished(/second) after wake");
                    let pos2 = h.eval(
                        T1,
                        "Math.round(window.scrollX) + ',' + Math.round(window.scrollY)",
                    );
                    r.check(
                        pos2.as_deref() == Ok("0,0"),
                        &format!("subsequent navigation does not replay wake scroll: {pos2:?}"),
                    );
                } else {
                    r.check(false, &format!("RestoreView failed: {restored:?}"));
                }
            }

            // Emblem 0.1.3 let WebView2 keep its refusals: a site refused then must be able to ask.
            "a_refusal_an_older_emblem_left_is_forgotten" => {
                // The record 0.1.3 left, in a profile no view of this run opened yet.
                let Ok(p7) = ProfileId::parse("p7") else {
                    r.check(false, "ProfileId::parse failed");
                    return;
                };
                let store = StoreKey::Profile(p7);
                let folder = h
                    .profile_dir
                    .join("WebView2/EBWebView/WV2Profile_emblem-profile-p7");
                let kept = format!(
                    r#"{{"profile":{{"content_settings":{{"exceptions":{{"media_stream_mic":{{"http://127.0.0.1:{port},*":{{"last_modified":"13442534732554670","setting":2}}}}}}}}}}}}"#
                );
                r.check(
                    std::fs::create_dir_all(&folder).is_ok()
                        && std::fs::write(folder.join("Preferences"), kept).is_ok(),
                    "the old record is written",
                );
                if create_and_load(&mut h, T1, url(port, "/"), false, store, r).is_some() {
                    let _ = h.take_events();
                    let _asked = h.eval(
                        T1,
                        "navigator.mediaDevices.getUserMedia({audio:true}).then(()=>0,()=>0); 1",
                    );
                    let ask = h.wait_for(5_000, |e| {
                        matches!(
                            e,
                            WebEvent::Dialog {
                                kind: DialogKind::Permission { .. },
                                ..
                            }
                        )
                    });
                    r.check(ask.is_some(), "the site asks for the microphone again");
                    if let Some(WebEvent::Dialog { id, .. }) = ask {
                        let _ = h.apply(&Effect::AnswerDialog {
                            id,
                            answer: DialogAnswer::Cancel,
                        });
                    }
                }
            }

            "hidden_tab_loads_promptly_and_stays_hidden" => {
                // #136: a hidden tab's process ran at idle priority, so on a busy PC a page opened
                // behind a visible one took about 3 s to load, and over 8 s at worst. In front it
                // takes about 0.1 s. The load here is one thread per core, below normal priority:
                // above idle, and still behind whatever else the PC is doing.
                // SAFETY: `h.host_hwnd` is our test-owned off-screen window on the UI thread.
                let _shown = unsafe { ShowWindow(h.host_hwnd, SW_SHOWNOACTIVATE) };
                let Some(_front) =
                    create_and_load(&mut h, T1, url(port, "/"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                h.pump_for(500);
                let _busy = BusyPc::start();
                let mut times = Vec::new();
                for tab in (2..=6).map(TabId) {
                    let _ = h.take_events();
                    let started = Instant::now();
                    // Never placed, so its container is hidden from the start.
                    let made = h.apply(&Effect::CreateView {
                        tab,
                        url: Some(url(port, "/second")),
                        private: false,
                        share_store_with: None,
                        store: StoreKey::World,
                    });
                    r.check(made.is_ok(), &format!("CreateView({tab:?}) behind"));
                    let done = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab });
                    let took = started.elapsed();
                    r.check(done.is_some(), &format!("LoadFinished for {tab:?} behind"));
                    times.push(took.as_millis());
                    let state = h.eval(tab, "document.visibilityState");
                    r.check(
                        state.as_deref() == Ok("hidden"),
                        &format!("the page knows it is hidden: {state:?}"),
                    );
                }
                // The median: one of the five may meet a cold start on the busy PC.
                times.sort_unstable();
                let median = times.get(2).copied().unwrap_or(u128::MAX);
                println!("  pages opened behind took {times:?} ms");
                r.check(
                    median < 2_000,
                    &format!("the median page opened behind took {median} ms"),
                );
            }

            "the_app_draws_the_page_menu_and_answers_it" => {
                // #154: the rows go to the app, and what it answers goes back to WebView2.
                // SAFETY: `h.host_hwnd` is our test-owned off-screen window on the UI thread.
                let _shown = unsafe { ShowWindow(h.host_hwnd, SW_SHOWNOACTIVATE) };
                let Some(s1) =
                    create_and_load(&mut h, T1, url(port, "/menu"), false, StoreKey::World, r)
                else {
                    h.shutdown();
                    return;
                };
                h.place(s1);
                h.pump_for(500);
                let asked: Rc<RefCell<Vec<PageMenu>>> = Rc::default();
                let into = Rc::clone(&asked);
                h.engine
                    .set_context_menu_handler(Box::new(move |menu| into.borrow_mut().push(menu)));
                let menu_at = |h: &Harness, x: u16, y: u16| {
                    let container = h.engine.native_view(s1)?;
                    if !right_click(container, x, y) {
                        return None;
                    }
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while asked.borrow().is_empty() && Instant::now() < deadline {
                        pump_once(15);
                    }
                    asked.borrow_mut().pop()
                };
                // The enabled commands: label, name, id.
                let commands = |menu: &PageMenu| -> Vec<(String, String, i32)> {
                    menu.rows
                        .iter()
                        .filter_map(|row| match row {
                            Row::Item {
                                label,
                                name,
                                command_id,
                                enabled: true,
                                ..
                            } => Some((label.clone(), name.clone(), *command_id)),
                            _ => None,
                        })
                        .collect()
                };

                // A link: Emblem's own row, and nothing happens until the app answers.
                let _ = h.take_events();
                let Some(menu) = menu_at(&h, 60, 40) else {
                    r.check(false, "a right click on a link asks the app for a menu");
                    h.shutdown();
                    return;
                };
                let offered = commands(&menu);
                r.check(menu.surface == s1, "the menu names its page");
                let open = offered.iter().find(|(l, _, _)| l == "Open Link in New Tab");
                r.check(open.is_some(), &format!("our own row: {offered:?}"));
                r.check(
                    offered.iter().any(|(_, n, _)| n == "saveLinkAs"),
                    &format!("Save link: {offered:?}"),
                );
                if let Some((_, _, id)) = open {
                    menu.answer.pick(*id);
                }
                let opened = h.wait_for(10_000, |e| matches!(e, WebEvent::Opened { .. }));
                r.check(
                    opened
                        == Some(WebEvent::Opened {
                            opener: T1,
                            surface: None,
                            url: Some(url(port, "/second")),
                            gesture: true,
                            background: true,
                        }),
                    &format!("the link opens behind, got {opened:?}"),
                );

                // Nothing picked: nothing happens, and the page can ask again.
                let closed = menu_at(&h, 60, 40);
                r.check(closed.is_some(), "a second menu");
                drop(closed);
                h.pump_for(500);
                let after = h.take_events();
                r.check(
                    !after.iter().any(|e| {
                        matches!(
                            e,
                            WebEvent::Opened { .. } | WebEvent::DownloadStarted { .. }
                        )
                    }),
                    &format!("nothing picked does nothing: {after:?}"),
                );

                // The empty page: one of WebView2's own commands runs, one it never offered does not.
                let Some(menu) = menu_at(&h, 400, 400) else {
                    r.check(false, "a menu on the empty page");
                    h.shutdown();
                    return;
                };
                menu.answer.pick(-12_345);
                h.pump_for(500);
                r.check(
                    !h.take_events()
                        .iter()
                        .any(|e| matches!(e, WebEvent::LoadFinished { .. })),
                    "a command that was not offered does nothing",
                );
                let menu = menu_at(&h, 400, 400);
                let reload = menu.as_ref().and_then(|m| {
                    commands(m)
                        .into_iter()
                        .find(|(_, n, _)| n == "reload")
                        .map(|(_, _, id)| id)
                });
                r.check(reload.is_some(), "Refresh is offered");
                if let (Some(menu), Some(id)) = (menu, reload) {
                    menu.answer.pick(id);
                }
                r.check(
                    h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 })
                        .is_some(),
                    "picking Refresh reloads the page",
                );

                // The page goes while its menu is open: a late answer does no harm. (The reloaded
                // page takes no input before its first frame.)
                h.pump_for(500);
                let menu = menu_at(&h, 60, 40);
                r.check(menu.is_some(), "a last menu");
                let _ = h.apply(&Effect::DestroyView {
                    tab: T1,
                    snapshot: false,
                });
                let _ = h.take_events();
                if let Some(menu) = menu {
                    let id = commands(&menu).first().map_or(0, |(_, _, id)| *id);
                    menu.answer.pick(id);
                }
                h.pump_for(300);
                r.check(
                    !h.take_events()
                        .iter()
                        .any(|e| matches!(e, WebEvent::Opened { .. })),
                    "an answer after the page has gone does nothing",
                );
            }

            "agent_acts_on_a_tab_never_shown" => {
                // #103: a tab opened behind had a 1 x 1 page. An agent's click there was not
                // trusted and went through whatever covered its target, and a key press answered
                // "trusted" and never arrived.
                // SAFETY: `h.host_hwnd` is our test-owned off-screen window on the UI thread.
                let _shown = unsafe { ShowWindow(h.host_hwnd, SW_SHOWNOACTIVATE) };
                let front = create_and_load(&mut h, T2, url(port, "/"), false, StoreKey::World, r);
                // Never placed, so nothing has given its page a size.
                let made = h.apply(&Effect::CreateView {
                    tab: T1,
                    url: Some(url(port, "/agent-cover")),
                    private: false,
                    share_store_with: None,
                    store: StoreKey::World,
                });
                let loaded = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                r.check(
                    front.is_some() && made.is_ok() && loaded.is_some(),
                    "a tab opened behind another loads",
                );
                let tree = h
                    .agent(|reply| Effect::AgentSnapshot {
                        tab: T1,
                        mode: SnapshotMode::Interactive,
                        ref_id: None,
                        frame: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_default();
                let ref_of = |name: &str| {
                    let (_, after) = tree.split_once(name)?;
                    let (_, id) = after.split_once("[ref=")?;
                    Some(id.split_once(']')?.0.to_owned())
                };
                let act = |h: &mut Harness, name: &str, action, keys: Option<&str>| {
                    let ref_id = ref_of(name).unwrap_or_default();
                    h.agent(|reply| Effect::AgentAct {
                        tab: T1,
                        ref_id,
                        action,
                        value: None,
                        keys: keys.map(str::to_owned),
                        checked: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_else(|e| e)
                };
                let started = Instant::now();
                let covered = act(&mut h, "Pay now", AgentAction::Click, None);
                r.check(
                    covered.contains("obscured: "),
                    &format!("a covered button is not clicked: {covered:.160}"),
                );
                // #153: nor is one with no size, or outside the view, by a script's click.
                for name in ["Ghost", "Parked"] {
                    let hidden = act(&mut h, name, AgentAction::Click, None);
                    r.check(
                        hidden.contains("not visible: "),
                        &format!("{name} is not clicked: {hidden:.160}"),
                    );
                }
                let click = act(&mut h, "Go on", AgentAction::Click, None);
                r.check(
                    click.contains(r#""is_trusted":true"#),
                    &format!("a click is trusted: {click:.160}"),
                );
                // A checkbox with no size of its own is clicked through its label.
                let label = act(&mut h, "Subscribe", AgentAction::Click, None);
                r.check(
                    label.contains(r#""is_trusted":true"#),
                    &format!("a label's click is trusted: {label:.160}"),
                );
                let press = act(&mut h, "Name box", AgentAction::Press, Some("a"));
                r.check(
                    press.contains(r#""is_trusted":true"#),
                    &format!("a key press is trusted: {press:.160}"),
                );
                let hover = act(&mut h, "Name box", AgentAction::Hover, None);
                r.check(
                    hover.contains(r#""is_trusted":true"#),
                    &format!("a hover is trusted: {hover:.160}"),
                );
                let took = started.elapsed().as_millis();
                println!("  seven actions took {took} ms");
                // These change nothing on the page: a second picture of it would never come.
                let again = Instant::now();
                for _ in 0..3 {
                    let _ = act(&mut h, "Name box", AgentAction::Press, Some("ArrowLeft"));
                }
                let again = again.elapsed().as_millis();
                r.check(
                    again < 2_000,
                    &format!("three idle key presses took {again} ms"),
                );
                // Each click used to wait 5 s for a frame that a hidden page never makes.
                r.check(took < 5_000, &format!("seven actions took {took} ms"));
                let log = h.eval(T1, "log.join(',')");
                r.check(
                    log.as_deref()
                        == Ok("go-true,sub,key-true,over-true,key-true,key-true,key-true"),
                    &format!("what the page saw: {log:?}"),
                );
                // A `hidden` in the list is the tab being made; `visible` would be our doing.
                let state = h.eval(T1, "document.visibilityState+vis.includes('visible')");
                r.check(
                    state.as_deref() == Ok("hiddenfalse"),
                    &format!("the page was never told it is visible: {state:?}"),
                );
            }

            "agent_never_clicks_through_what_covers_a_frame" => {
                // #156: a frame's own script does not see what the page draws over the frame.
                let page = url(port, "/agent-framed");
                let made = create_and_load(&mut h, T1, page, false, StoreKey::World, r);
                r.check(made.is_some(), "the page with frames loads");
                h.pump_for(500);
                let snapshot = |h: &mut Harness| {
                    h.agent(|reply| Effect::AgentSnapshot {
                        tab: T1,
                        mode: SnapshotMode::Interactive,
                        ref_id: None,
                        frame: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_default()
                };
                let tree = snapshot(&mut h);
                let click = |h: &mut Harness, name: &str| {
                    let ref_id = tree
                        .split_once(&format!("button \\\"{name}"))
                        .and_then(|(_, after)| after.split_once("[ref="))
                        .and_then(|(_, id)| id.split_once(']'))
                        .map(|(id, _)| id.to_owned())
                        .unwrap_or_default();
                    h.agent(|reply| Effect::AgentAct {
                        tab: T1,
                        ref_id,
                        action: AgentAction::Click,
                        value: None,
                        keys: None,
                        checked: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_else(|e| e)
                };
                let under = click(&mut h, "under");
                r.check(
                    under.contains("obscured: "),
                    &format!("a button in a covered frame is not clicked: {under:.160}"),
                );
                let clear = click(&mut h, "clear");
                r.check(
                    clear.contains("clicked button"),
                    &format!("a button in a clear frame is clicked: {clear:.160}"),
                );
                let after = snapshot(&mut h);
                r.check(
                    after.contains("clear clicked") && !after.contains("under clicked"),
                    &format!("only the clear one was clicked: {after:.600}"),
                );
            }

            "agent_keys_reach_only_the_element_they_name" => {
                // A native key goes to what has the focus. Emblem judges the element the agent
                // names, so a key meant for one that takes no focus must not press another.
                let page = url(port, "/agent-keys");
                let made = create_and_load(&mut h, T1, page, false, StoreKey::World, r);
                r.check(made.is_some(), "the page loads");
                let tree = h
                    .agent(|reply| Effect::AgentSnapshot {
                        tab: T1,
                        mode: SnapshotMode::Interactive,
                        ref_id: None,
                        frame: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_default();
                let ref_of = |name: &str| {
                    // A button whose words are in a slot has none in the snapshot: by its place.
                    let nth = match name {
                        "Delete it" => Some(2),
                        "Then" => Some(3),
                        _ => None,
                    };
                    let after = match nth {
                        Some(n) => tree.split("button [ref=").nth(n),
                        None => tree
                            .split_once(name)
                            .and_then(|(_, after)| after.split_once("[ref="))
                            .map(|(_, id)| id),
                    };
                    after
                        .and_then(|id| id.split_once(']'))
                        .map(|(id, _)| id.to_owned())
                        .unwrap_or_default()
                };
                let press = |h: &mut Harness, name: &str, keys: &str| {
                    let ref_id = ref_of(name);
                    h.agent(|reply| Effect::AgentAct {
                        tab: T1,
                        ref_id,
                        action: AgentAction::Press,
                        value: None,
                        keys: Some(keys.to_owned()),
                        checked: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_else(|e| e)
                };
                for (focused, keys) in [("next", "Enter"), ("next", "Space"), ("secret", "a")] {
                    let _ = h.eval(T1, &format!("{focused}.focus()"));
                    let said = press(&mut h, "Plain", keys);
                    r.check(
                        said.contains("not focused: "),
                        &format!("{keys} with {focused} focused is refused: {said:.160}"),
                    );
                }
                let moved = press(&mut h, "Plain", "Escape");
                r.check(
                    moved.contains(r#""is_trusted":true"#),
                    &format!("Escape is pressed wherever the focus is: {moved:.160}"),
                );
                let seen = h.eval(T1, "log.join(',')+'|'+secret.value");
                r.check(
                    seen.as_deref() == Ok("|"),
                    &format!("nothing got through: {seen:?}"),
                );
                let _ = press(&mut h, "Next", "Enter");
                let _ = press(&mut h, "Next", "Space");
                let seen = h.eval(T1, "log.join(',')");
                r.check(
                    seen.as_deref() == Ok("sent,sent"),
                    &format!("Enter and Space on the button itself submit: {seen:?}"),
                );
                // What would be pressed is another control inside the one named: not pressed.
                let mut act = |name: &str, action, keys: Option<&str>, value: Option<&str>| {
                    let ref_id = ref_of(name);
                    h.agent(|reply| Effect::AgentAct {
                        tab: T1,
                        ref_id,
                        action,
                        value: value.map(str::to_owned),
                        keys: keys.map(str::to_owned),
                        checked: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_else(|e| e)
                };
                for (name, action, value) in [
                    ("Wrapped", AgentAction::Click, None),
                    ("Slotted", AgentAction::Click, None),
                    ("Cell", AgentAction::Click, None),
                    ("Cell", AgentAction::Check, None),
                    ("Pick", AgentAction::Select, Some("Go")),
                ] {
                    let said = act(name, action, None, value);
                    r.check(
                        said.contains("another control inside: "),
                        &format!("{action:?} on {name} is refused: {said:.200}"),
                    );
                }
                let plum = act("Pick", AgentAction::Select, None, Some("Plum"));
                r.check(
                    plum.contains("selected"),
                    &format!("an option: {plum:.160}"),
                );
                let word = act("Delete it", AgentAction::Click, None, None);
                r.check(
                    word.contains(r#""is_trusted":true"#),
                    &format!("a button is clicked through the words in its slot: {word:.200}"),
                );
                let _ = h.eval(
                    T1,
                    "document.querySelector('x-type').shadowRoot.firstChild.focus()",
                );
                let shell = press(&mut h, "Shell", "a");
                r.check(
                    shell.contains("not focused: "),
                    &format!("a key on what hands its focus to a button in it: {shell:.160}"),
                );
                let seen = h.eval(T1, "log.join(',')");
                r.check(
                    seen.as_deref() == Ok("sent,sent,chose,x-word"),
                    &format!("none of them sent the form: {seen:?}"),
                );
                // What the gate reads of a rich text editor, and of a text area in a label.
                for (name, tag, editable) in [
                    ("Message", "div", true),
                    ("Notes", "textarea", false),
                    ("Next", "button", false),
                    // The button in the web component submits the form around it.
                    ("Coresend", "button", false),
                    // Its words are the page's, in a slot; its host says that it submits.
                    ("Delete it", "button", false),
                    ("Then", "button", false),
                ] {
                    let refs = vec![ref_of(name)];
                    let said = h
                        .agent(|reply| Effect::AgentElementFacts {
                            tab: T1,
                            refs,
                            reply,
                            max_units: MAX_EVAL,
                        })
                        .unwrap_or_else(|e| e);
                    r.check(
                        said.contains(&format!(r#""tag":"{tag}""#))
                            && said.contains(&format!(r#""editable":{editable}"#))
                            && said.contains(&format!(r#""origin":"http://127.0.0.1:{port}""#))
                            && (tag != "button" || !said.contains(r#""form":null"#)),
                        &format!("the facts of {name}: {said:.300}"),
                    );
                    let more = match name {
                        "Delete it" => r#""name":"Delete it""#,
                        "Then" => r#""type":"submit""#,
                        _ => "",
                    };
                    r.check(
                        said.contains(more),
                        &format!("{name} is judged by {more}: {said:.300}"),
                    );
                }
            }

            "agent_finds_without_a_snapshot_and_hears_where_the_tab_went" => {
                let page = url(port, "/agent-moves");
                let made = create_and_load(&mut h, T1, page, false, StoreKey::World, r);
                r.check(made.is_some(), "the page loads");
                h.pump_for(500);
                let find = |h: &mut Harness, query: &str| {
                    h.agent(|reply| Effect::AgentFindRefs {
                        tab: T1,
                        query: query.to_owned(),
                        max_results: 20,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_else(|e| e)
                };
                let ref_in = |found: &str| {
                    found
                        .split_once("\"ref_id\":\"")
                        .and_then(|(_, after)| after.split_once('"'))
                        .map(|(id, _)| id.to_owned())
                        .unwrap_or_default()
                };
                let click = |h: &mut Harness, ref_id: &str| {
                    let started = Instant::now();
                    let said = h.agent(|reply| Effect::AgentAct {
                        tab: T1,
                        ref_id: ref_id.to_owned(),
                        action: AgentAction::Click,
                        value: None,
                        keys: None,
                        checked: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    });
                    (said.unwrap_or_else(|e| e), started.elapsed())
                };
                // No snapshot was ever taken.
                let open = find(&mut h, "open editor");
                r.check(
                    ref_in(&open).starts_with('e'),
                    &format!("found: {open:.300}"),
                );
                let framed = find(&mut h, "whole tab");
                r.check(
                    ref_in(&framed).starts_with("f1:e"),
                    &format!("found in a frame, by the frame's name: {framed:.300}"),
                );
                let other_site = find(&mut h, "clear");
                r.check(
                    ref_in(&other_site).starts_with("f2:e"),
                    &format!("found in another site's frame: {other_site:.300}"),
                );
                // Another frame is put before them: each keeps its name.
                let put = h.eval(
                    T1,
                    "document.body.prepend(Object.assign(document.createElement('iframe'),\
                     {src:'/menu'})),1",
                );
                h.pump_for(500);
                let (still, new) = (find(&mut h, "whole tab"), find(&mut h, "second"));
                r.check(
                    put.is_ok()
                        && ref_in(&still) == ref_in(&framed)
                        && ref_in(&new).starts_with("f3:"),
                    &format!("a frame keeps its name: {still:.200} {new:.300}"),
                );
                let like = find(&mut h, "like");
                let (_, _) = click(&mut h, &ref_in(&like));
                let (like, hidden) = (find(&mut h, "like"), find(&mut h, "remove it"));
                r.check(
                    like.contains("Like 4")
                        && like.contains("\"count\":1")
                        && ref_in(&hidden).is_empty(),
                    &format!("only what the page shows now: {like:.300} {hidden:.100}"),
                );
                let stay = find(&mut h, "stay here");
                let (stayed, took) = click(&mut h, &ref_in(&stay));
                r.check(
                    stayed.contains("\"navigated\":false")
                        && stayed.contains("\"loading\":false")
                        && (Duration::from_millis(200)..Duration::from_secs(2)).contains(&took),
                    &format!("a click that goes nowhere ({took:?}): {stayed:.200}"),
                );
                let within = find(&mut h, "within the frame");
                let (within, _) = click(&mut h, &ref_in(&within));
                r.check(
                    within.contains("\"navigated\":false"),
                    &format!("a frame moved, not the tab: {within:.200}"),
                );
                h.events.borrow_mut().clear();
                let (moved, _) = click(&mut h, &ref_in(&open));
                r.check(
                    moved.contains("\"navigated\":true")
                        && moved.contains("/agent-moves/edit")
                        && moved.contains("Publish draft"),
                    &format!("the page is read after it moved: {moved:.600}"),
                );
                // The address changed without a new page: the tab must not stay "loading".
                h.pump_for(500);
                let events = h.events.borrow().clone();
                let committed = events
                    .iter()
                    .rposition(|e| matches!(e, WebEvent::Committed { .. }));
                let finished = events
                    .iter()
                    .rposition(|e| matches!(e, WebEvent::LoadFinished { .. }));
                r.check(
                    committed.is_some() && finished > committed,
                    &format!("the load ends after `pushState`: {committed:?} {finished:?}"),
                );
                let publish = find(&mut h, "publish");
                r.check(
                    publish.contains("\"count\":1"),
                    &format!("what the page added since is found: {publish:.300}"),
                );
                let (gone, _) = click(&mut h, &ref_in(&open));
                r.check(
                    gone.contains("stale-ref"),
                    &format!("a gone button: {gone:.200}"),
                );
                // Off the frame's link, the whole tab goes to a page whose server is slow.
                let top = find(&mut h, "whole tab");
                let (left, took) = click(&mut h, &ref_in(&top));
                r.check(
                    left.contains("\"navigated\":true") && left.contains("/agent-slow"),
                    &format!("a slow page is waited for ({took:?}): {left:.300}"),
                );
                // The same page again, new: no snapshot names anything on it.
                h.events.borrow_mut().clear();
                let again = h.apply(&Effect::Navigate {
                    tab: T1,
                    url: url(port, "/agent-slow"),
                });
                let fin = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab: T1 });
                r.check(again.is_ok() && fin.is_some(), "the slow page loads again");
                let there = find(&mut h, "arrived here");
                r.check(
                    ref_in(&there)
                        .strip_prefix('e')
                        .and_then(|n| n.parse::<u32>().ok())
                        .is_some_and(|n| n > 2_000),
                    &format!("a page only `find` has seen has numbers of its own: {there:.300}"),
                );
                let (old, _) = click(&mut h, "e2");
                r.check(
                    old.contains("stale-ref"),
                    &format!("a ref of the page before names nothing here: {old:.200}"),
                );
                // A link to the address the tab is on.
                for _ in 0..2 {
                    let send = find(&mut h, "send it");
                    let (sent, took) = click(&mut h, &ref_in(&send));
                    r.check(
                        sent.contains("\"navigated\":true"),
                        &format!(
                            "a new page at the same address ({took:?}): {sent:.200} {send:.300}"
                        ),
                    );
                    h.pump_for(300);
                }
            }
            "agent_fills_what_the_page_keeps_and_says_when_it_does_not" => {
                // `agent_editor.html`: `kept` is what the page keeps, whatever the fields show.
                let words = "ช่างภาพ \"บันทึก\" วันหยุดที่ริมทะเล และเล่าว่าเช้านั้นลมแรงกว่าปกติ ".repeat(6);
                let words = words.trim();
                let long = format!(
                    "{words}\n\n- ข้อแรก “หนึ่ง”\n- ข้อสอง 'สอง'\n- ข้อสาม\n\n{words}\n\n{words}"
                );
                r.check(long.chars().count() > 1_200, "a long text");
                let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
                // The tab is shown, then one that was never shown: an agent works in either.
                // SAFETY: `h.host_hwnd` is our test-owned off-screen window on the UI thread.
                let _shown = unsafe { ShowWindow(h.host_hwnd, SW_SHOWNOACTIVATE) };
                for (tab, form) in [(T1, false), (T2, true)] {
                    let page = url(port, "/agent-editor");
                    let loaded = if form {
                        // Never placed: a tab opened behind another.
                        let made = h.apply(&Effect::CreateView {
                            tab,
                            url: Some(page),
                            private: false,
                            share_store_with: None,
                            store: StoreKey::World,
                        });
                        made.is_ok()
                            && h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab })
                                .is_some()
                    } else {
                        create_and_load(&mut h, tab, page, false, StoreKey::World, r).is_some()
                    };
                    r.check(loaded, "the page loads");
                    let tree = h
                        .agent(|reply| Effect::AgentSnapshot {
                            tab,
                            mode: SnapshotMode::Interactive,
                            ref_id: None,
                            frame: None,
                            max_chars: 20_000,
                            reply,
                            max_units: MAX_EVAL,
                        })
                        .unwrap_or_default();
                    let ref_of = |name: &str| {
                        tree.split_once(&format!("\\\"{name}\\\""))
                            .and_then(|(_, after)| after.split_once("[ref="))
                            .and_then(|(_, id)| id.split_once(']'))
                            .map(|(id, _)| id.to_owned())
                            .unwrap_or_default()
                    };
                    let fill = |h: &mut Harness, fields: &[(&str, &str)]| {
                        let pairs: Vec<_> = fields
                            .iter()
                            .map(|(name, value)| (ref_of(name), (*value).to_owned()))
                            .collect();
                        let said = h.agent(|reply| {
                            if form {
                                return Effect::AgentFillForm {
                                    tab,
                                    fields: pairs,
                                    max_chars: 20_000,
                                    reply,
                                    max_units: MAX_EVAL,
                                };
                            }
                            let (ref_id, value) = pairs.first().cloned().unwrap_or_default();
                            Effect::AgentAct {
                                tab,
                                ref_id,
                                action: AgentAction::Fill,
                                value: Some(value),
                                keys: None,
                                checked: None,
                                max_chars: 20_000,
                                reply,
                                max_units: MAX_EVAL,
                            }
                        });
                        // The words of the result, without the snapshot after it.
                        let said = said.unwrap_or_else(|e| e);
                        said.split("\"snapshot\":")
                            .next()
                            .unwrap_or_default()
                            .to_owned()
                    };
                    let filled =
                        |said: &str| said.contains("filled ") && !said.contains("not filled");
                    for name in ["Story", "Plain", "Area"] {
                        let said = fill(&mut h, &[(name, &long)]);
                        r.check(
                            filled(&said),
                            &format!("{name} is filled (form: {form}): {said:.200}"),
                        );
                        let kept = h.eval(tab, &format!("kept('{name}')")).unwrap_or_default();
                        r.check(
                            flat(&kept) == flat(&long),
                            &format!("the page keeps the text of {name}, and only it: {kept:.300}"),
                        );
                        r.check(
                            kept.lines().count() >= 7,
                            &format!("{name} keeps its lines: {}", kept.lines().count()),
                        );
                    }
                    let said = fill(&mut h, &[("City", "เชียงใหม่")]);
                    let kept = h.eval(tab, "kept('City')").unwrap_or_default();
                    r.check(
                        filled(&said) && kept == "เชียงใหม่",
                        &format!("a scripted input takes the text: {kept} {said:.200}"),
                    );
                    // What the page refuses, changes or moves is not said to be filled.
                    for (name, why) in [
                        ("Stubborn", "does not hold the text"),
                        ("Slow", "does not hold the text"),
                        ("Short", "does not hold the text"),
                        ("Nopaste", "does not hold the text"),
                        ("Swapped", "put another field in its place"),
                        ("Jumpy", "moved the keyboard away"),
                        ("Locked", "switched off or read-only"),
                    ] {
                        if form && name != "Slow" {
                            continue; // the same code, and each waits a second in a hidden tab
                        }
                        let said = fill(&mut h, &[(name, "secret words")]);
                        r.check(
                            said.contains("not filled: ") && said.contains(why),
                            &format!("{name} says it is not filled (form: {form}): {said:.300}"),
                        );
                    }
                    let other = h.eval(tab, "document.querySelector('[aria-label=Other]').value");
                    r.check(
                        other.as_deref() == Ok(""),
                        &format!("nothing typed elsewhere: {other:?}"),
                    );
                    if !form {
                        // Held, in the page's own way: that is not a failure, and is said.
                        for (name, value) in [
                            ("Phone", "0812345678"),
                            ("Card", "4111111111111111"),
                            ("When", "2026-12-26 10:00:00"),
                            ("Tint", "#FF00AA"),
                            ("Listed", "- one\n- two"),
                            ("Grouped", "1234567"),
                            ("Later", "0812345678"),
                        ] {
                            let said = fill(&mut h, &[(name, value)]);
                            r.check(
                                filled(&said)
                                    && said.contains("in its own way")
                                    && !said.contains("4111"),
                                &format!("{name} is filled in the page's way: {said:.300}"),
                            );
                        }
                        for (name, value) in [
                            ("Minus", "-5"),
                            ("Joined", "one\n\ntwo"),
                            ("Oneline", "one\n\ntwo"),
                            ("Digits", "1,5"),
                            ("Digits", "1/2"),
                            ("Dated", "1/12/2026"),
                            ("Lower", "My-Pass"),
                            ("Chip", ""),
                        ] {
                            let said = fill(&mut h, &[(name, value)]);
                            r.check(
                                said.contains("not filled: "),
                                &format!("{name} lost some of {value}: {said:.300}"),
                            );
                        }
                        for name in ["Story", "Plain", "City"] {
                            let said = fill(&mut h, &[(name, "")]);
                            let kept = h.eval(tab, &format!("kept('{name}')")).unwrap_or_default();
                            r.check(
                                filled(&said) && kept.trim().is_empty(),
                                &format!("{name} is emptied: {kept} {said:.300}"),
                            );
                        }
                    }
                    let code = fill(&mut h, &[("Code", "998877")]);
                    r.check(
                        code.contains("not filled: ")
                            && !code.contains("998877")
                            && !code.contains("4455"),
                        &format!("what a code field holds is not told: {code:.300}"),
                    );
                    if form {
                        let said = fill(
                            &mut h,
                            &[
                                ("Story", "one"),
                                ("Plain", "two"),
                                ("Agree", "true"),
                                ("Red", "true"),
                                ("Weekly", "true"),
                                ("Stuck", "true"),
                                ("Undone", "x"),
                                ("Undoer", "y"),
                            ],
                        );
                        let kept = h.eval(
                            tab,
                            "['Story','Plain','Agree','Red','Weekly'].map(kept).join('|')",
                        );
                        r.check(
                            kept.as_deref() == Ok("one|two|true|true|true"),
                            &format!("one call fills each kind of field: {kept:?}"),
                        );
                        r.check(
                            said.matches("\"ok\":true").count() == 6
                                && said.matches("\"ok\":false").count() == 2,
                            &format!("and says which two did not hold: {said:.1500}"),
                        );
                    }
                    if form {
                        let said = fill(&mut h, &[("Later", "0812345678")]);
                        r.check(
                            said.contains("in its own way"),
                            &format!("what the page did a moment later is said: {said:.300}"),
                        );
                        // Judged as a plain field, and a password by the time it is its turn.
                        let said = fill(&mut h, &[("Turner", "x"), ("Turned", "y")]);
                        r.check(
                            said.contains("made the field something else"),
                            &format!("a field that changed is left alone: {said:.500}"),
                        );
                        // Too many slow fields for one call: it answers in time and says which.
                        let many: Vec<_> = ["Plain", "Nopaste", "Listed", "Joined", "Story"]
                            .into_iter()
                            .chain(["Turner", "Plain", "Nopaste"])
                            .map(|name| (name, "late"))
                            .collect();
                        let said = fill(&mut h, &many);
                        r.check(
                            said.contains("\"results\":") && said.contains("out of time"),
                            &format!("a long call says what is left: {said:.900}"),
                        );
                        // Stop, while it works: nothing more is typed.
                        let _ = h.eval(tab, "$('City').value=''");
                        let fields = vec![
                            (ref_of("Plain"), "stopped here".to_owned()),
                            (ref_of("City"), "after stop".to_owned()),
                        ];
                        let _ = h.apply(&Effect::AgentFillForm {
                            tab,
                            fields,
                            max_chars: 20_000,
                            reply: ReplyId(999_999),
                            max_units: MAX_EVAL,
                        });
                        h.pump_for(300);
                        let _ = h.apply(&Effect::AgentCancel {
                            tab,
                            reply: ReplyId(999_999),
                        });
                        h.pump_for(4_000);
                        let after = h.eval(tab, "$('City').value+'|'+kept('Plain')");
                        r.check(
                            after
                                .as_ref()
                                .is_ok_and(|t| t.starts_with('|') && !t.contains("stopped here")),
                            &format!("nothing is typed after Stop: {after:?}"),
                        );
                    }
                    let sent = h.eval(tab, "sent.join(',')");
                    r.check(
                        sent.as_deref() == Ok(""),
                        &format!("nothing was sent: {sent:?}"),
                    );
                }
                // The same editor in another site's frame, which is a process of its own.
                let page = url(port, "/agent-editor-framed");
                let made = create_and_load(&mut h, T3, page, false, StoreKey::World, r);
                r.check(made.is_some(), "the page loads");
                h.pump_for(500);
                let look = |h: &mut Harness| {
                    h.agent(|reply| Effect::AgentSnapshot {
                        tab: T3,
                        mode: SnapshotMode::Full,
                        ref_id: None,
                        frame: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_default()
                };
                let ref_id = look(&mut h)
                    .split_once("\\\"Story\\\"")
                    .and_then(|(_, after)| after.split_once("[ref="))
                    .and_then(|(_, id)| id.split_once(']'))
                    .map(|(id, _)| id.to_owned())
                    .unwrap_or_default();
                r.check(
                    ref_id.starts_with('f'),
                    &format!("a ref in the frame: {ref_id}"),
                );
                let said = h
                    .agent(|reply| Effect::AgentFillForm {
                        tab: T3,
                        fields: vec![(ref_id, "framed words".to_owned())],
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    })
                    .unwrap_or_else(|e| e);
                let after = look(&mut h);
                r.check(
                    said.contains("\"ok\":true")
                        && after.contains("framed words")
                        && !after.contains("old wordsframed"),
                    &format!("an editor in a frame is filled: {said:.300}"),
                );
                // Stop, while a page never drawn is being drawn for a click: no click.
                for (tab, stop) in [(TabId(4), true), (TabId(5), false)] {
                    let made = h.apply(&Effect::CreateView {
                        tab,
                        url: Some(url(port, "/agent-leaf-clear")),
                        private: false,
                        share_store_with: None,
                        store: StoreKey::World,
                    });
                    let loaded = h.wait_for(10_000, |e| *e == WebEvent::LoadFinished { tab });
                    r.check(made.is_ok() && loaded.is_some(), "the page loads");
                    let _ = h.agent(|reply| Effect::AgentSnapshot {
                        tab,
                        mode: SnapshotMode::Interactive,
                        ref_id: None,
                        frame: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    });
                    let reply = ReplyId(888_888);
                    let _ = h.apply(&Effect::AgentAct {
                        tab,
                        ref_id: "e1".to_owned(),
                        action: AgentAction::Click,
                        value: None,
                        keys: None,
                        checked: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    });
                    if stop {
                        let _ = h.apply(&Effect::AgentCancel { tab, reply });
                    }
                    h.pump_for(2_500);
                    let shown = h.eval(tab, "document.querySelector('button').textContent");
                    r.check(
                        shown.as_ref().is_ok_and(|t| t.contains("clicked") != stop),
                        &format!("clicked unless stopped ({stop}): {shown:?}"),
                    );
                }
            }

            "agent_sees_only_the_frames_of_its_own_tab" => {
                // WebView2 lists the frames of every tab; a tab's answers may only hold its own.
                for (tab, path, private) in [
                    (T1, "/agent-nested", false),
                    (T2, "/agent-framed", false),
                    (T3, "/agent-framed", true),
                    (TabId(4), "/second", false),
                    (TabId(5), "/second", true),
                ] {
                    let page = url(port, path);
                    let made = create_and_load(&mut h, tab, page, private, StoreKey::World, r);
                    r.check(made.is_some(), "the page loads");
                }
                h.pump_for(1_000);
                for (tab, mine) in [
                    (T1, &["outer", "deep"][..]),
                    (T2, &["clear", "under"]),
                    (T3, &["clear", "under"]),
                    (TabId(4), &[]),
                    (TabId(5), &[]),
                ] {
                    let tree = h
                        .agent(|reply| Effect::AgentSnapshot {
                            tab,
                            mode: SnapshotMode::Interactive,
                            ref_id: None,
                            frame: None,
                            max_chars: 20_000,
                            reply,
                            max_units: MAX_EVAL,
                        })
                        .unwrap_or_else(|e| e);
                    for name in ["outer", "deep", "clear", "under"] {
                        let seen = tree.matches(&format!("button \\\"{name}")).count();
                        let want = usize::from(mine.contains(&name));
                        r.check(
                            seen == want,
                            &format!("{tab:?}: button {name} seen {seen} times, not {want}"),
                        );
                    }
                    // A frame that is not its own cannot be named either.
                    let act = h.agent(|reply| Effect::AgentAct {
                        tab,
                        ref_id: format!("f{}:e1", mine.len().saturating_add(1)),
                        action: AgentAction::Click,
                        value: None,
                        keys: None,
                        checked: None,
                        max_chars: 20_000,
                        reply,
                        max_units: MAX_EVAL,
                    });
                    r.check(
                        !act.as_ref().is_ok_and(|a| a.contains("clicked")),
                        &format!("{tab:?}: no click in another tab's frame: {act:?}"),
                    );
                }
            }

            other => {
                r.check(false, &format!("unknown test {other}"));
            }
        }

        h.shutdown();
    }

    pub(super) fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let filter: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
        let chosen: Vec<&str> = TESTS
            .iter()
            .chain(live_work::TESTS)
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
                println!("test {t} ... ignored, needs WebView2 UI session");
            }
            println!(
                "\ntest result: ok. 0 passed; 0 failed; {} ignored; 0 measured; 0 filtered out\n",
                chosen.len()
            );
            return;
        }

        let port = match serve() {
            Ok(p) => p,
            Err(e) => {
                println!("cannot start loopback fixture server: {e}");
                std::process::exit(1);
            }
        };
        println!(
            "\nrunning {} tests (WebView2 live, pages on 127.0.0.1:{port})",
            chosen.len()
        );
        let mut failed_tests = 0_usize;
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
            run_test(t, port, &mut r);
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
        let ok = failed_tests == 0 && total.failed == 0;
        println!(
            "\ntest result: {}. {} passed; {} failed; {} checks passed; {} checks failed\n",
            if ok { "ok" } else { "FAILED" },
            chosen.len().saturating_sub(failed_tests),
            failed_tests,
            total.passed,
            total.failed
        );
        std::process::exit(i32::from(!ok));
    }
}
