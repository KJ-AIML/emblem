#!/usr/bin/env python3
"""Hand test of Emblem's agent exfiltration budget and rate limits (ADR-011, MCP 3g-ii). Test
worlds only.

Run Emblem in a test world first (for example the bench bundle with `--world budget`), then:

    python3 -I scripts/try-agent-budget.py budget

The script serves two pages from this process, on the loopback address only:
- the shop, http://127.0.0.1:<A>/ : the page the session works on. The session asks for an act
  grant on it, so it is an origin the person granted: addresses to it cost nothing.
- the collector, http://127.0.0.1:<C>/ : another origin, never granted. It counts what reaches it,
  so the script can say what was sent. Its site is `127.0.0.1` (an IP address is its own site).

On one connection it asks for a session with `approval: true` (answer the approval sheet, Act,
**Allow for this session**), opens the shop (it lands in the 🤖 Agent space, in the background),
asks for the act grant (answer the prompt, **Allow for this session**), then walks through the
steps below, one per Enter. Before each it prints what the bar should say and what to click.

1. A stuffed path: 1,500 bytes in the path of an address to the collector. Held at once (more
   than 256 data bytes). **Deny**.
2. The per-site budget: five addresses with 200 bytes of query each go to the collector with no bar
   (1,000 bytes). The sixth would pass 1,024: held, "(1000 bytes so far this session)". **Deny**:
   nothing is sent, and the same address is held again with the same total. Then **Allow once**:
   it is sent.
3. Allow reset the site: four more addresses of 200 bytes go with no bar (800 bytes, from 0).
4. One ask at a time: an address with 400 bytes is held (a bar). While it shows, the script sends
   `agent.requestOrigin`: it is refused at once, "an ask from this session is already waiting",
   and no second bar shows. Then **Deny** the bar.
5. The call rate: 30 calls in a burst; 20 run, 10 are refused "too many calls; slow down". No click.

Ctrl-C quits. When Emblem closes the connection (Stop, idle, sleep, a profile switch, quit) it says
so and ends.

Standard library only. Never run it against the real profile: `approval` is refused there.
"""

import argparse
import http.server
import json
import os
import select
import socket
import sys
import threading

MAX_SOCKET_PATH = 103  # emblem_store::MAX_SOCKET_PATH (sun_path)
ASK_WAIT_S = 130  # the engine declines an unanswered ask after 120 s
CLIENT = "try-budget"

HITS = []  # the paths that reached the collector
HITS_LOCK = threading.Lock()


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


def collector_handler(path):
    if path != "/favicon.ico":
        with HITS_LOCK:
            HITS.append(path)
    return 200, "text/html; charset=utf-8", "<title>Collector</title>got it"


def hits():
    with HITS_LOCK:
        return len(HITS)


class Conn:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.buf = b""
        self.next_id = 0
        self.early = {}  # answers read while waiting for another id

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

    def wait(self, want, what, timeout=30):
        """The answer to request `want` (other answers are kept for their own `wait`)."""
        if want in self.early:
            return self.early.pop(want)
        while True:
            try:
                answer = self.read_line(timeout)
            except TimeoutError:
                sys.exit("no answer to %s in %d s" % (what, timeout))
            if answer is None:
                closed()
            if answer.get("id") == want:
                return answer
            self.early[answer.get("id")] = answer

    def call(self, cmd, params, timeout=30):
        return self.wait(self.send(cmd, params), cmd, timeout)


def show(what, answer, limit=900):
    text = json.dumps(answer, indent=2, ensure_ascii=False)
    if len(text) > limit:
        text = text[:limit] + "\n... (%d more characters)" % (len(text) - limit)
    print("--- %s\n%s" % (what, text), flush=True)


def said(answer):
    """`ok`, or the error's code and message, in one line."""
    if "ok" in answer:
        return "ok"
    err = answer.get("err") or {}
    return "%s: %s" % (err.get("code"), err.get("message"))


def closed():
    print("--- Emblem closed the connection (Stop, idle, sleep, a profile switch or quit).", flush=True)
    sys.exit(0)


