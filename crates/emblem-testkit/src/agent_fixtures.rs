//! HTML fixture pages for `emblem-mcp` v2 Phase 1 tests (ADR-009, loopback `127.0.0.1` only).
//!
//! Shared across unit tests, WebKit live tests (`crates/emblem-web-wk/tests/wk.rs`), and
//! WebView2 live tests (Slice 1g).

/// Rich form fixture exercising role/name computation, `<label for>`, `<select>` selected option,
/// checkbox state, password masking (`"•••"`), single-character buttons (`"+"`, `"-"`), ARIA
/// combobox, open Shadow DOM radio group, and hidden/`aria-hidden` exclusion.
pub const FORM_FIXTURE: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Agent Snapshot Form</title></head>
<body>
  <main>
    <h1>Checkout</h1>
    <p>Enter your shipping details.</p>
    <p aria-hidden="true">Hidden aria-hidden secret</p>
    <p style="display:none">Hidden display-none secret</p>

    <form aria-label="Shipping">
      <label for="email">Email address</label>
      <input id="email" type="email" value="ada@example.test" required>

      <label for="pw">Password</label>
      <input id="pw" type="password" value="super-secret-password">

      <label for="country">Country</label>
      <select id="country">
        <option value="jp">Japan</option>
        <option value="th" selected>Thailand</option>
        <option value="us">United States</option>
      </select>

      <label><input id="agree" type="checkbox" checked> Agree to terms</label>

      <div role="combobox" aria-label="Delivery speed" aria-expanded="false" aria-valuetext="Express" tabindex="0">Express</div>

      <div id="qty">
        <button type="button">-</button>
        <span id="qty-val">1</span>
        <button type="button">+</button>
      </div>

      <div id="shadow-host"></div>

      <button type="submit">Place order</button>
    </form>
  </main>
  <script>
    const host = document.getElementById('shadow-host');
    const sr = host.attachShadow({ mode: 'open' });
    sr.innerHTML = `
      <div role="radiogroup" aria-label="Gift wrap">
        <label><input type="radio" name="wrap" value="no" checked> No wrap</label>
        <label><input type="radio" name="wrap" value="yes"> Ribbon wrap</label>
      </div>
    `;
    window.__pageCheckAgent = function () {
      return typeof window.__emblemAgent;
    };
  </script>
</body>
</html>
"#;

/// Dynamic fixture for ref stability (unchanged role+name keeps `e<N>`) and stale-ref detection
/// when an element is removed from the DOM.
pub const DYNAMIC_FIXTURE: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Agent Dynamic</title></head>
<body>
  <button id="keep">Keep me</button>
  <button id="drop">Drop me</button>
  <div id="box">
    <a href="https://example.test/one">First link</a>
  </div>
</body>
</html>
"#;

/// Builds a large fixture with `count` interactive buttons to exercise `max_chars` truncation.
pub fn large_fixture(count: usize) -> String {
    let mut html = String::from(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Large List</title></head><body><h1>Items</h1><ul>",
    );
    for i in 1..=count {
        html.push_str(&format!(
            "<li><button type=\"button\">Action item number {i}</button></li>"
        ));
    }
    html.push_str("</ul></body></html>");
    html
}

/// Same-origin iframe child fixture for Slice 1b (`WKFrameInfo` + multi-frame snapshot).
pub const IFRAME_CHILD_SAME_ORIGIN: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Address Frame</title></head>
<body>
  <h2>Address</h2>
  <label for="street">Street</label>
  <input id="street" type="text" value="123 Main St">
  <button type="button">Save address</button>
</body>
</html>
"#;

/// Cross-origin iframe child fixture (served on `localhost` while host is on `127.0.0.1`).
pub const IFRAME_CHILD_CROSS_ORIGIN: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Payment Frame</title></head>
<body>
  <h2>Payment</h2>
  <label for="pin">Card PIN</label>
  <input id="pin" type="password" value="4242">
  <button type="button">Authorize</button>
</body>
</html>
"#;

/// Host page containing one same-origin iframe (`127.0.0.1`) and one cross-origin iframe
/// (`localhost`) on `port`.
pub fn iframes_host_fixture(port: u16) -> String {
    format!(
        r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Iframes Host</title></head>
<body>
  <h1>Checkout Frames</h1>
  <button type="button">Main continue</button>
  <iframe id="same" title="Address" src="http://127.0.0.1:{port}/agent/frame-same"></iframe>
  <iframe id="cross" title="Payment" src="http://localhost:{port}/agent/frame-cross"></iframe>
</body>
</html>
"#
    )
}

