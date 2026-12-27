"""Memory of Emblem and Edge with the same tabs in the same groups (#114; method of #54). See README.md.

  python spaces_memory.py one  <config> <scenario> <seed> <seconds> --emblem <emblem.exe> --out <folder>
  python spaces_memory.py plan --rounds 7 --long 3 --emblem <emblem.exe> --out <folder> [--configs emblem,edge]

Every launch gets a new test world or a new Edge folder (R9), removed afterwards. Nothing here opens a real profile.
"""
import argparse
import hashlib
import json
import os
import platform
import random
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
import winreg

import fixtures
import winproc

HERE = os.path.dirname(os.path.abspath(__file__))
# Config -> the settings that differ from a new profile's. `None` is Edge. Later steps of #114 add theirs here.
CONFIGS = {"emblem": {}, "edge": None}
GROUPS = {"control": [[1, 2]], "static": [range(1, 9), range(9, 15), range(15, 21)]}
GROUPS["video"] = GROUPS["replay"] = GROUPS["static"]
GROUPS = {k: [list(g) for g in v] for k, v in GROUPS.items()}
POINTS = [30, 60, 120, 480, 1020]
VIEW = (1280, 800)  # The page's viewport, in device pixels.
FIELDS = ["t", "private_ws", "commit", "processes", "renderers", "renderer_ws", "gpu_ws", "job_cpu_s", "other_cpu_pct", "free"]
OURS = ("msedge", "microsoftedge", "emblem")


class Pipe:
    """Emblem's script pipe for a test world: one JSON line each way."""

    def __init__(self, world):
        self.f, self.id = open(r"\\.\pipe\emblem-" + world, "r+b", buffering=0), 0

    def __call__(self, cmd, **params):
        self.id += 1
        self.f.write((json.dumps({"id": self.id, "cmd": cmd, "params": params}) + "\n").encode())
        line = b""
        while not line.endswith(b"\n"):
            part = self.f.read(65536)
            if not part:
                raise RuntimeError("Emblem closed the pipe")
            line += part
        answer = json.loads(line)
        if "ok" not in answer:
            raise RuntimeError("%s: %s" % (cmd, answer.get("err")))
        return answer["ok"]


def retry(f, what, seconds=30):
    end = time.time() + seconds
    while True:
        try:
            return f()
        except (OSError, RuntimeError, StopIteration) as e:
            if time.time() > end:
                raise RuntimeError("%s: %s" % (what, e)) from e
            time.sleep(0.1)


class Emblem:
    def __init__(self, exe, server, settings):
        world = "b114-%d" % os.getpid()
        self.folder = os.path.join(os.environ["LOCALAPPDATA"], "Emblem (%s)" % world)
        if os.path.exists(self.folder):
            raise RuntimeError("the test world is there already")
        self.mark, self.server, self.ids, self.group = "--world " + world, server, {}, 0
        self.job = winproc.Job([exe, "--world", world])
        self.call = retry(lambda: Pipe(world), "Emblem's pipe")
        retry(lambda: self.call("window.probe"), "Emblem")
        self.call("settings.setForTest", key="flags.spaces", value=True)
        for key, value in settings.items():
            self.call("settings.setForTest", key=key, value=value)

    def open(self, n, group):
        if group != self.group:
            self.call("space.new", name="Group %d" % (group + 1), sharesSignIns=True)
            self.group = group
        # A script's new tab opens behind the others; Edge's opens in front. In front here too.
        self.ids[n] = self.call("tab.new", url=self.server.url(n))["id"]
        self.call("tab.select", id=self.ids[n])

    def select(self, n, group):
        if group != self.group:
            self.call("space.enterIndex", index=group + 1)
            self.group = group
        self.call("tab.select", id=self.ids[n])

    def states(self, groups):
        """Every tab's state. Asks each Space in turn, which wakes pages: only after the last sample."""
        out = []
        for g in range(len(groups)):
            if g != self.group:
                self.call("space.enterIndex", index=g + 1)
                self.group = g
            life = {t["id"]: t["life"] for t in self.call("window.probe")["tabs"]}
            out.append([life.get(self.ids[n]) for n in groups[g]])
        return out


