# Windows Browser Comparison Benchmark (Archive)

> **Status: Exploratory Run 1 archive — NOT quotable for release notes or marketing.**
>
> Run 1 (`run1-2026-11-30.json`) was an exploratory 4-browser comparison of Emblem `v0.1.0-win-preview.3` (`7d206a3`) against Chrome `158`, Edge `158`, and Brave `158` on Windows 11 Home (Build 26300, 10C/16T CPU, 31.8 GiB RAM, 180 Hz monitor).
> It served its purpose by surfacing two concrete Windows bugs now tracked in **Issue #53** (intermittent ~5.5 s WebView2 first-controller outlier + first-paint latency, and 180 Hz idle CPU).
>
> Repeatable, quotable numbers (interleaved `n >= 7` cold runs, standard Speedometer 3.x / JetStream 2.x local harnesses, 180 Hz vs 60 Hz idle CPU, 17-min tab sleep, and Brave session-restore fix) are tracked separately in **Issue #54**.

## Files

- [`run_browser_bench.ps1`](run_browser_bench.ps1): Sanitized PowerShell 5.1 harness used for Run 1 (local paths parameterized via `$PSScriptRoot` and `-EmblemExe`).
  - Zero impact on real browser profiles: uses isolated temp `--user-data-dir` folders for Chromium browsers and `--world benchcmp` for Emblem (R9).
  - Zero external network variance: serves synthetic pages and JS/DOM/Canvas/storage/burst workloads from an in-process `127.0.0.1` loopback HTTP server.
  - Exact Win32 Job Object + `CreateToolhelp32Snapshot` process-tree tracking, `PROCESS_MEMORY_COUNTERS_EX2` (`PrivateWorkingSetSize`, `PrivateUsage`), and `GetProcessTimes` CPU.
- [`run1-2026-11-30.json`](run1-2026-11-30.json): Unmodified raw JSON output from exploratory Run 1 on `v0.1.0-win-preview.3` (zero usernames or local machine paths).

## Known Caveats of Run 1 (addressed in Issue #54)

1. Only `n = 3` sequential cold runs (not interleaved), which caught one `5,573 ms` WebView2 outlier later traced to `MicrosoftEdge/WebView2Feedback#5796` (Issue #53).
2. Microbenchmarks (`bench.html`, `dom.html`, `canvas.html`, etc.) are synthetic — useful for regression checks, not standard cross-browser scores like Speedometer 3.x or JetStream 2.x.
3. Brave's 10-tab session-restore trial opened 1 blank tab (needs `--restore-last-session` or Brave prefs seeding in Benchmark v2).
4. Emblem's 15-minute idle tab sleep (F2) was not exercised inside the short Run 1 window.
5. Idle CPU was measured on a 180 Hz display only (not paired with 60 Hz).

## Usage

```powershell
# Defaults to dist\Emblem\emblem.exe (falling back to target\release\emblem.exe)
powershell -ExecutionPolicy Bypass -File tools\bench-compare-win\run_browser_bench.ps1 `
    -OutJson .\bench_out.json `
    -ColdRuns 3 `
    -IdleSeconds 20
```

# Memory of Spaces, Emblem and Edge (#114)

A second, separate harness (Python 3.12 or later, standard library only; `ffmpeg` on the path for the video case).

| File | What it is |
|---|---|
| `spaces_memory.py` | runs one launch (`one`) or whole rounds (`plan`) and writes one JSON file per run |
| `fixtures.py` | the pages, made from a seed, and the loopback server; the pages report to it when they are ready, usable and where they are scrolled |
| `winproc.py` | the Job Object, the memory counters of each process (`PrivateWorkingSetSize`, `PrivateUsage`), CPU, window size |
| `summarize.py` | the tables: median (min to max), n; overlapping ranges are "no measurable difference" |
| `signals.py` | which "do not sleep this page" signals reach Emblem, asked of the real app |

```powershell
$env:CARGO_TARGET_DIR = "$PWD\target"; cargo build --release -p emblem; cargo build -p emblem-mcp
cd tools\bench-compare-win
python spaces_memory.py plan --rounds 7 --long 3 --emblem ..\..\target\release\emblem.exe --out <folder>
python summarize.py <folder> --pack <file.json>
python signals.py --case main --emblem ..\..\target\release\emblem.exe --mcp ..\..\target\debug\emblem-mcp.exe
```

A plan that was stopped goes on where it was: a run that is on disk is not done again.

**What a run does.** A new test world (`b114-<pid>`) or a new Edge folder; page 1; the window is sized until the viewport is 1280 x 800
device pixels; one page a second, each in front as it opens, in three Spaces of 8, 6 and 6 that share their sign-ins; every tab is looked at
once and must report that it is ready and usable; then page 1 again, and the idle clock starts. One sample a second. The window stays over the others
(a covered page stops drawing) and the display is kept on. Then the window is asked to close, the folder is removed, and 10 s pass.

| Case | Page 1 | Other pages | Idle time |
|---|---|---|---|
| `static` | text | 19: images, 6,000 DOM rows with script, canvas, table, 24 MiB of memory, in turn | 150 s; 17 min in the first `--long` rounds |
| `control` | text | one page with images | 150 s |
| `video` | a 720p H.264 video that plays | as `static` | 150 s |
| `replay` | text | as `static` | 2 min, then every page of groups 2, 3 and 1 is shown again |

The seed of round *r* is `11400 + r`, the same for every configuration of the round; the order of the configurations is random in each round.
"Usable" is: the page is visible, its content is there and it drew two frames. A page scrolls itself to 1,200 px on its first load only, so after a
reload the place is where the browser put it.

**What it does not do.**
- Edge's tabs are not in tab groups: nothing outside Edge can make one without an extension, and the run has none.
- Edge's tab states cannot be asked from outside. The number of renderers is not the number of loaded tabs.
- `other_new` counts Edge, WebView2 and Emblem processes that started beside the run; the person's own programs start some too. A process that left the
  job but names the run's folder is in `escaped`, with its memory, and not in the sums.
- A name of a program that is not Windows' or a browser's is written as "another program".
- `states_at_end` is asked after the last sample. Looking into a Space shows its remembered tab, which is why one tab in each is `active`.
