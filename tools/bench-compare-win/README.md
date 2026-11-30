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
