"""The tables of the Spaces memory benchmark (#114) from the runs in a folder, as Markdown.

  python summarize.py <folder> [--base emblem] [--pack runs.json]

Every figure is median (min to max), n. Two ranges that overlap are "no measurable difference" (#54). `--pack` writes all runs in one
file for the repository; the tables can be made again from it (give the file instead of the folder).
"""
import argparse
import glob
import json
import os
import statistics


def load(path):
    if os.path.isfile(path):
        with open(path) as f:
            return json.load(f)
    out = {"machine": json.load(open(os.path.join(path, "machine.json"))), "runs": [], "discarded": []}
    for p in sorted(glob.glob(os.path.join(path, "*-*.json"))):
        with open(p) as f:
            (out["discarded"] if ".discarded" in p else out["runs"]).append(json.load(f))
    # Of a discarded run only what says why it was.
    out["discarded"] = [{k: o.get(k) for k in ("config", "scenario", "round", "attempt", "error", "other_cpu_pct", "primary_ws")} for o in out["discarded"]]
    return out


def cell(xs, digits=0):
    xs = [x for x in xs if x is not None]
    if not xs:
        return "not measured"
    f = "%%.%df" % digits
    return "%s (%s to %s), %d" % (f % statistics.median(xs), f % min(xs), f % max(xs), len(xs))


def table(head, rows):
    print("| " + " | ".join(head) + " |\n|" + "---|" * len(head))
    for r in rows:
        print("| " + " | ".join(str(c) for c in r) + " |")
    print()


def apart(a, b):
    a, b = [x for x in a if x is not None], [x for x in b if x is not None]
    if not a or not b:
        return "not measured"
    if min(len(a), len(b)) < 3:
        return "too few rounds"
    return "no measurable difference" if min(a) <= max(b) and min(b) <= max(a) else "ranges apart"


def main():
    p = argparse.ArgumentParser()
    p.add_argument("path")
    p.add_argument("--base", default="emblem")
    p.add_argument("--pack")
    a = p.parse_args()
    data = load(a.path)
    if a.pack:
        with open(a.pack, "w", newline="\n") as f:
            json.dump(data, f, separators=(",", ":"))
            f.write("\n")
    runs = data["runs"]
    configs = sorted({r["config"] for r in runs}, key=lambda c: (c != a.base, c == "edge", c))
    of = lambda c, s: sorted((r for r in runs if r["config"] == c and r["scenario"] == s), key=lambda r: r["round"])

    print("### Mean of 120 to 150 s, MiB\n")
    rows = []
    for s in ("static", "control", "video"):
        for c in configs:
            rs = of(c, s)
            if rs:
                rows.append([s, c, cell([r["primary_ws"] for r in rs]), cell([r["primary_commit"] for r in rs]),
                             cell([r["cpu_pct_of_a_core"] for r in rs], 1)])
    table(["case", "configuration", "private working set", "private commit", "CPU, % of one core, whole idle time"], rows)

    print("### Difference in the same round, MiB\n")
    rows = []
    for s in ("static", "control", "video"):
        for c in configs:
            for d in configs:
                # Savings: the base minus a candidate. Gap: any Emblem minus Edge.
                if (c == a.base and d not in (a.base, "edge")) or (c != "edge" and d == "edge"):
                    x, y = {r["round"]: r for r in of(c, s)}, {r["round"]: r for r in of(d, s)}
                    both = sorted(x.keys() & y.keys())
                    if both:
                        for f in ("primary_ws", "primary_commit"):
                            gap = [x[r][f] - y[r][f] for r in both]
                            pct = [100 * g / x[r][f] for g, r in zip(gap, both)]
                            what = "gap: %s - edge" % c if d == "edge" else "savings: %s - %s" % (c, d)
                            rows.append([s, what, f.removeprefix("primary_").replace("ws", "private working set"), cell(gap),
                                         "" if d == "edge" else cell(pct, 1), apart([x[r][f] for r in both], [y[r][f] for r in both])])
    table(["case", "what", "measure", "MiB", "%", "ranges"], rows)

    print("### 20 pages over time, private working set / private commit, MiB, and renderers\n")
    rows = []
    for c in configs:
        for t in ("30", "60", "120", "480", "1020"):
            pts = [r["points"][t] for r in of(c, "static") if t in r["points"]]
            if pts:
                rows.append([c, "%s s" % t] + [cell([q[f] for q in pts]) for f in ("private_ws", "commit", "renderer_ws", "gpu_ws", "renderers")])
    table(["configuration", "after", "private working set", "commit", "of it renderers (working set)", "GPU process (working set)", "renderer processes"], rows)

    print("### Back to a group after 2 minutes, ms to usable\n")
    rows = []
    for c in configs:
        back = [b for r in of(c, "replay") for b in r["back"]]
        if back:
            ms = sorted(b["ms"] for b in back)
            first = [b["ms"] for b in back if b["first_of_group"]]
            rows.append([c, cell(ms), "%.0f" % ms[min(len(ms) - 1, int(len(ms) * 0.95))], cell(first), sum(b["reloaded"] for b in back),
                         "%d of %d" % (sum(b["scroll"] is not None and abs(b["scroll"] - 1200) <= 2 for b in back), len(back))])
    table(["configuration", "all pages", "p95", "first page of a group", "reloads", "scroll place kept"], rows)

    print("### Checks\n")
    rows = []
    for c in configs:
        rs = [r for r in runs if r["config"] == c]
        frames = [(r["video_frames"][1] - r["video_frames"][0]) / r["video_frames"][2] for r in rs if r.get("video_frames") and r["video_frames"][2]]
        esc = [r["outside"]["escaped"] for r in rs]
        states = {}
        for r in rs:
            for x in (y for g in r.get("states_at_end") or [] for y in g):
                key = (r["seconds"], x)
                states[key] = states.get(key, 0) + 1
        rows.append([c, len(rs), ", ".join("%dx%d" % v for v in sorted({tuple(r["viewport"]) for r in rs})),
                     "%d runs, at most %.0f MiB" % (sum(bool(e) for e in esc), max([sum(q[1] for q in e) for e in esc] or [0])),
                     sum(r["quit_seconds"] is None for r in rs), cell([r["other_cpu_pct"] for r in rs], 1), cell([r["free_lowest"] / 1024 for r in rs], 1),
                     sum(r["reloads_while_idle"] for r in rs), cell(frames, 1),
                     "; ".join("%d s: %d %s" % (k[0], v, k[1]) for k, v in sorted(states.items(), key=str)) or "cannot be asked"])
    table(["configuration", "runs", "viewport", "with a process outside its job", "had to be killed", "CPU of everything else, % of the machine",
           "lowest free memory, GiB", "reloads while idle", "video frames/s", "tab states at the end"], rows)
    print("Discarded and done again: %d. Machine: %s" % (len(data["discarded"]), json.dumps(data["machine"])))


if __name__ == "__main__":
    main()