/// Interactive fixture for Slice 1c (`agent.act`): ARIA combobox with listbox options, Shadow DOM
/// radio group, `<select>` state, one-character counter buttons (`"+"`/`"-"`), and payment fields
/// (`cc-number`, `cc-csc`, `cc-exp`) that must always be masked as `"•••"`.
/// MCP 3e-i: the confirmation hand test's shop (`scripts/try-agent-confirm.py`): a form with a
/// "Place order" submit button, a password field, a `download` link and a link carrying a long
/// query to another origin.
pub const CONFIRM_FIXTURE: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Confirm test shop</title></head>
<body>
<h1>Confirm test shop</h1>
<form action="/ordered" method="get">
  <label>Email <input type="email" name="email" autocomplete="email"></label>
  <label>Password <input type="password" name="pw" autocomplete="current-password"></label>
  <button id="order">Place order</button>
</form>
<p><a href="/report.csv" download>Get report</a></p>
<p><a href="http://127.0.0.1:9/collect?data=xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx">Continue to partner</a></p>
</body></html>"#;

pub const ACT_FIXTURE: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Agent Act Fixture</title></head>
<body>
  <main>
    <h1>Checkout Act</h1>
    <form aria-label="Order">
      <label for="email">Email</label>
      <input id="email" type="email" value="ada@example.test">

      <label for="ccnum">Card number</label>
      <input id="ccnum" type="text" autocomplete="cc-number" value="4000111122223333">

      <label for="cccsc">Security code</label>
      <input id="cccsc" type="text" autocomplete="cc-csc" value="987">

      <label for="ccexp">Expiration</label>
      <input id="ccexp" type="text" autocomplete="cc-exp" value="12/29">

      <label for="country">Country</label>
      <select id="country">
        <option value="jp">Japan</option>
        <option value="th" selected>Thailand</option>
        <option value="us">United States</option>
      </select>

      <label><input id="agree" type="checkbox"> Agree</label>

      <div id="speed" role="combobox" aria-label="Delivery speed" aria-expanded="false" aria-controls="speed-list" aria-valuetext="Standard" tabindex="0">Standard</div>
      <div id="speed-list" role="listbox" hidden>
        <div role="option" data-value="Standard">Standard</div>
        <div role="option" data-value="Express">Express</div>
      </div>

      <div id="qty">
        <button id="dec" type="button">-</button>
        <span id="qty-val">1</span>
        <button id="inc" type="button">+</button>
      </div>

      <div id="shadow-host"></div>
    </form>
  </main>
  <script>
    const qtyVal = document.getElementById('qty-val');
    document.getElementById('inc').addEventListener('click', () => {
      qtyVal.textContent = String(parseInt(qtyVal.textContent, 10) + 1);
    });
    document.getElementById('dec').addEventListener('click', () => {
      qtyVal.textContent = String(parseInt(qtyVal.textContent, 10) - 1);
    });

    const speed = document.getElementById('speed');
    const speedList = document.getElementById('speed-list');
    speed.addEventListener('click', () => {
      const open = speed.getAttribute('aria-expanded') === 'true';
      speed.setAttribute('aria-expanded', open ? 'false' : 'true');
      speedList.hidden = open;
    });
    for (const opt of speedList.querySelectorAll('[role="option"]')) {
      opt.addEventListener('click', () => {
        const val = opt.getAttribute('data-value');
        speed.textContent = val;
        speed.setAttribute('aria-valuetext', val);
        speed.setAttribute('aria-expanded', 'false');
        speedList.hidden = true;
      });
    }

    const host = document.getElementById('shadow-host');
    const sr = host.attachShadow({ mode: 'open' });
    sr.innerHTML = `
      <div role="radiogroup" aria-label="Gift wrap">
        <label><input type="radio" name="wrap" value="no" checked> No wrap</label>
        <label><input type="radio" name="wrap" value="yes"> Ribbon wrap</label>
      </div>
    `;
  </script>
</body>
</html>
"#;

/// Fixture for Slice 1e obscured-click hit-testing (`elementFromPoint`): `#pay-btn` is covered by
/// `#cookie-banner` until `#dismiss-banner` is clicked.
pub const OBSCURED_FIXTURE: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Obscured Target Fixture</title></head>
<body style="margin:0;padding:0;">
  <button id="pay-btn" style="position:fixed;left:40px;top:40px;width:200px;height:60px;">Pay now</button>
  <div id="cookie-banner" role="dialog" aria-label="Cookie consent"
       style="position:fixed;left:0;top:0;width:320px;height:140px;background:#eee;z-index:10;">
    <p>Accept cookies to continue</p>
    <button id="dismiss-banner" style="position:fixed;left:360px;top:40px;width:160px;height:50px;">Dismiss banner</button>
  </div>
  <p id="pay-status">pending</p>
  <script>
    document.getElementById('pay-btn').addEventListener('click', () => {
      document.getElementById('pay-status').textContent = 'paid';
    });
    document.getElementById('dismiss-banner').addEventListener('click', () => {
      document.getElementById('cookie-banner').remove();
    });
  </script>