class Edge:
    exe = os.path.join(os.environ["ProgramFiles(x86)"], r"Microsoft\Edge\Application\msedge.exe")

    def __init__(self, _exe, server, _settings):
        self.folder = tempfile.mkdtemp(prefix="b114edge")
        self.mark, self.server, self.ids = self.folder, server, {}
        self.job = winproc.Job([self.exe, "--user-data-dir=" + self.folder, "--no-first-run", "--no-default-browser-check",
                                "--disable-extensions", "--remote-debugging-port=0", server.url(1)])
        self.port = retry(lambda: int(open(os.path.join(self.folder, "DevToolsActivePort")).readline()), "Edge")
        self.ids[1] = retry(lambda: next(t["id"] for t in self.ask("list") if t["url"] == server.url(1)), "Edge's first tab")

    def ask(self, path, method="GET"):
        # Only the list, new-tab and activate addresses: no debugger is attached to a page.
        q = urllib.request.Request("http://127.0.0.1:%d/json/%s" % (self.port, path), method=method)
        body = urllib.request.urlopen(q, timeout=10).read()
        return json.loads(body) if body[:1] in b"[{" else None

    def open(self, n, _group):
        if n not in self.ids:
            self.ids[n] = self.ask("new?" + self.server.url(n), "PUT")["id"]

    def select(self, n, _group):
        self.ask("activate/" + self.ids[n])

    def states(self, _groups):
        return None  # Edge tells nobody outside it.


def fit(browser, server):
    """Sizes the window until page 1 has the same viewport in every browser."""
    now = server.wait("ready", 1, 0)
    if not now:
        raise RuntimeError("page 1 never got ready")
    browser.job.place()
    for _ in range(6):
        time.sleep(0.7)
        f = (server.last("size", 1) or now)[3]
        d = float(f["dpr"])
        size = [round(int(f["w"]) * d), round(int(f["h"]) * d)]
        dw, dh = VIEW[0] - size[0], VIEW[1] - size[1]
        if abs(dw) <= 1 and abs(dh) <= 1:
            break
        browser.job.place(dw, dh)
    return {"viewport": size, "scale": d}


def show(browser, server, n, group):
    """Selects a tab; how long until its page is usable, and what the page then says of itself."""
    loads, t = server.loads.get(n, 0), time.perf_counter()
    browser.select(n, group)
    e = server.wait("usable", n, t)
    if not e:
        raise RuntimeError("page %d did not get usable" % n)
    return {"page": n, "ms": round((e[0] - t) * 1000, 1), "since": t, "loads": loads}


def outside(before, browser):
    """Processes of the launch that left its job (their command line names its folder or world: name, private working set and
    commit in MiB; they are not in the sums), and new Edge or Emblem
    processes that nothing ties to it (the person's own programs start some too)."""
    inside, escaped, other = set(browser.job.pids()), [], 0
    for pid, name in winproc.processes().items():
        if pid in inside:
            continue
        if browser.mark in winproc.command_line(pid):
            escaped.append([name] + [round(x, 1) for x in winproc.memory_of(pid) or (0, 0)])
        elif pid not in before and name.lower().startswith(OURS):
            other += 1
    return {"escaped": escaped, "other_new": other}


def busiest(seconds=2):
    """The five largest CPU users. Only Windows' and the browsers' names are kept: the rest is the person's business."""
    known = OURS + ("msmpeng", "dwm", "system", "svchost", "csrss", "explorer", "searchindexer", "python", "tiworker")
    names = winproc.processes()
    a = {p: winproc.cpu_seconds(p) for p in names}
    time.sleep(seconds)
    rows = []
    for p, c in a.items():
        d = winproc.cpu_seconds(p) if c is not None else None
        if d is not None:
            n = names[p].lower().removesuffix(".exe")
            rows.append([round((d - c) / seconds * 100, 1), n if n.startswith(known) else "another program"])
    return sorted(rows, reverse=True)[:5]


def value(path, name):
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, path) as k:
            return str(winreg.QueryValueEx(k, name)[0])
    except OSError:
        return None


def machine(exe):
    ps = lambda c: subprocess.run(["powershell", "-NoProfile", "-Command", c], capture_output=True, text=True).stdout.strip()
    clients = r"SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\%s"
    cv = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"
    with open(exe, "rb") as f:
        digest = hashlib.sha256(f.read()).hexdigest()
    return {
        "windows": "%s.%s" % (platform.version(), value(cv, "UBR")),
        "cpu": ps("(Get-CimInstance Win32_Processor).Name"),
        "memory_gib": round(int(ps("(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory")) / 2**30, 1),
        "graphics": ps("(Get-CimInstance Win32_VideoController | ?{$_.CurrentRefreshRate} | %{\"$($_.Name) $($_.DriverVersion) "
                       "$($_.CurrentHorizontalResolution)x$($_.CurrentVerticalResolution) $($_.CurrentRefreshRate) Hz\"}) -join '; '"),
        "power_plan": ps("(powercfg /getactivescheme) -replace '.*\\((.*)\\).*','$1'"),
        "battery": ps("@(Get-CimInstance Win32_Battery).Count") != "0",
        "defender_real_time": ps("(Get-MpComputerStatus).RealTimeProtectionEnabled"),
        "edge": value(clients % "{56EB18F8-B008-4CBD-B6D2-8C97FE7E9062}", "pv"),
        "webview2": value(clients % "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}", "pv"),
        "emblem_sha256": digest,
        "edge_policies": value(r"SOFTWARE\Policies\Microsoft\Edge", "SleepingTabsEnabled"),
    }