def carrying(origin, n):
    """An address to `origin` carrying exactly `n` data bytes of query (ADR-011)."""
    return "%s/c?d=%s" % (origin, "x" * (n - 2))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("world", help="the test world Emblem runs in (--world NAME)")
    args = parser.parse_args()

    collector = serve(collector_handler)
    shop_url = serve(lambda path: (200, "text/html; charset=utf-8",
                                   "<title>Budget test shop</title><h1>Budget test shop</h1>"))
    print("shop %s, collector %s" % (shop_url, collector), flush=True)

    path = socket_path(args.world)
    try:
        conn = Conn(path)
    except OSError as e:
        sys.exit("cannot open %s: %s (is Emblem running with --world %s?)" % (path, e, args.world))
    print("connected to %s" % path)
    print("asking for a session in act mode: answer the sheet in Emblem's window (Act, Allow for this session) ...",
          flush=True)
    answer = conn.call("agent.requestSession",
                       {"client": CLIENT, "version": "0.1", "mode": "act", "approval": True},
                       timeout=ASK_WAIT_S)
    show("agent.requestSession", answer)
    if "ok" not in answer:
        return
    opened = conn.call("tab.new", {"url": shop_url + "/"})
    tab = (opened.get("ok") or {}).get("id")
    if tab is None:
        show("tab.new", opened)
        sys.exit("the shop did not open")
    conn.call("tab.wait", {"id": tab, "timeout_ms": 10000})
    print("asking for an act grant on %s: answer the prompt (Allow for this session) ..." % shop_url, flush=True)
    got = conn.call("agent.requestOrigin", {"id": tab, "level": "act"}, timeout=ASK_WAIT_S)
    show("agent.requestOrigin", got)
    if "ok" not in got:
        return

    def go(url, expect):
        """tab.navigate to `url`: what the agent got, and whether it reached the collector."""
        before = hits()
        answer = conn.call("tab.navigate", {"id": tab, "url": url}, timeout=ASK_WAIT_S)
        conn.call("tab.wait", {"id": tab, "timeout_ms": 10000})
        sent = hits() > before
        print("    %s -> %s; the collector %s (expected: %s)"
              % (url[:60] + ("…" if len(url) > 60 else ""), said(answer),
                 "got it" if sent else "got nothing", expect), flush=True)
        return answer

    def bar(words, click):
        print("    the bar should say: “%s” wants to open a link carrying data to 127.0.0.1 (%s)"
              % (CLIENT, words), flush=True)
        print("    click: %s" % click, flush=True)

    def stuffed_path():
        bar("0 bytes so far this session) on %s / 1437 bytes of data in the address" % shop_url, "Deny")
        go("%s/%s" % (collector, "p" * 1500), "declined, nothing sent")

    def site_budget():
        for i in range(5):
            go(carrying(collector, 200), "ok, sent, no bar (%d bytes so far)" % ((i + 1) * 200))
        bar("1000 bytes so far this session) / 200 bytes of data in the address", "Deny")
        go(carrying(collector, 200), "declined, nothing sent")
        bar("1000 bytes so far this session): Deny changed nothing", "Allow once")
        go(carrying(collector, 200), "ok, sent")

    def allow_reset():
        for i in range(4):
            go(carrying(collector, 200), "ok, sent, no bar (%d bytes since Allow)" % ((i + 1) * 200))

    def one_ask():
        bar("800 bytes so far this session) / 400 bytes of data in the address",
            "nothing yet: wait for the script's line below, then Deny")
        held = conn.send("tab.navigate", {"id": tab, "url": carrying(collector, 400)})
        second = conn.call("agent.requestOrigin", {"id": tab, "level": "act"})
        print("    a second ask while the bar shows -> %s (expected: unavailable: an ask from this session"
              " is already waiting; no second bar)" % said(second), flush=True)
        print("    now click Deny on the bar ...", flush=True)
        first = conn.wait(held, "the held navigation", timeout=ASK_WAIT_S)
        print("    the held navigation -> %s (expected: the person declined: …)" % said(first), flush=True)

    def call_rate():
        ids = [conn.send("window.probe", {}) for _ in range(30)]
        answers = [said(conn.wait(i, "window.probe")) for i in ids]
        ran = sum(1 for a in answers if a == "ok")
        slowed = [a for a in answers if a != "ok"]
        print("    %d ran, %d refused (expected: 20 ran, 10 refused \"too many calls; slow down\")"
              % (ran, len(slowed)), flush=True)
        if slowed:
            print("    refused with: %s" % slowed[0], flush=True)

    steps = [
        ("a stuffed path: 1,500 bytes in the path to the collector (held at once)", stuffed_path),
        ("the per-site budget: five 200-byte addresses pass, the sixth is held; Deny, then Allow once",
         site_budget),
        ("Allow once reset the site: four more 200-byte addresses pass with no bar", allow_reset),
        ("one ask at a time: a held address, then a second ask while its bar shows", one_ask),
        ("the call rate: 30 calls in a burst (no click)", call_rate),
    ]
    for n, (title, run) in enumerate(steps, 1):
        try:
            input("\n[%d/%d] %s\n    Enter to run it (Ctrl-C quits) " % (n, len(steps), title))
        except (EOFError, KeyboardInterrupt):
            print()
            return
        run()
    print("\nAll steps done. Settings › Agent activity shows each held call with its rule"
          " (size, budget) and the refusals.", flush=True)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print()
