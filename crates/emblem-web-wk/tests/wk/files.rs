//! The system's file window for a page that asks for a file (`files`): real clicks on a page's
//! upload buttons, as sites make them (a button that clicks a hidden file field).

use emblem_engine::cmds::{
    AgentAction, DEFAULT_SNAPSHOT_CHARS, MAX_SNAPSHOT_EVAL_UNITS, SnapshotMode,
    agent_snapshot_script,
};
use objc2_app_kit::NSOpenPanel;

use super::*;

pub(super) const TESTS: &[&str] = &[
    "files_an_upload_button_opens_the_file_window",
    "files_the_file_window_goes_with_its_page",
    "files_an_agents_click_opens_no_file_window",
];

/// Three upload buttons over hidden fields. The body counts what the page hears: `cancel` and
/// `change` events.
const PAGE: &str = r#"<!doctype html><title>files</title>
<body data-cancel="0" data-change="0">
<input type="file" id="f1" hidden accept="image/*"><input type="file" id="f2" hidden multiple>
<input type="file" id="f3" hidden webkitdirectory>
<button id="one" style="width:200px;height:60px">Upload photo</button>
<button id="many" style="width:200px;height:60px">Upload photos</button>
<button id="folder" style="width:200px;height:60px">Upload folder</button>
<script>
for (const [button, field] of [['one', 'f1'], ['many', 'f2'], ['folder', 'f3']]) {
  const input = document.getElementById(field);
  document.getElementById(button).onclick = () => input.click();
  for (const kind of ['cancel', 'change']) {
    input.addEventListener(kind, () => { document.body.dataset[kind]++; });
  }
}
</script>"#;

/// The page of `path`, when it is one of these tests'.
pub(super) fn page(path: &str) -> Option<&'static str> {
    path.starts_with("/files/upload").then_some(PAGE)
}

/// The file window on the harness's window, once it is up.
fn file_window(h: &mut H, ms: u64) -> Option<Retained<NSOpenPanel>> {
    let window = h.window.clone();
    h.until(ms, |_| window.attachedSheet().is_some());
    window.attachedSheet()?.downcast::<NSOpenPanel>().ok()
}

fn gone(h: &mut H) -> bool {
    let window = h.window.clone();
    h.until(3000, |_| window.attachedSheet().is_none())
}

/// How often the page heard `cancel` and `change`, once that is `want` (or after 3 s).
fn heard(h: &mut H, want: &str) -> String {
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        let got = h
            .eval(
                T1,
                "document.body.dataset.cancel + ' ' + document.body.dataset.change",
            )
            .unwrap_or_else(|e| e);
        if got == want || Instant::now() >= until {
            return got;
        }
        h.spin(50);
    }
}

fn files_an_upload_button_opens_the_file_window(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/files/upload", false);
    // (button, several files, files, folders)
    for (at, (id, several, files, folders)) in [
        ("one", false, true, false),
        ("many", true, true, false),
        ("folder", false, false, true),
    ]
    .into_iter()
    .enumerate()
    {
        let clicked = click_id(&mut h, T1, id);
        let Some(panel) = file_window(&mut h, 5000) else {
            r.check(id, false, format!("no file window (clicked: {clicked})"));
            return;
        };
        let got = (
            panel.allowsMultipleSelection(),
            panel.canChooseFiles(),
            panel.canChooseDirectories(),
        );
        r.check(
            &format!("{id}: a file window that takes what the field takes"),
            got == (several, files, folders),
            format!("{got:?}"),
        );
        // SAFETY: the panel's own Cancel action, with no sender, on the main thread.
        unsafe { panel.cancel(None) };
        let gone = gone(&mut h);
        let want = format!("{} 0", at + 1);
        let page = heard(&mut h, &want);
        r.check(
            &format!("{id}: Cancel takes it away and the page hears one cancel"),
            gone && page == want,
            format!("gone {gone}, cancel and change events: {page}"),
        );
    }
}

fn files_the_file_window_goes_with_its_page(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/files/upload", false);
    click_id(&mut h, T1, "one");
    let up = file_window(&mut h, 5000).is_some();
    let url = h.url("/files/upload?next");
    let sent = h.apply(Effect::Navigate { tab: T1, url });
    h.wait(5000, |e| matches!(e, WebEvent::Committed { .. }));
    r.check(
        "a new page takes the file window away",
        up && sent.is_ok() && gone(&mut h),
        format!("up {up}, {sent:?}"),
    );
    h.wait(5000, |e| *e == WebEvent::LoadFinished { tab: T1 });
    click_id(&mut h, T1, "one");
    let up = file_window(&mut h, 5000).is_some();
    let closed = h.apply(Effect::DestroyView {
        tab: T1,
        snapshot: false,
    });
    r.check(
        "the new page can ask too, and closing the tab takes the file window away",
        up && closed.is_ok() && gone(&mut h),
        format!("up {up}, {closed:?}"),
    );
}

fn files_an_agents_click_opens_no_file_window(mtm: MainThreadMarker, port: u16, r: &mut Report) {
    let Some(mut h) = H::new(mtm, port, r) else {
        return;
    };
    h.open(T1, "/files/upload", false);
    let tree = h
        .eval(
            T1,
            &agent_snapshot_script(SnapshotMode::Interactive, None, DEFAULT_SNAPSHOT_CHARS),
        )
        .unwrap_or_else(|e| e);
    // `button "Upload photo" [ref=e1]`, inside JSON.
    let Some(ref_id) = tree
        .split_once("Upload photo\\\" [ref=")
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(id, _)| id.to_owned())
    else {
        r.check("the snapshot names the button", false, tree);
        return;
    };
    let reply = ReplyId(7000);
    let sent = h.apply(Effect::AgentAct {
        tab: T1,
        ref_id,
        action: AgentAction::Click,
        value: None,
        keys: None,
        checked: None,
        max_chars: DEFAULT_SNAPSHOT_CHARS,
        reply,
        max_units: MAX_SNAPSHOT_EVAL_UNITS,
    });
    let done = h.wait(
        5000,
        |e| matches!(e, WebEvent::EvalResult { reply: r, .. } if *r == reply),
    );
    let page = heard(&mut h, "1 0");
    let up = file_window(&mut h, 1000).is_some();
    r.check(
        "an agent's click reaches the button, and no file window comes up",
        sent.is_ok() && done.is_some() && page == "1 0" && !up,
        format!("cancel and change events: {page}, file window: {up}"),
    );
}

pub(super) fn run(name: &str, mtm: MainThreadMarker, port: u16, r: &mut Report) -> bool {
    match name {
        "files_an_upload_button_opens_the_file_window" => {
            files_an_upload_button_opens_the_file_window(mtm, port, r);
        }
        "files_the_file_window_goes_with_its_page" => {
            files_the_file_window_goes_with_its_page(mtm, port, r);
        }
        "files_an_agents_click_opens_no_file_window" => {
            files_an_agents_click_opens_no_file_window(mtm, port, r);
        }
        _ => return false,
    }
    true
}