def video_file():
    """Ten seconds of ffmpeg's test picture. Made once, not committed; its hash goes with the results."""
    path = os.path.join(tempfile.gettempdir(), "b114-video.mp4")
    if not os.path.exists(path):
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30:duration=10", "-c:v", "libx264",
                        "-threads", "1", "-pix_fmt", "yuv420p", "-movflags", "+faststart", "-fflags", "+bitexact", path], check=True)
    with open(path, "rb") as f:
        return f.read()


def sample(job, start, last):
    rows = job.memory()
    busy, whole = winproc.machine_times()
    cpu = job.cpu()
    other = 100 * max(0, busy - last[0] - (cpu - last[2])) / max(whole - last[1], 1e-9)
    r, g = rows.get("renderer", [0, 0, 0]), rows.get("gpu-process", [0, 0, 0])
    total = [sum(x[i] for x in rows.values()) for i in range(3)]
    line = [time.perf_counter() - start, total[1], total[2], total[0], r[0], r[1], g[1], cpu, other, winproc.free_mib()]
    return [round(x, 1) for x in line], (busy, whole, cpu), rows


def mean(rows, field, a, b):
    i = FIELDS.index(field)
    xs = [r[i] for r in rows if a <= r[0] <= b]
    return round(sum(xs) / len(xs), 1) if xs else None


def run(config, scenario, seed, seconds, exe):
    if not winproc.desktop_open():
        raise RuntimeError("the screen is locked")
    winproc.keep_display_on()
    groups = GROUPS[scenario]
    where = {n: g for g, ns in enumerate(groups) for n in ns}
    top, before = busiest(), winproc.processes()
    server = fixtures.Server(seed, scenario, video_file() if scenario == "video" else b"")
    out = {"config": config, "scenario": scenario, "seed": seed, "seconds": seconds, "busiest_before": top, "free_before": winproc.free_mib()}
    browser = None
    began = time.perf_counter()
    try:
        browser = (Edge if CONFIGS[config] is None else Emblem)(exe, server, CONFIGS[config])
        for n in where:
            t = time.perf_counter()
            browser.open(n, where[n])
            if n == 1:
                out |= fit(browser, server)
            time.sleep(max(0, 1 - (time.perf_counter() - t)))
        # Every tab is looked at once; the first tab of the first group is the last one, and the idle clock starts there.
        for n in where:
            show(browser, server, n, where[n])
        missing = [n for n in where if not server.last("ready", n)]
        if missing:
            raise RuntimeError("pages that never got ready: %s" % missing)
        show(browser, server, 1, 0)
        start, last, rows, cpu0 = time.perf_counter(), (*winproc.machine_times(), browser.job.cpu()), [], browser.job.cpu()
        loads = dict(server.loads)
        while time.perf_counter() - start <= seconds:
            if browser.job.pid not in browser.job.pids():
                raise RuntimeError("the browser ended during the run")
            row, last, types = sample(browser.job, start, last)
            rows.append(row)
            time.sleep(max(0, len(rows) - (time.perf_counter() - start)))
        view = (server.last("size", 1) or server.last("ready", 1))[3]
        out["viewport_at_end"] = [round(int(view[k]) * float(view["dpr"])) for k in "wh"]
        out["primary_ws"], out["primary_commit"] = mean(rows, "private_ws", 120, 150), mean(rows, "commit", 120, 150)
        # A reading at a point is the mean of the five seconds around it.
        out["points"] = {str(p): {f: mean(rows, f, p - 2.5, p + 2.5) for f in ("private_ws", "commit", "renderers", "renderer_ws", "gpu_ws")}
                         for p in POINTS if p <= seconds}
        out["cpu_pct_of_a_core"] = round(100 * (browser.job.cpu() - cpu0) / (time.perf_counter() - start), 1)
        out["other_cpu_pct"] = mean(rows, "other_cpu_pct", min(120, seconds - 30), 150)
        out["free_lowest"] = min(r[-1] for r in rows)
        out["types_at_end"] = {k: [v[0], round(v[1], 1), round(v[2], 1)] for k, v in sorted(types.items())}
        out["person_active"] = winproc.idle_seconds() < seconds
        out["outside"] = outside(before, browser)
        out["reloads_while_idle"] = sum(server.loads[n] - loads[n] for n in where)
        if scenario == "video":
            v = [e for e in server.events if e[1] == "video" and e[0] >= start]
            out["video_frames"] = [int(v[0][3]["frames"]), int(v[-1][3]["frames"]), round(v[-1][0] - v[0][0], 1)] if v else None
        if scenario == "replay":
            # Back to each group: first the tab it was left on (the last one looked at), then its others.
            back = []
            for g in (1, 2, 0):
                order = groups[g][-1:] + groups[g][:-1] if g else groups[0][1:]
                for i, n in enumerate(order):
                    e = show(browser, server, n, g)
                    s = server.wait("settled", n, e["since"], 10)
                    back.append({"page": n, "group": g + 1, "first_of_group": bool(g) and i == 0, "ms": e["ms"],
                                 "reloaded": server.loads[n] > e["loads"], "scroll": int(s[3]["y"]) if s else None})
            out["back"] = back
        else:
            out["states_at_end"] = browser.states(groups)
        # One row a second up to 3 minutes, then one every ten.
        out["fields"], out["rows"] = FIELDS, [r for i, r in enumerate(rows) if r[0] < 180 or i % 10 == 0]
        out["desktop_open"] = winproc.desktop_open()
    finally:
        if browser:
            if isinstance(browser, Emblem):
                browser.call.f.close()
            out["quit_seconds"] = browser.job.close()
        server.shutdown()
        server.server_close()
        if browser and os.path.basename(browser.folder).startswith(("b114edge", "Emblem (b114-")):
            for _ in range(8):
                shutil.rmtree(browser.folder, ignore_errors=True)
                if not os.path.exists(browser.folder):
                    break
                time.sleep(1)
            out["folder_removed"] = not os.path.exists(browser.folder)
        out["whole_run_seconds"] = round(time.perf_counter() - began)
    return out


