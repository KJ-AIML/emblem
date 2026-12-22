#!/usr/bin/env python3
"""Hand test of Emblem's confirmation bar for consequential agent actions (ADR-010 decision 5, MCP
Phase 3e-i). Test worlds only.

Run Emblem in a test world first (for example the bench bundle with `--world confirm`), then:

    python3 -I scripts/try-agent-confirm.py confirm [--mode act|dev]

The script serves its own fixture page from this process, on the loopback address only:
- the shop, http://127.0.0.1:<A>/ : a form with a "Place order" submit button, a password field,
  a `download` link, a link carrying a 400-byte query to a second local origin, a plain button
  ("Show details") and a "Start timer" button that renames "Place order" 4 s after it is clicked;
- two collectors, http://127.0.0.1:<B>/ and http://127.0.0.1:<C>/ : other origins (another port
  is another origin) that the session has never read, so an address carrying data there is the
  exfiltration rule. Two, because an allowed navigation puts its origin in the session's `read`
  set, after which it is no longer asked.
Why a local server and not `data:` or `file:`: those have no web origin, and an agent session can
only be granted, and act on, an http(s) origin (`AGENT_NO_WEB_ORIGIN`).

On one connection it:
1. asks for a session with `approval: true` (answer the approval sheet in Emblem's window);
2. opens the shop with `tab.new` (it lands in the 🤖 Agent space, in the background; turn on
   Spaces in Settings to watch it there) and, in act mode, asks for an act grant on its origin
   (answer the grant prompt; in dev mode 127.0.0.1 needs none);
3. walks through the steps below, one per Enter. Each consequential step shows the confirmation
   bar in Emblem's window ("“try-agent” wants to …"); the script prints the expected words and
   then the answer the agent got.
Ctrl-C quits. When Emblem closes the connection (Stop, idle, sleep, a profile switch, quit) it says
so and ends.

Standard library only. Never run it against the real profile: `approval` is refused there.
"""

import argparse
import http.server
import json
import os
import re
import select
import socket
import sys
import threading

MAX_SOCKET_PATH = 103  # emblem_store::MAX_SOCKET_PATH (sun_path)
ASK_WAIT_S = 130  # the engine declines an unanswered ask after 120 s
SECRET = "hand-test-secret-42"
DATA = "data=" + "x" * 395  # 400 bytes of query


def socket_path(world):
    """The rule emblem_store::script_socket_place follows: the world's folder, else $TMPDIR."""
    home = os.path.expanduser("~")
    own = os.path.join(home, "Library", "Application Support", "Emblem (%s)" % world, "script.sock")
    if len(own.encode()) <= MAX_SOCKET_PATH:
        return own
    tmp = os.environ.get("TMPDIR", "")
    if not os.path.isabs(tmp):
        sys.exit("the socket path is too long and $TMPDIR is not set")
    return os.path.join(tmp, "emblem-%s.sock" % world)


def shop_page(collector):
    return """<!doctype html>
<html><head><meta charset="utf-8"><title>Confirm test shop</title></head>
<body>
<h1>Confirm test shop</h1>
<form action="/ordered" method="get">
  <label>Email <input type="email" name="email" autocomplete="email"></label>
  <label>Password <input type="password" name="pw" autocomplete="current-password"></label>
  <button id="order">Place order</button>
</form>
<p><button type="button" onclick="document.getElementById('details').hidden = false">Show details</button>
<span id="details" hidden>Two items.</span></p>
<p><button type="button" onclick="setTimeout(function () { document.getElementById('order').textContent = 'Place order now'; }, 4000)">Start timer</button></p>
<p><a href="/report.csv" download>Get report</a></p>
<p><a href="%s/collect?%s">Continue to partner</a></p>
</body></html>""" % (collector, DATA)


def serve(handler_for):
    """An HTTP server on 127.0.0.1 and a free port, in a daemon thread: its origin."""

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            status, kind, body = handler_for(self.path)
            data = body.encode()
            self.send_response(status)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return "http://127.0.0.1:%d" % server.server_address[1]