</body>
</html>
"#;

/// Clicks an agent must not make, and ones it must (#153): a button under a cookie banner, one with
/// no size, one parked outside the view; a clear button, a checkbox with no size of its own that is
/// drawn by its label, one whose label is mostly a link, a button with no box of its own, and a
/// custom element whose button is in its shadow tree (clicked by the button's ref, not by the
/// element's: #177). `window.log` lists what was clicked. The same covered button is in a frame ([`COVERED_FRAME_FIXTURE`]).
pub const COVERED_FIXTURE: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Covered</title></head>
<body style="margin:0">
  <button id="pay" style="position:fixed;left:40px;top:40px">Pay now</button>
  <div style="position:fixed;left:0;top:0;width:300px;height:150px;background:#eee">Cookies</div>
  <button id="ghost" style="position:fixed;left:400px;top:40px;width:0;height:0;padding:0;border:0;overflow:hidden">Ghost</button>
  <button id="parked" style="position:fixed;left:-5000px;top:40px">Parked</button>
  <button id="go" style="position:fixed;left:400px;top:100px">Go on</button>
  <label style="position:fixed;left:400px;top:160px"><input id="sub" type="checkbox" style="appearance:none;position:absolute;width:0;height:0;margin:0">Subscribe</label>
  <label style="position:fixed;left:40px;top:300px"><input id="terms" type="checkbox" style="appearance:none;position:absolute;width:0;height:0;margin:0">OK <a href="/second">to all of the terms and more</a></label>
  <div style="position:fixed;left:40px;top:360px"><button id="boxless" style="display:contents"><span>Boxless</span></button></div>
  <x-button id="host" role="button" aria-label="Custom" style="position:fixed;left:400px;top:220px"></x-button>
  <iframe title="Frame" src="/agent/covered-frame" style="position:fixed;left:400px;top:280px;width:320px;height:200px"></iframe>
  <script>
    window.log = [];
    for (const id of ["pay", "ghost", "parked", "go", "sub", "terms", "boxless"]) {
      document.getElementById(id).addEventListener("click", (e) => log.push(id + "-" + e.isTrusted));
    }
    const host = document.getElementById("host");
    host.attachShadow({ mode: "open" }).innerHTML = "<button>Inner</button>";
    host.addEventListener("click", (e) => log.push("host-" + e.isTrusted));
  </script>
</body>
</html>
"#;

/// The frame of [`COVERED_FIXTURE`]: a covered button and a clear one.
pub const COVERED_FRAME_FIXTURE: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Covered frame</title></head>
<body style="margin:0">
  <button id="pay" style="position:fixed;left:20px;top:20px">Pay in frame</button>
  <div style="position:fixed;left:0;top:0;width:200px;height:80px;background:#eee">Cookies</div>
  <button id="go" style="position:fixed;left:20px;top:120px">Go in frame</button>
  <script>
    window.log = [];
    for (const id of ["pay", "go"]) {
      document.getElementById(id).addEventListener("click", () => log.push(id));
    }
  </script>
</body>
</html>
"#;

