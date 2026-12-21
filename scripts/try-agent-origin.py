#!/usr/bin/env python3
"""Hand test of Emblem's origin grant prompt (ADR-010 decision 4, MCP Phase 3d-i). Test worlds only.

Run Emblem in a test world first (for example the bench bundle with `--world origin`), open an
http(s) page in a tab and select it, then:

    python3 -I scripts/try-agent-origin.py origin [--mode act|dev] [--level act|dev]

It opens the world's script socket and, on one connection:
1. asks for an agent session with `approval: true` (answer the approval sheet in Emblem's window);
2. takes `agent.snapshot` of the selected tab, to find a ref to act on;
3. tries `agent.act` (a hover on that ref): refused, "needs an act grant: call agent.requestOrigin";
   with `--level dev` it also tries `agent.consoleMessages`: refused, "needs a dev grant";
4. calls `agent.requestOrigin {tab, level}`: the grant prompt shows in Emblem's window
   ("try-agent wants to act on <origin>"); answer it (Allow for this session, Deny, or Esc);
5. tries the same calls again: with Allow they go through; with Deny they are still refused.
Then it stays connected until Ctrl-C (Enter: try the calls again; `ask` + Enter: ask again, which
is answered at once when the origin is already granted). When Emblem closes the connection (Stop,
idle, sleep, a profile switch, quit) it says so and ends.

Standard library only. Never run it against the real profile: `approval` is refused there.
"""

import argparse
import json
import os
import re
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


def first_ref(snapshot_answer):
    """The first element ref (`e<N>`) in a snapshot answer, else `e1`."""
    found = re.search(r"\bref=(e\d+)\b", json.dumps(snapshot_answer))
    return found.group(1) if found else "e1"


def try_calls(conn, tab, ref, level):
    act = conn.call("agent.act", {"id": tab, "ref_id": ref, "action": "hover"})
    show("agent.act (hover %s on tab %s)" % (ref, tab), act, limit=800)
    if level == "dev":
        console = conn.call("agent.consoleMessages", {"id": tab})
        show("agent.consoleMessages (tab %s)" % tab, console, limit=800)


def ask_origin(conn, tab, level):
    print("asking for %s on tab %s's site: answer the prompt in Emblem's window ..." % (level, tab), flush=True)
    got = conn.call("agent.requestOrigin", {"tab": tab, "level": level}, timeout=ASK_WAIT_S)
    show("agent.requestOrigin", got)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("world", help="the test world Emblem runs in (--world NAME)")
    parser.add_argument("--mode", default="act", choices=["act", "dev"])
    parser.add_argument("--level", default="act", choices=["act", "dev"])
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
    probe = conn.call("window.probe", {})
    tab = (probe.get("ok") or {}).get("selected")
    if tab is None:
        sys.exit("no selected tab: open an http(s) page in Emblem and select it")
    snap = conn.call("agent.snapshot", {"id": tab})
    show("agent.snapshot (tab %s)" % tab, snap, limit=1200)
    ref = first_ref(snap)
    print("--- before the grant (expect refusals):", flush=True)
    try_calls(conn, tab, ref, args.level)
    ask_origin(conn, tab, args.level)
    print("--- after the answer:", flush=True)
    try_calls(conn, tab, ref, args.level)
    print("staying connected: Enter = try again, 'ask' + Enter = ask again, Ctrl-C = quit", flush=True)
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
            typed = sys.stdin.readline()
            if not typed:
                return
            if typed.strip() == "ask":
                ask_origin(conn, tab, args.level)
            else:
                try_calls(conn, tab, ref, args.level)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print("\nbye")
