#!/usr/bin/env python3
"""Hand test of Emblem's Agent Space and per-session space scope (ADR-010 decision 4, MCP Phase 3d-ii). Test worlds only.

Run Emblem in a test world first (for example the bench bundle with `--world space`), turn on
Settings > Spaces and profiles (so the window shows spaces), open a page or two in Personal, then:

    python3 -I scripts/try-agent-space.py space [--mode observe|act|dev] [--url URL]

It opens the world's script socket and, on one connection:
1. asks for an agent session with `approval: true`: answer the approval sheet in Emblem's window.
   Its "Spaces:" row has "Agent (signed out)" fixed, and a chip for each of your spaces, all off;
   turn one on to let the agent use it (a warning line says it can use your sign-ins there);
2. prints the answer: the session, its mode and `spaces`, the scope you granted (names only);
3. prints `window.probe` as the session sees it: only the tabs of its spaces, each with `space`
   (with the default scope, none of Personal's tabs);
4. with an `act` or `dev` session, opens `--url` (default https://example.com/) with `tab.new`:
   the tab lands in the Agent Space, in the background (your space and tab do not change), and
   the probe is printed again to show it there.
Then it stays connected until Ctrl-C (Enter: print the probe again). When Emblem closes the
connection (Stop, idle, sleep, a profile switch, quit) it says so and ends.

Standard library only. Never run it against the real profile: `approval` is refused there.
"""

import argparse
import json
import os
import select
import socket
import sys

MAX_SOCKET_PATH = 103  # emblem_store::MAX_SOCKET_PATH (sun_path)
ASK_WAIT_S = 130  # the engine denies an unanswered ask after 120 s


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


def show(what, answer, limit=2500):
    text = json.dumps(answer, indent=2, ensure_ascii=False)
    if len(text) > limit:
        text = text[:limit] + "\n... (%d more characters)" % (len(text) - limit)
    print("--- %s\n%s" % (what, text), flush=True)


def closed():
    print("--- Emblem closed the connection (Stop, idle, sleep, a profile switch or quit).", flush=True)
    sys.exit(0)


def probe(conn, spaces):
    """`window.probe` as the session sees it, then one line per tab with its space's name."""
    got = conn.call("window.probe", {})
    show("window.probe (what the session sees)", got, limit=1500)
    names = {s.get("id"): s.get("name") for s in spaces}
    tabs = (got.get("ok") or {}).get("tabs") or []
    if not tabs:
        print("    no tab in this session's spaces", flush=True)
    for tab in tabs:
        where = names.get(tab.get("space"), "space %s" % tab.get("space"))
        print("    tab %s in %s: %s" % (tab.get("id"), where, tab.get("url") or "(blank)"), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("world", help="the test world Emblem runs in (--world NAME)")
    parser.add_argument("--mode", default="act", choices=["observe", "act", "dev"])
    parser.add_argument("--url", default="https://example.com/")
    args = parser.parse_args()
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
    spaces = answer["ok"].get("spaces") or []
    print("the session may use: %s" % ", ".join(
        "%s%s" % (s.get("name"), " (the Agent Space)" if s.get("agent") else "") for s in spaces), flush=True)
    probe(conn, spaces)
    if answer["ok"].get("mode") in ("act", "dev"):
        opened = conn.call("tab.new", {"url": args.url})
        show("tab.new %s (expect: in the Agent Space, in the background)" % args.url, opened)
        probe(conn, spaces)
    else:
        print("an observe session can't open a tab: ask with --mode act to see tab.new", flush=True)
    print("staying connected: Enter = probe again, Ctrl-C = quit", flush=True)
    while True:
        ready, _, _ = select.select([conn.sock, sys.stdin], [], [])
        if conn.sock in ready:
            try:
                line = conn.read_line(0)
            except TimeoutError:
                continue
            if line is None:
                closed()
            show("unasked answer", line)
        if sys.stdin in ready:
            if not sys.stdin.readline():
                return
            probe(conn, spaces)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print("\nbye")
