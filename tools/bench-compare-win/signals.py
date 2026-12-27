"""Which "do not sleep this page" signals reach Emblem on Windows (#114, step 1)? Asked of the real app, in a new test world.

  python signals.py --emblem <emblem.exe> --mcp <emblem-mcp.exe> [--case floated] [--out signals.json]

Each page holds one kind of live work, sits behind the page in front, and reports every second that it is alive. The sleep delay is one
minute, the shortest there is. Two minutes and a half later: is the tab awake, and does its page still report? The `plain` page must be
asleep, or the run proves nothing. Clicks and typing go through `emblem-mcp` (trusted input), so nobody's mouse is used.
Camera and microphone are the engine's fake ones; sounds are at a level nobody hears but the engine still calls audible.
"""
import argparse
import http.server
import json
import os
import re
import shutil
import subprocess
import threading
import time
import urllib.parse

import winproc
from spaces_memory import Pipe, retry, video_file

SOUND = "const c=new AudioContext,o=c.createOscillator(),g=c.createGain();g.gain.value=.003;o.connect(g).connect(c.destination);o.start();await c.resume();"
VIDEO = "const v=document.createElement('video');v.src='/video.mp4';v.muted=v.loop=true;document.body.append(v);await v.play();"
# page: (script run at load, script run by a click on its button). A script may set `state`, which every report carries.
PAGES = {
    "front": ("", ""),
    "plain": ("", ""),
    "sound": ("", SOUND + "state=()=>c.state+' '+c.currentTime.toFixed(0)"),
    "media": ("", "const a=new Audio('/tone.wav');a.loop=true;await a.play();state=()=>(a.paused?'paused':'playing')+' '+a.volume"),
    "camera": ("", "const m=await navigator.mediaDevices.getUserMedia({audio:true,video:true});"
               "state=()=>m.getTracks().map(t=>t.kind+' '+t.readyState).join()"),
    "call": ("", "const c=document.createElement('canvas');setInterval(()=>c.getContext('2d').fillRect(0,0,9,9),100);"
             "c.getContext('2d');const a=new RTCPeerConnection,b=new RTCPeerConnection;a.onicecandidate=e=>b.addIceCandidate(e.candidate);"
             "b.onicecandidate=e=>a.addIceCandidate(e.candidate);c.captureStream(10).getTracks().forEach(t=>a.addTrack(t));"
             "a.createDataChannel('x');await a.setLocalDescription();await b.setRemoteDescription(a.localDescription);"
             "await b.setLocalDescription();await a.setRemoteDescription(b.localDescription);state=()=>a.connectionState"),
    "screen": ("", "const m=await navigator.mediaDevices.getDisplayMedia({video:true});state=()=>m.getTracks()[0].readyState"),
    "download": ("", "const a=document.createElement('a');a.href='/slow.bin';a.download='slow.bin';document.body.append(a);a.click()"),
    "form": ("state=()=>'typed '+document.querySelector('input').value.length", ""),
    "floated": (VIDEO + "state=()=>document.pictureInPictureElement?'floats':'does not float'", ""),
    "floated_by_page": (VIDEO + "state=()=>document.pictureInPictureElement?'floats':'does not float'",
                        "await document.querySelector('video').requestPictureInPicture()"),
    "dialog": ("setTimeout(()=>confirm('Stay?'),1500)", ""),
    "kept_site": ("", ""),
    "pinned_sound": ("", SOUND + "state=()=>c.state"),
}
# One video floats at a time, so the two floating cases have runs of their own; `left` is about a Space the person leaves.
CASES = {
    "main": ["plain", "sound", "media", "camera", "call", "screen", "download", "form", "dialog", "kept_site"],
    "floated": ["plain", "floated"],
    "floated_by_page": ["plain", "floated_by_page"],
    "left": ["plain", "pinned_sound"],
}
HTML = """<!doctype html><meta charset=utf-8><title>%(n)s</title><h1>%(n)s</h1><button id=b>Go</button><input aria-label=Text>
<script>let state=()=>'',did='';const beat=()=>fetch('/beat?'+new URLSearchParams({n:'%(n)s',s:did+' '+state()})).catch(()=>{});
setInterval(beat,1000);const go=(what,f)=>{did=what+' started';f().then(()=>{did=what+' ok';beat()},e=>{did=what+' failed: '+e.name;beat()})};
b.onclick=()=>go('click',async()=>{%(click)s;b.textContent='Done'});go('load',async()=>{%(load)s});</script>"""