/// Frames an agent must not click into, and ones it must (#156): what covers a frame is drawn by a
/// page around it, and most are on another origin (`localhost`, not `127.0.0.1`), so no page can look
/// into the next. Each innermost frame is [`framed_leaf`], one button with the name in its address.
pub fn framed_fixture(port: u16) -> String {
    let same = format!("http://127.0.0.1:{port}/agent/leaf");
    let cross = format!("http://localhost:{port}/agent/leaf");
    let mid = format!("http://localhost:{port}/agent/mid");
    let frame = |url: &str, left: u32, top: u32| {
        format!(
            r#"<iframe src="{url}" style="position:absolute;left:{left}px;top:{top}px;width:220px;height:80px;border:3px solid;padding:5px"></iframe>"#
        )
    };
    let cover = |left: u32, top: u32| {
        format!(
            r#"<div role="dialog" aria-label="Cookies" style="position:absolute;left:{left}px;top:{top}px;width:240px;height:100px;background:#eee"></div>"#
        )
    };
    format!(
        r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Framed</title></head>
<body style="margin:0;height:3000px">
  {same_clear}{same_under}{cover_a}
  {cross_clear}{cross_under}{cover_b}
  {mid_clear}{mid_under}{cover_c}{mid_covers}
  {below}
  <div id="host" style="position:absolute;left:0;top:450px"></div>
  <script>
    document.getElementById("host").attachShadow({{ mode: "open" }}).innerHTML =
      '<iframe src="{cross}?Shadow-clear" style="position:absolute;left:0;top:0;width:220px;height:80px"></iframe>' +
      '<iframe src="{cross}?Shadow-under" style="position:absolute;left:260px;top:0;width:230px;height:80px"></iframe>' +
      '<div style="position:absolute;left:260px;top:0;width:260px;height:100px;background:#eee"></div>';
  </script>
</body>
</html>
"#,
        same_clear = frame(&format!("{same}?Same-clear"), 0, 0),
        same_under = frame(&format!("{same}?Same-under"), 260, 0),
        cover_a = cover(260, 0),
        cross_clear = frame(&format!("{cross}?Cross-clear"), 0, 110),
        cross_under = frame(&format!("{cross}?Cross-under"), 260, 110),
        cover_b = cover(260, 110),
        mid_clear = frame(&format!("{mid}?Deep-clear"), 0, 220),
        mid_under = frame(&format!("{mid}?Deep-under"), 260, 220),
        cover_c = cover(260, 220),
        mid_covers = frame(&format!("{mid}?Deep-inside-cover"), 0, 330),
        below = frame(&format!("{cross}?Below"), 0, 2400),
    )
}

/// The name in the address of a page of [`framed_fixture`].
fn framed_name(path: &str) -> &str {
    path.split_once('?').map_or("", |(_, name)| name)
}

/// The innermost frame of [`framed_fixture`]: a button that says so when it was clicked.
pub fn framed_leaf(path: &str) -> String {
    let name = framed_name(path);
    format!(
        r#"<!doctype html><title>Leaf</title><body style="margin:0"><button style="margin:8px" onclick="this.textContent += ' clicked'">{name}</button></body>"#
    )
}

/// A frame of [`framed_fixture`] with the innermost one in it, on the first page's origin. The one
/// named `...cover` draws something over it.
pub fn framed_middle(port: u16, path: &str) -> String {
    let name = framed_name(path);
    let cover = if name.ends_with("cover") {
        r#"<div id="over" style="position:absolute;inset:0;background:#eee"></div>"#
    } else {
        ""
    };
    format!(
        r#"<!doctype html><title>Middle</title><body style="margin:0"><iframe src="http://127.0.0.1:{port}/agent/leaf?{name}" style="position:absolute;left:4px;top:4px;width:200px;height:60px;border:0"></iframe>{cover}</body>"#
    )
}

/// Fixture for Slice 1e `agent.waitFor` (`load`, `text`, `ref_visible`, `ref_gone`,
/// `network_idle`) and `agent.handleDialog` (`alert`, `confirm`, `prompt`).
pub const WAIT_AND_DIALOG_FIXTURE: &str = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Wait and Dialog Fixture</title></head>
<body>
  <main>
    <button id="trigger-async">Start async</button>
    <button id="spinner">Loading…</button>
    <button id="reveal-btn" style="display:none;">Ready action</button>
    <p id="async-text"></p>

    <button id="btn-alert">Open alert</button>
    <button id="btn-confirm">Open confirm</button>
    <button id="btn-prompt">Open prompt</button>
    <p id="dialog-result">none</p>
  </main>
  <script>
    document.getElementById('trigger-async').addEventListener('click', () => {
      setTimeout(() => {
        document.getElementById('spinner').style.display = 'none';
        document.getElementById('reveal-btn').style.display = 'inline-block';
        document.getElementById('async-text').textContent = 'Order confirmed #42';
      }, 120);
    });
    document.getElementById('btn-alert').addEventListener('click', () => {
      alert('Saved successfully');
      document.getElementById('dialog-result').textContent = 'alert-ok';
    });
    document.getElementById('btn-confirm').addEventListener('click', () => {
      const ok = confirm('Delete item?');
      document.getElementById('dialog-result').textContent = ok ? 'confirm-yes' : 'confirm-no';
    });
    document.getElementById('btn-prompt').addEventListener('click', () => {
      const ans = prompt('Your name?', 'Ada');
      document.getElementById('dialog-result').textContent = ans === null ? 'prompt-cancel' : 'prompt:' + ans;
    });
  </script>
</body>
</html>
"#;