def brief(o):
    keys = ("config", "scenario", "seed", "primary_ws", "primary_commit", "cpu_pct_of_a_core", "other_cpu_pct", "viewport", "outside",
            "quit_seconds", "whole_run_seconds", "person_active", "types_at_end", "states_at_end")
    return json.dumps({k: o.get(k) for k in keys})


def plan(a):
    """Every scenario of every round, the configurations in a new random order each time. Runs already on disk are kept, so a plan
    that was stopped goes on. A run beside a busy machine is moved aside and done again."""
    os.makedirs(a.out, exist_ok=True)
    with open(os.path.join(a.out, "machine.json"), "w") as f:
        json.dump(machine(a.emblem), f, indent=1)
    for r in range(1, a.rounds + 1):
        for scenario in a.scenarios.split(","):
            order = a.configs.split(",")
            random.Random("%d %s" % (r, scenario)).shuffle(order)
            for place, config in enumerate(order):
                path = os.path.join(a.out, "%s-%d-%s.json" % (scenario, r, config))
                if os.path.exists(path):
                    continue
                seconds = 122 if scenario == "replay" else 1023 if scenario == "static" and r <= a.long else 151
                for attempt in range(1, a.tries + 1):
                    try:
                        o = run(config, scenario, 11400 + r, seconds, a.emblem) | {"round": r, "place": place + 1, "attempt": attempt}
                        why = ("the screen was locked" if not o["desktop_open"] else "the window was resized"
                               if o["viewport_at_end"] != o["viewport"] else "another process was busy"
                               if o["other_cpu_pct"] > a.busy else None)
                    except Exception as e:  # The next run does not depend on this one.
                        o, why = {"config": config, "scenario": scenario, "round": r, "error": str(e)}, str(e)
                    aside = path if not why else path[:-5] + ".discarded-%d.json" % time.time()
                    with open(aside, "w") as f:
                        json.dump(o, f)
                    print(time.strftime("%H:%M:%S"), "discarded: " + why if why else "kept", brief(o), flush=True)
                    time.sleep(10)
                    if not why:
                        break
    print("done", flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    s = p.add_subparsers(dest="verb", required=True)
    one, many = s.add_parser("one"), s.add_parser("plan")
    one.add_argument("config", choices=CONFIGS)
    one.add_argument("scenario", choices=GROUPS)
    one.add_argument("seed", type=int)
    one.add_argument("seconds", type=int)
    many.add_argument("--rounds", type=int, default=7)
    many.add_argument("--long", type=int, default=3)
    many.add_argument("--configs", default="emblem,edge")
    many.add_argument("--scenarios", default="static,control,video,replay")
    many.add_argument("--busy", type=float, default=10, help="CPU of everything else, %% of the machine, over which a run is redone")
    many.add_argument("--tries", type=int, default=3)
    for q in (one, many):
        q.add_argument("--emblem", required=True)
        q.add_argument("--out", required=True)
    a = p.parse_args()
    if a.verb == "plan":
        plan(a)
    else:
        o = run(a.config, a.scenario, a.seed, a.seconds, a.emblem)
        os.makedirs(a.out, exist_ok=True)
        with open(os.path.join(a.out, "one-%s-%s.json" % (a.scenario, a.config)), "w") as f:
            json.dump(o, f)
        print(brief(o))
        sys.exit(0)