def tone():
    """A second of a quiet 440 Hz tone, 16 bits, 8 kHz."""
    import math
    import struct
    data = b"".join(struct.pack("<h", round(120 * math.sin(2 * math.pi * 440 * i / 8000))) for i in range(8000))
    return b"RIFF" + struct.pack("<I4s4sIHHIIHH4sI", 36 + len(data), b"WAVE", b"fmt ", 16, 1, 1, 8000, 16000, 2, 16, b"data", len(data)) + data


class Server(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.beats, self.loads, self.sent, self.video = {}, {}, (0, 0), video_file()
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, *_):
        pass


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        s, u = self.server, urllib.parse.urlsplit(self.path)
        name, q = u.path.strip("/"), dict(urllib.parse.parse_qsl(u.query))
        if name == "beat":
            s.beats[q["n"]] = (time.time(), q.get("s", "").strip())
            return self.answer(b"")
        if name == "slow.bin":
            self.send_response(200)
            self.send_header("content-type", "application/octet-stream")
            self.send_header("content-length", "50000000")
            self.end_headers()
            while True:  # Until the browser drops it.
                self.wfile.write(bytes(16384))
                s.sent = (s.sent[0] + 16384, time.time())
                time.sleep(0.2)
        if name in ("video.mp4", "tone.wav"):
            return self.answer(s.video if name == "video.mp4" else tone(), "video/mp4" if name == "video.mp4" else "audio/wav")
        if name in PAGES:
            s.loads[name] = s.loads.get(name, 0) + 1
            return self.answer((HTML % dict(n=name, load=PAGES[name][0], click=PAGES[name][1])).encode(), "text/html")
        self.send_error(404)

    def answer(self, body, kind="text/plain"):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


class Agent:
    """`emblem-mcp` over its standard input and output: snapshots, clicks and typing."""

    def __init__(self, exe, world):
        self.p = subprocess.Popen([exe, "--world", world], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                  text=True, encoding="utf8")
        self.id = 0
        self.ask("initialize", protocolVersion="2025-06-18", capabilities={}, clientInfo={"name": "signals", "version": "1"})
        self.p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')

    def ask(self, method, **params):
        self.id += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        return json.loads(self.p.stdout.readline())

    def tool(self, name, **arguments):
        r = self.ask("tools/call", name=name, arguments=arguments)
        text = "\n".join(c.get("text", "") for c in r.get("result", {}).get("content", [])) or json.dumps(r.get("error"))
        if "error" in r or r["result"].get("isError"):
            raise RuntimeError(text)
        return text

    def ref(self, tab, role):
        found = re.search(r"%s[^\n]*?\[?ref=(\w+)|\[(e\w+)\][^\n]*%s" % (role, role), self.tool("snapshot", tab=tab))
        if not found:
            raise RuntimeError("no %s in: %s" % (role, self.tool("snapshot", tab=tab)[:600]))
        return found.group(1) or found.group(2)


def accepted(call, dialog):
    try:
        call("dialog.answerForTest", id=dialog, answer="accept")
        return True
    except RuntimeError:
        return False