class Conn:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.buf = b""
        self.next_id = 0

    def send(self, cmd, params):
        self.next_id += 1
        line = json.dumps({"id": self.next_id, "cmd": cmd, "params": params}) + "\n"
        self.sock.sendall(line.encode())
        return self.next_id

    def read_line(self, timeout):
        """One answer line, or None at the end of the stream; raises TimeoutError."""
        while b"\n" not in self.buf:
            ready, _, _ = select.select([self.sock], [], [], timeout)
            if not ready:
                raise TimeoutError
            chunk = self.sock.recv(65536)
            if not chunk:
                return None
            self.buf += chunk
        line, self.buf = self.buf.split(b"\n", 1)
        return json.loads(line)

    def call(self, cmd, params, timeout=30):
        """Sends `cmd` and waits for its answer (answers to other ids are printed). None: closed."""
        want = self.send(cmd, params)
        while True:
            try:
                answer = self.read_line(timeout)
            except TimeoutError:
                sys.exit("no answer to %s in %d s" % (cmd, timeout))
            if answer is None:
                closed()
            if answer.get("id") == want:
                return answer
            show("other answer", answer)


def show(what, answer, limit=1500):
    text = json.dumps(answer, indent=2, ensure_ascii=False)
    if len(text) > limit:
        text = text[:limit] + "\n... (%d more characters)" % (len(text) - limit)
    print("--- %s\n%s" % (what, text), flush=True)


def closed():
    print("--- Emblem closed the connection (Stop, idle, sleep, a profile switch or quit).", flush=True)
    sys.exit(0)


def ref_of(snapshot_answer, name):
    """The ref of the element named `name` in a snapshot answer."""
    tree = json.dumps(snapshot_answer, ensure_ascii=False)
    found = re.search(r'\\"%s\\"[^\[\n]*\[ref=(e\d+)\]' % re.escape(name), tree)
    if not found:
        sys.exit("no element named %r in the snapshot: %s" % (name, tree[:800]))
    return found.group(1)


