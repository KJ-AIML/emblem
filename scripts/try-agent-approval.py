#!/usr/bin/env python3
"""Hand test of Emblem's agent approval sheet (ADR-010 decision 3, MCP Phase 3c-ii). Test worlds only.

Run Emblem in a test world first (for example the bench bundle with `--world approval`), then:

    python3 -I scripts/try-agent-approval.py approval [--mode observe|act|dev]

It opens the world's script socket, asks for an agent session with `approval: true` (a test world
then asks the person through the same sheet as the real profile), prints the answer, then on the
same connection calls `window.probe` and `agent.snapshot` for the selected tab and prints both. It
stays connected until Ctrl-C so the toolbar indicator, the tab banner and Stop can be seen. While it
waits: Enter takes another snapshot of the selected tab, `new` + Enter tries `tab.new` (refused when
the session is in observe mode). When Emblem closes the connection (Stop, the Mac sleeping, a
profile switch, quit) it says so and ends.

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
        """Sends `cmd` and waits for its answer (answers to other ids are printed)."""
        want = self.send(cmd, params)
        while True:
            answer = self.read_line(timeout)
            if answer is None:
                return None
            if answer.get("id") == want:
                return answer
            show("other answer", answer)


def show(what, answer, limit=4000):
    text = json.dumps(answer, indent=2, ensure_ascii=False)
    if len(text) > limit:
        text = text[:limit] + "\n... (%d more characters)" % (len(text) - limit)
    print("--- %s\n%s" % (what, text), flush=True)


def closed():
    print("--- Emblem closed the connection (Stop, sleep, a profile switch or quit).", flush=True)
    sys.exit(0)


def snapshot(conn):
    probe = conn.call("window.probe", {})
    if probe is None:
        closed()
    show("window.probe", probe, limit=1500)
    selected = (probe.get("ok") or {}).get("selected")
    if selected is None:
        print("--- no selected tab to snapshot", flush=True)
        return
    snap = conn.call("agent.snapshot", {"id": selected})
    if snap is None:
        closed()
    show("agent.snapshot (tab %s)" % selected, snap)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("world", help="the test world Emblem runs in (--world NAME)")
    parser.add_argument("--mode", default="act", choices=["observe", "act", "dev"])
    args = parser.parse_args()
    path = socket_path(args.world)
    try:
        conn = Conn(path)
    except OSError as e:
        sys.exit("cannot open %s: %s (is Emblem running with --world %s?)" % (path, e, args.world))
    print("connected to %s" % path)
    print("asking for a session in %s mode: answer the sheet in Emblem's window ..." % args.mode, flush=True)
    ask = {"client": "try-agent", "version": "0.1", "mode": args.mode, "approval": True}
    try:
        answer = conn.call("agent.requestSession", ask, timeout=ASK_WAIT_S)
    except TimeoutError:
        sys.exit("no answer in %d s" % ASK_WAIT_S)
    if answer is None:
        closed()
    show("agent.requestSession", answer)
    if "ok" not in answer:
        return
    snapshot(conn)
    print("staying connected: Enter = another snapshot, 'new' + Enter = try tab.new, Ctrl-C = quit", flush=True)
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
            if typed.strip() == "new":
                got = conn.call("tab.new", {})
                if got is None:
                    closed()
                show("tab.new", got)
            else:
                snapshot(conn)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print("\nbye")