def check(case, exe, mcp, seconds):
    world = "b114s-%d" % os.getpid()
    folder = os.path.join(os.environ["LOCALAPPDATA"], "Emblem (%s)" % world)
    if os.path.exists(folder):
        raise RuntimeError("the test world is there already")
    server = Server()
    os.environ["WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"] = "--use-fake-device-for-media-stream --auto-select-tab-capture-source-by-title=plain"
    job = winproc.Job([exe, "--world", world])
    call = agent = None
    try:
        call = retry(lambda: Pipe(world), "Emblem's pipe")
        retry(lambda: call("window.probe"), "Emblem")
        for key, value in {"pressure_warning_ms": 60000, "sleep_after_ms": 60000, "keep_awake_hosts": ["localhost"], "camera_sites": ["127.0.0.1"],
                           "microphone_sites": ["127.0.0.1"], "flags.spaces": True}.items():
            call("settings.setForTest", key=key, value=value)
        agent, ids, notes = Agent(mcp, world), {}, {}
        for n in CASES[case]:
            host = "localhost" if n == "kept_site" else "127.0.0.1"
            ids[n] = call("tab.new", url="http://%s:%d/%s" % (host, server.server_port, n))["id"]
            call("tab.select", id=ids[n])
            retry(lambda: server.beats[n] if n in server.beats else next(iter(())), n)
            try:
                if PAGES[n][1]:
                    agent.tool("act", tab=ids[n], ref_id=agent.ref(ids[n], "button"), action="click")
                if n == "form":
                    agent.tool("act", tab=ids[n], ref_id=agent.ref(ids[n], "textbox"), action="fill", value="not sent yet")
                if n == "download":  # "Let this site download?": yes. A script is told the kind of a dialog, not its id.
                    retry(lambda: any(accepted(call, i) for i in range(1, 30)) or next(iter(())), "the download's question", 5)
                if n == "floated":
                    notes[n] = str(call("pip.toggleForTest", id=ids[n]))
                if n == "pinned_sound":
                    call("tab.pin", id=ids[n], pinned=True)
            except (RuntimeError, StopIteration) as e:
                notes[n] = str(e)[:300]
            time.sleep(2.5)
        before = {n: server.beats[n][1] for n in ids}
        tabs = {t["id"]: t for t in call("window.probe")["tabs"]}
        dialogs = {n: tabs[ids[n]]["dialogs"] for n in ids if tabs[ids[n]]["dialogs"]}
        downloads = call("window.probe")["downloads"]
        if case == "left":
            call("space.new", name="Elsewhere", sharesSignIns=True)
            seconds = 15
        front = call("tab.new", url="http://127.0.0.1:%d/front" % server.server_port)["id"]
        call("tab.select", id=front)
        time.sleep(seconds)
        now, quiet = time.time(), {n: time.time() - server.beats[n][0] for n in ids}
        if case == "left":  # A look at a Space wakes the tab it was left on (`pinned_sound`), so its page's silence is read first.
            call("space.enterIndex", index=1)
            time.sleep(3)  # A page that was put to sleep loads again now.
        tabs = {t["id"]: t for t in call("window.probe")["tabs"]}
        out = {n: {"before": before[n], "life": tabs[ids[n]]["life"], "pip": tabs[ids[n]]["pip"], "silent_for_s": round(quiet[n]),
                   "last": server.beats[n][1], "loads": server.loads[n], "note": notes.get(n)} for n in ids}
        for n, d in dialogs.items():
            out[n]["dialogs"] = d
        if "download" in out:
            out["download"] |= {"list_before": [d["state"] for d in downloads], "bytes_sent": server.sent[0],
                                "list_after": [d["state"] for d in call("window.probe")["downloads"]],
                                "still_sending": now - server.sent[1] < 3}
        return out
    finally:
        if agent:
            agent.p.stdin.close()
            agent.p.wait(5)
        if call:
            call.f.close()
        job.close()
        server.shutdown()
        for _ in range(8):
            shutil.rmtree(folder, ignore_errors=True)
            if not os.path.exists(folder):
                break
            time.sleep(1)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--emblem", required=True)
    p.add_argument("--mcp", required=True)
    p.add_argument("--case", choices=CASES, default="main")
    p.add_argument("--seconds", type=int, default=150)
    p.add_argument("--out")
    a = p.parse_args()
    result = check(a.case, a.emblem, a.mcp, a.seconds)
    for name, row in result.items():
        print(name, json.dumps(row))
    if a.out:
        with open(a.out, "w") as f:
            json.dump(result, f, indent=1)