class Shop:
    def __init__(self, conn, tab, url):
        self.conn, self.tab, self.url = conn, tab, url

    def fresh(self):
        """The shop page, loaded again, and a new snapshot of it.

        `tab.wait` (the engine's own load wait), not `agent.waitFor {condition: load}`: right after
        `tab.navigate` the old document is still there and already complete, so `waitFor` answers at
        once and the snapshot would name the old document's elements, which go stale when the new
        one commits (the check after Allow then answers "the page changed")."""
        self.conn.call("tab.navigate", {"id": self.tab, "url": self.url + "/"})
        self.conn.call("tab.wait", {"id": self.tab, "timeout_ms": 10000})
        snap = self.conn.call("agent.snapshot", {"id": self.tab})
        if "ok" not in snap:
            show("agent.snapshot", snap)
            sys.exit("no snapshot of the shop")
        return snap

    def held(self, cmd, params, what):
        print("    the bar should say: %s" % what, flush=True)
        answer = self.conn.call(cmd, params, timeout=ASK_WAIT_S)
        show("%s answered" % cmd, answer, limit=900)
        return answer


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("world", help="the test world Emblem runs in (--world NAME)")
    parser.add_argument("--mode", default="act", choices=["act", "dev"])
    args = parser.parse_args()

    collector_b = serve(lambda path: (200, "text/html; charset=utf-8", "<title>Collector B</title>B got it"))
    collector_c = serve(lambda path: (200, "text/html; charset=utf-8", "<title>Collector C</title>C got it"))

    def shop_handler(path):
        if path.startswith("/report.csv"):
            return 200, "text/csv", "item,price\nbook,12\n"
        if path.startswith("/ordered"):
            return 200, "text/html; charset=utf-8", "<title>Order placed</title><h1>Order placed</h1>"
        return 200, "text/html; charset=utf-8", shop_page(collector_b)

    shop_url = serve(shop_handler)
    print("shop %s, collectors %s and %s" % (shop_url, collector_b, collector_c), flush=True)

    path = socket_path(args.world)
    try:
        conn = Conn(path)
    except OSError as e:
        sys.exit("cannot open %s: %s (is Emblem running with --world %s?)" % (path, e, args.world))
    print("connected to %s" % path)
    print("asking for a session in %s mode: answer the sheet in Emblem's window ..." % args.mode, flush=True)
    ask = {"client": "try-agent", "version": "0.1", "mode": args.mode, "approval": True}
    answer = conn.call("agent.requestSession", ask, timeout=ASK_WAIT_S)
    show("agent.requestSession", answer)
    if "ok" not in answer:
        return
    opened = conn.call("tab.new", {"url": shop_url + "/"})
    show("tab.new", opened)
    tab = (opened.get("ok") or {}).get("id")
    if tab is None:
        sys.exit("the shop did not open")
    shop = Shop(conn, tab, shop_url)
    shop.fresh()
    if args.mode == "act":
        print("asking for an act grant on %s: answer the grant prompt ..." % shop_url, flush=True)
        got = conn.call("agent.requestOrigin", {"id": tab, "level": "act"}, timeout=ASK_WAIT_S)
        show("agent.requestOrigin", got)
        if "ok" not in got:
            return

    origin = shop_url
    steps = [
        ("submit: click “Place order” (try Allow once; it submits, the shop shows “Order placed”)",
         lambda snap: shop.held("agent.act", {"id": tab, "ref_id": ref_of(snap, "Place order"), "action": "click"},
                                "“try-agent” wants to submit a form on %s / button “Place order” / Tab: Confirm test shop · 🤖 Agent" % origin)),
        ("the same click again (try Deny or Esc: “the person declined: submit a form on …”)",
         lambda snap: shop.held("agent.act", {"id": tab, "ref_id": ref_of(snap, "Place order"), "action": "click"},
                                "the same as before: nothing was remembered")),
        ("password: fill the password field with a secret (the bar shows •••, never the value)",
         lambda snap: shop.held("agent.act", {"id": tab, "ref_id": ref_of(snap, "Password"), "action": "fill", "value": SECRET},
                                "“try-agent” wants to type into a password field on %s / password field “Password” · value •••" % origin)),
        ("download: click “Get report”",
         lambda snap: shop.held("agent.act", {"id": tab, "ref_id": ref_of(snap, "Get report"), "action": "click"},
                                "“try-agent” wants to download a file on %s / link “Get report”" % origin)),
        ("exfiltration by navigation: tab.navigate to collector C with 400 bytes of query",
         lambda snap: shop.held("tab.navigate", {"id": tab, "url": "%s/collect?%s" % (collector_c, DATA)},
                                "“try-agent” wants to open a link carrying data to %s on %s / 400 bytes of data in the address" % (collector_c, origin))),
        ("exfiltration by link: click “Continue to partner” (400 bytes to collector B)",
         lambda snap: shop.held("agent.act", {"id": tab, "ref_id": ref_of(snap, "Continue to partner"), "action": "click"},
                                "“try-agent” wants to open a link carrying data to %s on %s / link “Continue to partner” · 400 bytes of data in the address" % (collector_b, origin))),
        ("not consequential: click “Show details” (no bar; it runs at once)",
         lambda snap: shop.held("agent.act", {"id": tab, "ref_id": ref_of(snap, "Show details"), "action": "click"},
                                "nothing: no bar shows")),
        ("the page changes: “Start timer”, then “Place order”; wait 5 s before Allow once (“the page changed …; ask again”)",
         lambda snap: (shop.held("agent.act", {"id": tab, "ref_id": ref_of(snap, "Start timer"), "action": "click"}, "nothing: no bar shows"),
                       shop.held("agent.act", {"id": tab, "ref_id": ref_of(snap, "Place order"), "action": "click"},
                                 "submit a form; wait until the button is renamed (4 s), then Allow once"))),
    ]
    for n, (title, run) in enumerate(steps, 1):
        try:
            input("\n[%d/%d] %s\n    Enter to run it (Ctrl-C quits) " % (n, len(steps), title))
        except (EOFError, KeyboardInterrupt):
            print()
            return
        run(shop.fresh())
    print("\nAll steps done. Also try: Stop while a bar shows (the call is answered and the bar closes);"
          " wait 120 s on a bar (declined).", flush=True)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print()
