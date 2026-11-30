#Requires -Version 5.1
<#
.SYNOPSIS
    Full isolated desktop browser benchmark & stress test suite:
    Emblem (v0.1.0-win-preview.3) vs Google Chrome vs Microsoft Edge vs Brave.

    - Zero impact on real user profiles (isolated temp --user-data-dir / Emblem --world benchcmp).
    - Zero external network variance (in-process 127.0.0.1 loopback server).
    - Exact Win32 Job Object + CreateToolhelp32Snapshot process-tree isolation.
    - Exact Win32 PROCESS_MEMORY_COUNTERS_EX2 (PrivateWorkingSetSize & Commit) and GetProcessTimes CPU.
#>
[CmdletBinding()]
param(
    [string]$OutJson = (Join-Path $PSScriptRoot 'bench_results.json'),
    [string]$EmblemExe = '',
    [int]$ColdRuns = 3,
    [int]$IdleSeconds = 20
)

Set-StrictMode -Version 1.0
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class BenchWin32 {
    [StructLayout(LayoutKind.Sequential)]
    public struct PROCESS_MEMORY_COUNTERS_EX2 {
        public uint cb;
        public uint PageFaultCount;
        public UIntPtr PeakWorkingSetSize;
        public UIntPtr WorkingSetSize;
        public UIntPtr QuotaPeakPagedPoolUsage;
        public UIntPtr QuotaPagedPoolUsage;
        public UIntPtr QuotaPeakNonPagedPoolUsage;
        public UIntPtr QuotaNonPagedPoolUsage;
        public UIntPtr PagefileUsage;
        public UIntPtr PeakPagefileUsage;
        public UIntPtr PrivateUsage;
        public UIntPtr PrivateWorkingSetSize;
        public ulong SharedCommitUsage;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct PROCESSENTRY32W {
        public uint dwSize;
        public uint cntUsage;
        public uint th32ProcessID;
        public UIntPtr th32DefaultHeapID;
        public uint th32ModuleID;
        public uint cntThreads;
        public uint th32ParentProcessID;
        public int pcPriClassBase;
        public uint dwFlags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)]
        public string szExeFile;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct FILETIME {
        public uint dwLowDateTime;
        public uint dwHighDateTime;
        public ulong ToUInt64() { return ((ulong)dwHighDateTime << 32) | dwLowDateTime; }
    }

    public delegate bool EnumWindowsProc(IntPtr hwnd, IntPtr lParam);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr OpenProcess(uint dwDesiredAccess, bool bInheritHandle, uint dwProcessId);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool CloseHandle(IntPtr hObject);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr CreateToolhelp32Snapshot(uint dwFlags, uint th32ProcessID);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern bool Process32FirstW(IntPtr hSnapshot, ref PROCESSENTRY32W lppe);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern bool Process32NextW(IntPtr hSnapshot, ref PROCESSENTRY32W lppe);

    [DllImport("psapi.dll", SetLastError = true)]
    public static extern bool GetProcessMemoryInfo(IntPtr hProcess, out PROCESS_MEMORY_COUNTERS_EX2 ppsmemCounters, uint cb);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool GetProcessTimes(IntPtr hProcess, out FILETIME lpCreationTime, out FILETIME lpExitTime, out FILETIME lpKernelTime, out FILETIME lpUserTime);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern IntPtr CreateJobObjectW(IntPtr lpJobAttributes, string lpName);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool AssignProcessToJobObject(IntPtr hJob, IntPtr hProcess);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool QueryInformationJobObject(IntPtr hJob, int JobObjectInformationClass, IntPtr lpJobObjectInfo, uint cbJobObjectInfoLength, out uint lpReturnLength);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool TerminateJobObject(IntPtr hJob, uint uExitCode);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern bool TerminateProcess(IntPtr hProcess, uint uExitCode);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetWindowTextLengthW(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern IntPtr GetWindowLongPtrW(IntPtr hWnd, int nIndex);

    [DllImport("user32.dll")]
    public static extern bool PostMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);

    public const uint PROCESS_QUERY_LIMITED_INFORMATION = 0x1000;
    public const uint PROCESS_VM_READ = 0x0010;
    public const uint PROCESS_TERMINATE = 0x0001;
    public const uint TH32CS_SNAPPROCESS = 0x00000002;
    public const int JobObjectBasicProcessIdList = 3;

    public static HashSet<uint> GetTreePids(uint rootPid, IntPtr jobHandle) {
        var pids = new HashSet<uint>();
        if (jobHandle != IntPtr.Zero) {
            int bufSize = 8 + 1024 * IntPtr.Size;
            IntPtr buf = Marshal.AllocHGlobal(bufSize);
            try {
                uint retLen = 0;
                if (QueryInformationJobObject(jobHandle, JobObjectBasicProcessIdList, buf, (uint)bufSize, out retLen)) {
                    int count = Marshal.ReadInt32(buf, 4);
                    for (int i = 0; i < count; i++) {
                        ulong p = (ulong)Marshal.ReadIntPtr(buf, 8 + i * IntPtr.Size).ToInt64();
                        if (p > 0 && p <= uint.MaxValue) pids.Add((uint)p);
                    }
                }
            } finally {
                Marshal.FreeHGlobal(buf);
            }
        }

        // Also union with Toolhelp32 parent-child walk starting from rootPid
        var children = new Dictionary<uint, List<uint>>();
        var alive = new HashSet<uint>();
        IntPtr snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if (snap != IntPtr.Zero && snap != new IntPtr(-1)) {
            try {
                var pe = new PROCESSENTRY32W { dwSize = (uint)Marshal.SizeOf(typeof(PROCESSENTRY32W)) };
                if (Process32FirstW(snap, ref pe)) {
                    do {
                        alive.Add(pe.th32ProcessID);
                        List<uint> list;
                        if (!children.TryGetValue(pe.th32ParentProcessID, out list)) {
                            list = new List<uint>();
                            children[pe.th32ParentProcessID] = list;
                        }
                        list.Add(pe.th32ProcessID);
                    } while (Process32NextW(snap, ref pe));
                }
            } finally {
                CloseHandle(snap);
            }
        }

        var queue = new Queue<uint>();
        if (alive.Contains(rootPid)) {
            pids.Add(rootPid);
            queue.Enqueue(rootPid);
        }
        foreach (var existing in new List<uint>(pids)) {
            if (alive.Contains(existing)) queue.Enqueue(existing);
        }
        while (queue.Count > 0) {
            uint cur = queue.Dequeue();
            List<uint> kids;
            if (children.TryGetValue(cur, out kids)) {
                foreach (uint k in kids) {
                    if (pids.Add(k)) queue.Enqueue(k);
                }
            }
        }
        pids.RemoveWhere(p => !alive.Contains(p));
        return pids;
    }

    public static bool HasVisibleWindow(HashSet<uint> pids) {
        bool found = false;
        EnumWindows((h, l) => {
            uint pid = 0;
            GetWindowThreadProcessId(h, out pid);
            if (pids.Contains(pid) && IsWindowVisible(h)) {
                long ex = GetWindowLongPtrW(h, -20).ToInt64();
                int len = GetWindowTextLengthW(h);
                if ((ex & 0x80) == 0 && len > 0) {
                    found = true;
                    return false;
                }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static int CloseTreeWindows(HashSet<uint> pids) {
        int sent = 0;
        EnumWindows((h, l) => {
            uint pid = 0;
            GetWindowThreadProcessId(h, out pid);
            if (pids.Contains(pid) && IsWindowVisible(h)) {
                long ex = GetWindowLongPtrW(h, -20).ToInt64();
                int len = GetWindowTextLengthW(h);
                if ((ex & 0x80) == 0 && len > 0) {
                    if (PostMessageW(h, 0x0010, IntPtr.Zero, IntPtr.Zero)) sent++;
                }
            }
            return true;
        }, IntPtr.Zero);
        return sent;
    }

    public sealed class MemSnapshot {
        public int ProcessCount;
        public ulong RootPrivateWsBytes;
        public ulong RootCommitBytes;
        public ulong TotalPrivateWsBytes;
        public ulong TotalCommitBytes;
        public ulong TotalWorkingSetBytes;
    }

    public static MemSnapshot SampleMemory(uint rootPid, IntPtr jobHandle) {
        var pids = GetTreePids(rootPid, jobHandle);
        var snap = new MemSnapshot { ProcessCount = pids.Count };
        uint cb = (uint)Marshal.SizeOf(typeof(PROCESS_MEMORY_COUNTERS_EX2));
        foreach (uint pid in pids) {
            IntPtr h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, false, pid);
            if (h == IntPtr.Zero) h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
            if (h == IntPtr.Zero) continue;
            try {
                PROCESS_MEMORY_COUNTERS_EX2 pmc;
                if (GetProcessMemoryInfo(h, out pmc, cb)) {
                    ulong pws = pmc.PrivateWorkingSetSize.ToUInt64();
                    ulong com = pmc.PrivateUsage.ToUInt64();
                    ulong ws = pmc.WorkingSetSize.ToUInt64();
                    snap.TotalPrivateWsBytes += pws;
                    snap.TotalCommitBytes += com;
                    snap.TotalWorkingSetBytes += ws;
                    if (pid == rootPid) {
                        snap.RootPrivateWsBytes = pws;
                        snap.RootCommitBytes = com;
                    }
                }
            } finally {
                CloseHandle(h);
            }
        }
        return snap;
    }

    public static Dictionary<uint, ulong> SampleCpu100ns(uint rootPid, IntPtr jobHandle) {
        var pids = GetTreePids(rootPid, jobHandle);
        var map = new Dictionary<uint, ulong>();
        foreach (uint pid in pids) {
            IntPtr h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid);
            if (h == IntPtr.Zero) continue;
            try {
                FILETIME cr, ex, kt, ut;
                if (GetProcessTimes(h, out cr, out ex, out kt, out ut)) {
                    map[pid] = kt.ToUInt64() + ut.ToUInt64();
                }
            } finally {
                CloseHandle(h);
            }
        }
        return map;
    }

    public static void KillRemaining(uint rootPid, IntPtr jobHandle) {
        if (jobHandle != IntPtr.Zero) {
            TerminateJobObject(jobHandle, 0);
        }
        var pids = GetTreePids(rootPid, IntPtr.Zero);
        foreach (uint pid in pids) {
            IntPtr h = OpenProcess(PROCESS_TERMINATE, false, pid);
            if (h != IntPtr.Zero) {
                try { TerminateProcess(h, 0); } finally { CloseHandle(h); }
            }
        }
    }
}

public sealed class BenchHttpServer : IDisposable {
    private readonly TcpListener _listener;
    private readonly Thread _thread;
    private volatile bool _stop;
    public int Port { get; private set; }
    public readonly ConcurrentQueue<string> RequestLog = new ConcurrentQueue<string>();
    public readonly ConcurrentDictionary<string, long> BeaconsMs = new ConcurrentDictionary<string, long>();
    public readonly ConcurrentDictionary<string, string> Reports = new ConcurrentDictionary<string, string>();
    public readonly Stopwatch Clock = Stopwatch.StartNew();

    private readonly string _articleHtml;
    private readonly string _engineBenchHtml;

    public BenchHttpServer() {
        _articleHtml = BuildArticleHtml();
        _engineBenchHtml = BuildEngineBenchHtml();
        _listener = new TcpListener(IPAddress.Loopback, 0);
        _listener.Start();
        Port = ((IPEndPoint)_listener.LocalEndpoint).Port;
        _thread = new Thread(Run) { IsBackground = true };
        _thread.Start();
    }

    public void ClearLog() {
        string dummy;
        while (RequestLog.TryDequeue(out dummy)) {}
    }

    public void ClearBeacons() {
        BeaconsMs.Clear();
    }

    private static string BuildArticleHtml() {
        var sb = new StringBuilder();
        sb.Append("<!doctype html><html><head><meta charset='utf-8'><title>Emblem Bench Article</title><style>");
        sb.Append("body{font-family:Segoe UI,system-ui,sans-serif;max-width:900px;margin:24px auto;background:#f7f7f5;color:#1b1b18;line-height:1.6}");
        sb.Append(".grid{display:grid;grid-template-columns:repeat(3,1fr);gap:12px;margin:16px 0}.card{background:#fff;border:1px solid #e2e2dd;border-radius:10px;padding:12px;box-shadow:0 1px 2px rgba(0,0,0,.04)}");
        sb.Append("</style></head><body><h1>Benchmark Article Fixture</h1><div class='grid'>");
        for (int i = 0; i < 120; i++) {
            sb.Append("<div class='card'><h3>Section ").Append(i)
              .Append("</h3><p>Deterministic local article content for baseline browser memory and idle CPU evaluation item ")
              .Append(i).Append(".</p></div>");
        }
        sb.Append("</div></body></html>");
        return sb.ToString();
    }

    private static string BuildHeavyHtml(string tabId) {
        var sb = new StringBuilder();
        sb.Append("<!doctype html><html><head><meta charset='utf-8'><title>Heavy Tab ").Append(tabId).Append("</title><style>");
        sb.Append("body{font-family:Segoe UI,sans-serif;margin:16px;background:#111317;color:#e6e8ec}");
        sb.Append(".row{display:flex;justify-content:space-between;padding:4px 8px;border-bottom:1px solid #22262e;font-size:12px}");
        sb.Append("canvas{border:1px solid #333;border-radius:6px;display:block;margin-bottom:12px}");
        sb.Append("</style></head><body><h2>Heavy Stress Tab #").Append(tabId).Append("</h2>");
        sb.Append("<canvas id='c' width='500' height='240'></canvas><div id='list'></div><script>");
        int tabN;
        if (!int.TryParse(tabId, out tabN)) tabN = 1;
        sb.Append("const tabNum = ").Append(tabN).Append(";");
        // Allocate 2 MiB of unique non-zero bytes so OS cannot zero-page collapse tabs
        sb.Append("window.__heap = new Uint8Array(2 * 1024 * 1024);");
        sb.Append("for (let i = 0; i < window.__heap.length; i += 64) { window.__heap[i] = (i + tabNum * 37) & 255; }");
        // Render canvas once
        sb.Append("const ctx = document.getElementById('c').getContext('2d');");
        sb.Append("ctx.fillStyle='#181c24';ctx.fillRect(0,0,500,240);");
        sb.Append("for (let i=0;i<180;i++){ctx.fillStyle='hsl('+((i*7+tabNum*29)%360)+',70%,55%)';ctx.fillRect((i*17)%480,(i*23)%220,18,18);}");
        // Build 650 styled DOM rows (~2000 nodes)
        sb.Append("const list = document.getElementById('list'); const frag = document.createDocumentFragment();");
        sb.Append("for (let i=0;i<650;i++){const d=document.createElement('div');d.className='row';");
        sb.Append("const a=document.createElement('span');a.textContent='Tab '+tabNum+' item #'+i;");
        sb.Append("const b=document.createElement('span');b.textContent='val='+(i*tabNum+13);");
        sb.Append("d.appendChild(a);d.appendChild(b);frag.appendChild(d);} list.appendChild(frag);");
        sb.Append("requestAnimationFrame(()=>fetch('/beacon?key=heavy_'+tabNum,{keepalive:true}).catch(()=>{}));");
        sb.Append("</script></body></html>");
        return sb.ToString();
    }

    private static string BuildEngineBenchHtml() {
        return @"<!doctype html><html><head><meta charset='utf-8'><title>Emblem Engine Stress Benchmark</title>
<style>
body{font-family:Segoe UI,sans-serif;background:#0e1116;color:#e6edf3;margin:20px}
#stage{display:grid;grid-template-columns:repeat(4,1fr);gap:6px;margin-top:12px}
.todo{padding:6px 8px;border:1px solid #30363d;border-radius:6px;background:#161b22;font-size:12px}
.todo.done{opacity:.5;text-decoration:line-through;background:#1f2937}
canvas{border:1px solid #30363d;border-radius:8px;display:block;margin:12px 0}
</style></head><body>
<h2>Deterministic Local Web Engine Benchmark</h2>
<div id='status'>Running...</div>
<canvas id='cv' width='960' height='540'></canvas>
<div id='stage'></div>
<script>
(async function() {
  const params = new URLSearchParams(location.search);
  const runKey = params.get('key') || 'default';
  const status = document.getElementById('status');
  const stage = document.getElementById('stage');

  function median(arr) {
    const s = arr.slice().sort((a,b)=>a-b);
    return s[Math.floor(s.length/2)];
  }

  // 1. DOM + Style + Layout stress (Speedometer-style)
  function benchDom() {
    const t0 = performance.now();
    stage.textContent = '';
    const items = [];
    const frag = document.createDocumentFragment();
    for (let i = 0; i < 2000; i++) {
      const el = document.createElement('div');
      el.className = 'todo';
      el.dataset.idx = String(i);
      el.textContent = 'Task #' + i + ' — ' + ((i * 7919) % 10000);
      frag.appendChild(el);
      items.push(el);
    }
    stage.appendChild(frag);
    let h = stage.getBoundingClientRect().height;
    // Toggle every 2nd item & flush layout
    for (let i = 0; i < items.length; i += 2) items[i].classList.add('done');
    h += items[items.length - 1].getBoundingClientRect().top;
    // Sort in reverse & re-insert 500 items
    const sub = items.slice(0, 500).reverse();
    const frag2 = document.createDocumentFragment();
    for (const el of sub) frag2.appendChild(el);
    stage.prepend(frag2);
    h += stage.getBoundingClientRect().height;
    // Filter/remove done items
    for (let i = 0; i < items.length; i += 2) items[i].remove();
    h += stage.getBoundingClientRect().height;
    stage.textContent = '';
    window.__sink = h;
    return performance.now() - t0;
  }

  // 2. JS Compute + JSON + Sort + Map GC stress
  function benchJs() {
    const t0 = performance.now();
    const data = new Array(25000);
    for (let i = 0; i < 25000; i++) {
      data[i] = { id: i, k: 'item_' + (i % 97), v: (i * 2654435761) >>> 0, tags: ['a', 'b', 'c' + (i & 7)] };
    }
    const raw = JSON.stringify(data);
    const parsed = JSON.parse(raw);
    parsed.sort((a, b) => (a.v - b.v) || (a.id - b.id));
    const agg = new Map();
    for (const row of parsed) agg.set(row.k, (agg.get(row.k) || 0) + (row.v & 255));
    // Prime sieve up to 200,000
    const lim = 200000, sieve = new Uint8Array(lim);
    let primes = 0;
    for (let i = 2; i < lim; i++) {
      if (!sieve[i]) { primes++; for (let j = i * 2; j < lim; j += i) sieve[j] = 1; }
    }
    window.__sink2 = agg.size + primes;
    return performance.now() - t0;
  }

  // 3. WebCrypto SHA-256 (16 MiB) + 256x256 Float64 matrix multiply
  async function benchCryptoMath() {
    const t0 = performance.now();
    const buf = new Uint8Array(16 * 1024 * 1024);
    for (let i = 0; i < buf.length; i += 1024) buf[i] = (i >>> 10) & 255;
    const digest = await crypto.subtle.digest('SHA-256', buf);
    const n = 256;
    const A = new Float64Array(n * n), B = new Float64Array(n * n), C = new Float64Array(n * n);
    for (let i = 0; i < n * n; i++) { A[i] = (i % 17) * 0.13; B[i] = (i % 19) * 0.17; }
    for (let i = 0; i < n; i++) {
      const row = i * n;
      for (let k = 0; k < n; k++) {
        const aik = A[row + k];
        const brow = k * n;
        for (let j = 0; j < n; j++) C[row + j] += aik * B[brow + j];
      }
    }
    window.__sink3 = new Uint8Array(digest)[0] + C[n * n - 1];
    return performance.now() - t0;
  }

  // 4. Canvas 2D 90-frame animation stress (800 particles + shadows)
  function benchCanvas() {
    return new Promise(resolve => {
      const cv = document.getElementById('cv');
      const ctx = cv.getContext('2d');
      const pts = [];
      for (let i = 0; i < 800; i++) {
        pts.push({
          x: (i * 53) % 960, y: (i * 97) % 540,
          vx: ((i % 7) - 3) * 1.4 || 1.2, vy: ((i % 5) - 2) * 1.4 || -1.1,
          r: 3 + (i % 6), c: 'hsl(' + ((i * 11) % 360) + ',75%,58%)'
        });
      }
      const frames = 90;
      let count = 0;
      let renderSum = 0;
      let tStart = 0;
      let prev = 0;
      const intervals = [];
      function step(ts) {
        if (count === 0) { tStart = ts; prev = ts; }
        else { intervals.push(ts - prev); prev = ts; }
        const r0 = performance.now();
        ctx.fillStyle = '#0e1116';
        ctx.fillRect(0, 0, 960, 540);
        ctx.shadowBlur = 6;
        for (let i = 0; i < pts.length; i++) {
          const p = pts[i];
          p.x += p.vx; p.y += p.vy;
          if (p.x < 0 || p.x > 960) p.vx = -p.vx;
          if (p.y < 0 || p.y > 540) p.vy = -p.vy;
          ctx.fillStyle = p.c;
          ctx.shadowColor = p.c;
          ctx.beginPath();
          ctx.arc(p.x, p.y, p.r, 0, Math.PI * 2);
          ctx.fill();
        }
        ctx.shadowBlur = 0;
        renderSum += (performance.now() - r0);
        count++;
        if (count < frames) requestAnimationFrame(step);
        else {
          const wallMs = ts - tStart;
          const fps = ((frames - 1) * 1000) / Math.max(1, wallMs);
          resolve({
            fps: Math.round(fps * 10) / 10,
            avgRenderMs: Math.round((renderSum / frames) * 100) / 100,
            p95IntervalMs: Math.round(intervals.sort((a,b)=>a-b)[Math.floor(intervals.length * 0.95)] * 100) / 100
          });
        }
      }
      requestAnimationFrame(step);
    });
  }

  // 5. Memory spike & recovery stress (128 MiB allocation + checksum + release)
  function benchMemSpike() {
    const t0 = performance.now();
    const blocks = [];
    let sum = 0;
    for (let b = 0; b < 32; b++) {
      const a = new Uint8Array(4 * 1024 * 1024);
      for (let i = 0; i < a.length; i += 4096) a[i] = (b + i) & 255;
      sum += a[0] + a[a.length - 4096];
      blocks.push(a);
    }
    blocks.length = 0;
    window.__sink4 = sum;
    return performance.now() - t0;
  }

  try {
    // Warmup pass
    benchDom(); benchJs(); await benchCryptoMath();

    const domRuns = [], jsRuns = [], cmRuns = [], memRuns = [];
    for (let i = 0; i < 3; i++) {
      domRuns.push(benchDom());
      jsRuns.push(benchJs());
      cmRuns.push(await benchCryptoMath());
      memRuns.push(benchMemSpike());
    }
    const canvas = await benchCanvas();

    const result = {
      key: runKey,
      userAgent: navigator.userAgent,
      dom_ms: Math.round(median(domRuns) * 100) / 100,
      js_ms: Math.round(median(jsRuns) * 100) / 100,
      crypto_math_ms: Math.round(median(cmRuns) * 100) / 100,
      mem_spike_ms: Math.round(median(memRuns) * 100) / 100,
      canvas_fps: canvas.fps,
      canvas_render_ms: canvas.avgRenderMs,
      canvas_p95_ms: canvas.p95IntervalMs
    };
    status.textContent = 'DONE: ' + JSON.stringify(result);
    await fetch('/report?key=' + encodeURIComponent(runKey), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(result)
    });
  } catch (err) {
    const errObj = { key: runKey, error: String(err) };
    status.textContent = 'ERR: ' + errObj.error;
    await fetch('/report?key=' + encodeURIComponent(runKey), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(errObj)
    });
  }
})();
</script></body></html>";
    }

    private void Run() {
        while (!_stop) {
            try {
                if (!_listener.Pending()) { Thread.Sleep(5); continue; }
                var client = _listener.AcceptTcpClient();
                ThreadPool.QueueUserWorkItem(_ => HandleClient(client));
            } catch {
                if (_stop) break;
            }
        }
    }

    private void HandleClient(TcpClient client) {
        using (client)
        using (var stream = client.GetStream()) {
            try {
                client.ReceiveTimeout = 3000;
                var ms = new MemoryStream();
                var buf = new byte[8192];
                int headerEnd = -1;
                int contentLength = 0;
                while (true) {
                    int n = stream.Read(buf, 0, buf.Length);
                    if (n <= 0) break;
                    ms.Write(buf, 0, n);
                    byte[] arr = ms.ToArray();
                    if (headerEnd < 0) {
                        string s = Encoding.ASCII.GetString(arr);
                        int idx = s.IndexOf("\r\n\r\n", StringComparison.Ordinal);
                        if (idx >= 0) {
                            headerEnd = idx + 4;
                            foreach (string line in s.Substring(0, idx).Split(new[] { "\r\n" }, StringSplitOptions.None)) {
                                if (line.StartsWith("Content-Length:", StringComparison.OrdinalIgnoreCase)) {
                                    int.TryParse(line.Substring(15).Trim(), out contentLength);
                                }
                            }
                        }
                    }
                    if (headerEnd >= 0 && arr.Length >= headerEnd + contentLength) break;
                }

                byte[] full = ms.ToArray();
                if (full.Length == 0 || headerEnd < 0) return;
                string headText = Encoding.ASCII.GetString(full, 0, headerEnd);
                string firstLine = headText.Split('\n')[0].Trim();
                string[] parts = firstLine.Split(' ');
                if (parts.Length < 2) return;
                string target = parts[1];
                string path = target;
                string query = "";
                int qIdx = target.IndexOf('?');
                if (qIdx >= 0) {
                    path = target.Substring(0, qIdx);
                    query = target.Substring(qIdx + 1);
                }
                RequestLog.Enqueue(target);

                string qKey = "";
                foreach (string kv in query.Split('&')) {
                    if (kv.StartsWith("key=")) qKey = Uri.UnescapeDataString(kv.Substring(4));
                    else if (kv.StartsWith("tab=") && path == "/heavy") qKey = Uri.UnescapeDataString(kv.Substring(4));
                }

                string contentType = "text/html; charset=utf-8";
                string respBody = "OK";

                if (path == "/beacon") {
                    BeaconsMs[qKey] = Clock.ElapsedMilliseconds;
                    contentType = "text/plain";
                    respBody = "ok";
                } else if (path == "/report") {
                    string body = Encoding.UTF8.GetString(full, headerEnd, Math.Min(contentLength, full.Length - headerEnd));
                    Reports[qKey] = body;
                    contentType = "text/plain";
                    respBody = "recorded";
                } else if (path == "/cold") {
                    respBody = "<!doctype html><html><head><meta charset='utf-8'><title>Cold Start</title></head><body><h1>Cold Start Ready</h1><script>requestAnimationFrame(()=>fetch('/beacon?key=" + Uri.EscapeDataString(qKey) + "',{keepalive:true}).catch(()=>{}));</script></body></html>";
                } else if (path == "/article") {
                    respBody = _articleHtml;
                } else if (path == "/heavy") {
                    respBody = BuildHeavyHtml(string.IsNullOrEmpty(qKey) ? "1" : qKey);
                } else if (path == "/engine-bench") {
                    respBody = _engineBenchHtml;
                } else {
                    respBody = "<!doctype html><html><body>OK</body></html>";
                }

                byte[] bodyBytes = Encoding.UTF8.GetBytes(respBody);
                string hdr = "HTTP/1.1 200 OK\r\nContent-Type: " + contentType +
                    "\r\nCache-Control: no-store\r\nContent-Length: " + bodyBytes.Length +
                    "\r\nConnection: close\r\n\r\n";
                byte[] hdrBytes = Encoding.ASCII.GetBytes(hdr);
                stream.Write(hdrBytes, 0, hdrBytes.Length);
                stream.Write(bodyBytes, 0, bodyBytes.Length);
            } catch {}
        }
    }

    public void Dispose() {
        _stop = true;
        try { _listener.Stop(); } catch {}
    }
}
'@

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $EmblemExe) {
    $distExe = Join-Path $repoRoot 'dist\Emblem\emblem.exe'
    $relExe  = Join-Path $repoRoot 'target\release\emblem.exe'
    $EmblemExe = if (Test-Path -LiteralPath $distExe) { $distExe } else { $relExe }
}
$emblemDir = Split-Path -Parent $EmblemExe

$browsers = @(
    @{ Name = 'Emblem'; Kind = 'emblem'; Exe = $EmblemExe; Dir = $emblemDir },
    @{ Name = 'Chrome'; Kind = 'chromium'; Exe = 'C:\Program Files\Google\Chrome\Application\chrome.exe'; Dir = 'C:\Program Files\Google\Chrome\Application' },
    @{ Name = 'Edge';   Kind = 'chromium'; Exe = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'; Dir = 'C:\Program Files (x86)\Microsoft\Edge\Application' },
    @{ Name = 'Brave';  Kind = 'chromium'; Exe = 'C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe'; Dir = 'C:\Program Files\BraveSoftware\Brave-Browser\Application' }
)

$benchRoot = Join-Path $env:TEMP "emblem-fullbench-$PID"
$emblemWorldName = 'benchcmp'
$emblemWorldDir = Join-Path $env:LOCALAPPDATA "Emblem ($emblemWorldName)"
New-Item -ItemType Directory -Path $benchRoot -Force | Out-Null

function Get-DirSizeMiB([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return 0.0 }
    $sum = (Get-ChildItem -LiteralPath $Path -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    return [Math]::Round($sum / 1MB, 2)
}

function Copy-DirFresh([string]$Src, [string]$Dst) {
    if (Test-Path -LiteralPath $Dst) {
        Remove-Item -LiteralPath $Dst -Recurse -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $Src) {
        Copy-Item -LiteralPath $Src -Destination $Dst -Recurse -Force
    }
}

function Remove-DirSafe([string]$Path) {
    for ($i = 0; $i -lt 10; $i++) {
        if (-not (Test-Path -LiteralPath $Path)) { return }
        try {
            Remove-Item -LiteralPath $Path -Recurse -Force
            return
        } catch {
            Start-Sleep -Milliseconds 300
        }
    }
}

function Start-TrackedBrowser {
    param(
        [hashtable]$Browser,
        [string]$ProfileDir,
        [string[]]$Urls = @(),
        [switch]$RestoreSession
    )
    $argList = New-Object System.Collections.Generic.List[string]
    $urlArr = @($Urls)
    if ($Browser.Kind -eq 'emblem') {
        $argList.Add('--world')
        $argList.Add($emblemWorldName)
        if ($urlArr.Count -gt 0) {
            $argList.Add('--')
            foreach ($u in $urlArr) { $argList.Add($u) }
        }
    } else {
        $argList.Add("--user-data-dir=$ProfileDir")
        $argList.Add('--no-first-run')
        $argList.Add('--no-default-browser-check')
        $argList.Add('--disable-session-crashed-bubble')
        $argList.Add('--window-size=1280,820')
        if ($RestoreSession) {
            $argList.Add('--restore-last-session')
        }
        foreach ($u in $urlArr) { $argList.Add($u) }
    }

    $job = [BenchWin32]::CreateJobObjectW([IntPtr]::Zero, $null)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Browser.Exe
    $psi.UseShellExecute = $false
    $psi.Arguments = ($argList | ForEach-Object {
        if ($_ -match '\s') { '"' + $_ + '"' } else { $_ }
    }) -join ' '

    $proc = [System.Diagnostics.Process]::Start($psi)
    if ($job -ne [IntPtr]::Zero) {
        $null = [BenchWin32]::AssignProcessToJobObject($job, $proc.Handle)
    }
    return @{ Proc = $proc; Job = $job; RootPid = [uint32]$proc.Id }
}

function Send-ExtraTabs {
    param(
        [hashtable]$Browser,
        [string]$ProfileDir,
        [string[]]$Urls
    )
    $argList = New-Object System.Collections.Generic.List[string]
    if ($Browser.Kind -eq 'emblem') {
        $argList.Add('--world')
        $argList.Add($emblemWorldName)
        $argList.Add('--')
        foreach ($u in $Urls) { $argList.Add($u) }
    } else {
        $argList.Add("--user-data-dir=$ProfileDir")
        $argList.Add('--no-first-run')
        $argList.Add('--no-default-browser-check')
        foreach ($u in $Urls) { $argList.Add($u) }
    }
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Browser.Exe
    $psi.UseShellExecute = $false
    $psi.Arguments = ($argList | ForEach-Object {
        if ($_ -match '\s') { '"' + $_ + '"' } else { $_ }
    }) -join ' '
    $p = [System.Diagnostics.Process]::Start($psi)
    if (-not $p.WaitForExit(10000)) {
        try { $p.Kill() } catch {}
    }
}

function Stop-TrackedBrowser {
    param([hashtable]$Inst)
    $rootPid = $Inst.RootPid
    $job = $Inst.Job
    $proc = $Inst.Proc
    try {
        $pids = [BenchWin32]::GetTreePids($rootPid, $job)
        $null = [BenchWin32]::CloseTreeWindows($pids)
        $deadline = (Get-Date).AddSeconds(8)
        while ((Get-Date) -lt $deadline) {
            if ($proc.HasExited) { break }
            Start-Sleep -Milliseconds 150
        }
        Start-Sleep -Milliseconds 700
    } catch {} finally {
        [BenchWin32]::KillRemaining($rootPid, $job)
        if ($job -ne [IntPtr]::Zero) {
            $null = [BenchWin32]::CloseHandle($job)
        }
        Start-Sleep -Milliseconds 500
    }
}

function Format-MemObj([BenchWin32+MemSnapshot]$m) {
    return [ordered]@{
        processes         = $m.ProcessCount
        root_pws_mib      = [Math]::Round($m.RootPrivateWsBytes / 1MB, 2)
        root_commit_mib   = [Math]::Round($m.RootCommitBytes / 1MB, 2)
        total_pws_mib     = [Math]::Round($m.TotalPrivateWsBytes / 1MB, 2)
        total_commit_mib  = [Math]::Round($m.TotalCommitBytes / 1MB, 2)
        total_ws_mib      = [Math]::Round($m.TotalWorkingSetBytes / 1MB, 2)
    }
}

function Get-Median([double[]]$Values) {
    $sorted = @($Values | Sort-Object)
    return $sorted[[int][Math]::Floor($sorted.Count / 2)]
}

$srv = New-Object BenchHttpServer
$port = $srv.Port
Write-Host "=== Loopback benchmark server listening on http://127.0.0.1:$port ===" -ForegroundColor Cyan

$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
$os = Get-CimInstance Win32_OperatingSystem
$allResults = [ordered]@{
    timestamp = (Get-Date).ToString('o')
    hardware  = [ordered]@{
        cpu       = $cpu.Name.Trim()
        cores     = $cpu.NumberOfCores
        threads   = $cpu.NumberOfLogicalProcessors
        ram_gib   = [Math]::Round($os.TotalVisibleMemorySize / 1MB, 1)
        os        = "$($os.Caption.Trim()) (Build $($os.BuildNumber))"
    }
    shared_webview2_disk_mib = Get-DirSizeMiB 'C:\Program Files (x86)\Microsoft\EdgeWebView\Application'
    firefox_installed        = $false
    browsers                 = [ordered]@{}
}

try {
    foreach ($b in $browsers) {
        $name = $b.Name
        if (-not (Test-Path -LiteralPath $b.Exe)) {
            Write-Host "Skipping missing browser: $name" -ForegroundColor Yellow
            continue
        }
        $ver = (Get-Item -LiteralPath $b.Exe).VersionInfo.ProductVersion
        Write-Host ""
        Write-Host "============================================================" -ForegroundColor Cyan
        Write-Host "  BENCHMARKING: $name ($ver)" -ForegroundColor Cyan
        Write-Host "============================================================" -ForegroundColor Cyan

        $profileDir = if ($b.Kind -eq 'emblem') { $emblemWorldDir } else { Join-Path $benchRoot "profile_$name" }
        $snapshotDir = Join-Path $benchRoot "snap_$name"
        Remove-DirSafe $profileDir
        Remove-DirSafe $snapshotDir

        # --- Warmup: initialize clean profile once (no web pages left in session) ---
        Write-Host "  [0/5] Initializing clean isolated profile..."
        $warmUrls = if ($b.Kind -eq 'emblem') { @() } else { @('about:blank') }
        $wInst = Start-TrackedBrowser -Browser $b -ProfileDir $profileDir -Urls $warmUrls
        Start-Sleep -Seconds 5
        Stop-TrackedBrowser -Inst $wInst
        Copy-DirFresh -Src $profileDir -Dst $snapshotDir
        Start-Sleep -Seconds 1

        # --- Test 1: Disk footprint ---
        $diskMib = Get-DirSizeMiB $b.Dir
        Write-Host "  [1/5] Disk footprint: $diskMib MiB"

        # --- Test 2: Cold Start (3 runs from warmed clean profile snapshot) ---
        Write-Host "  [2/5] Cold Start ($ColdRuns runs)..."
        $coldWinMs = @()
        $coldPaintMs = @()
        for ($r = 1; $r -le $ColdRuns; $r++) {
            Copy-DirFresh -Src $snapshotDir -Dst $profileDir
            $srv.ClearBeacons()
            $key = "cold_${name}_${r}"
            $url = "http://127.0.0.1:$port/cold?key=$key"
            $t0 = $srv.Clock.ElapsedMilliseconds
            $inst = Start-TrackedBrowser -Browser $b -ProfileDir $profileDir -Urls @($url)
            $winFoundMs = -1
            $paintFoundMs = -1
            $deadline = $t0 + 25000
            while ($srv.Clock.ElapsedMilliseconds -lt $deadline) {
                if ($winFoundMs -lt 0) {
                    $pids = [BenchWin32]::GetTreePids($inst.RootPid, $inst.Job)
                    if ([BenchWin32]::HasVisibleWindow($pids)) {
                        $winFoundMs = $srv.Clock.ElapsedMilliseconds - $t0
                    }
                }
                if ($paintFoundMs -lt 0) {
                    $bms = [long]0
                    if ($srv.BeaconsMs.TryGetValue($key, [ref]$bms)) {
                        $paintFoundMs = $bms - $t0
                    }
                }
                if ($winFoundMs -ge 0 -and $paintFoundMs -ge 0) { break }
                Start-Sleep -Milliseconds 10
            }
            Stop-TrackedBrowser -Inst $inst
            Write-Host "        run ${r}: window=${winFoundMs} ms | first_paint=${paintFoundMs} ms"
            if ($winFoundMs -ge 0) { $coldWinMs += [double]$winFoundMs }
            if ($paintFoundMs -ge 0) { $coldPaintMs += [double]$paintFoundMs }
            Start-Sleep -Seconds 1
        }
        $coldWinMed = if (@($coldWinMs).Count -gt 0) { Get-Median $coldWinMs } else { -1 }
        $coldPaintMed = if (@($coldPaintMs).Count -gt 0) { Get-Median $coldPaintMs } else { -1 }

        # --- Test 3: Single-Tab Baseline Memory & Idle CPU ---
        Write-Host "  [3/5] 1-Tab Baseline RAM & ${IdleSeconds}s Idle CPU..."
        Copy-DirFresh -Src $snapshotDir -Dst $profileDir
        $inst1 = Start-TrackedBrowser -Browser $b -ProfileDir $profileDir -Urls @("http://127.0.0.1:$port/article")
        Start-Sleep -Seconds 6
        $mem1Before = [BenchWin32]::SampleMemory($inst1.RootPid, $inst1.Job)
        $cpuStart = [BenchWin32]::SampleCpu100ns($inst1.RootPid, $inst1.Job)
        $wallStart = $srv.Clock.ElapsedMilliseconds
        Start-Sleep -Seconds $IdleSeconds
        $wallEnd = $srv.Clock.ElapsedMilliseconds
        $cpuEnd = [BenchWin32]::SampleCpu100ns($inst1.RootPid, $inst1.Job)
        $mem1After = [BenchWin32]::SampleMemory($inst1.RootPid, $inst1.Job)
        Stop-TrackedBrowser -Inst $inst1

        $wall100ns = [double]($wallEnd - $wallStart) * 10000.0
        $totalCpuDelta = [double]0
        $rootCpuDelta = [double]0
        foreach ($kv in $cpuEnd.GetEnumerator()) {
            $prev = [uint64]0
            $had = $cpuStart.TryGetValue($kv.Key, [ref]$prev)
            $delta = if ($had -and $kv.Value -ge $prev) { [double]($kv.Value - $prev) } else { [double]$kv.Value }
            $totalCpuDelta += $delta
            if ($kv.Key -eq $inst1.RootPid) { $rootCpuDelta = $delta }
        }
        $idleTotalPct = [Math]::Round(($totalCpuDelta / $wall100ns) * 100.0, 3)
        $idleRootPct = [Math]::Round(($rootCpuDelta / $wall100ns) * 100.0, 3)
        $idleHelpersPct = [Math]::Round([Math]::Max(0.0, $idleTotalPct - $idleRootPct), 3)
        $m1 = Format-MemObj $mem1After
        Write-Host ("        1-tab: {0} procs | root={1} MiB | total={2} MiB PWS ({3} MiB commit) | idle CPU: {4}% total ({5}% root / {6}% helpers)" -f $m1.processes, $m1.root_pws_mib, $m1.total_pws_mib, $m1.total_commit_mib, $idleTotalPct, $idleRootPct, $idleHelpersPct)

        # --- Test 4: Multi-Tab Stress (10 -> 25 -> 50 Heavy Tabs) + 50-Tab Session Restore ---
        Write-Host "  [4/5] Multi-Tab Stress Test (10 -> 25 -> 50 heavy tabs + 50-tab restore)..."
        Copy-DirFresh -Src $snapshotDir -Dst $profileDir
        $srv.ClearLog()
        $srv.ClearBeacons()

        # Batch 1: 1..10
        $urls10 = @(1..10 | ForEach-Object { "http://127.0.0.1:$port/heavy?tab=$_" })
        $instM = Start-TrackedBrowser -Browser $b -ProfileDir $profileDir -Urls $urls10
        Start-Sleep -Seconds 7
        $m10 = Format-MemObj ([BenchWin32]::SampleMemory($instM.RootPid, $instM.Job))
        Write-Host ("        10 tabs : {0} procs | root={1} MiB | total={2} MiB PWS ({3} MiB commit)" -f $m10.processes, $m10.root_pws_mib, $m10.total_pws_mib, $m10.total_commit_mib)

        # Batches 2-3: 11..20, 21..25 -> 25 tabs
        Send-ExtraTabs -Browser $b -ProfileDir $profileDir -Urls @(11..20 | ForEach-Object { "http://127.0.0.1:$port/heavy?tab=$_" })
        Start-Sleep -Seconds 3
        Send-ExtraTabs -Browser $b -ProfileDir $profileDir -Urls @(21..25 | ForEach-Object { "http://127.0.0.1:$port/heavy?tab=$_" })
        Start-Sleep -Seconds 6
        $m25 = Format-MemObj ([BenchWin32]::SampleMemory($instM.RootPid, $instM.Job))
        Write-Host ("        25 tabs : {0} procs | root={1} MiB | total={2} MiB PWS ({3} MiB commit)" -f $m25.processes, $m25.root_pws_mib, $m25.total_pws_mib, $m25.total_commit_mib)

        # Batches 4-6: 26..35, 36..45, 46..50 -> 50 tabs
        Send-ExtraTabs -Browser $b -ProfileDir $profileDir -Urls @(26..35 | ForEach-Object { "http://127.0.0.1:$port/heavy?tab=$_" })
        Start-Sleep -Seconds 3
        Send-ExtraTabs -Browser $b -ProfileDir $profileDir -Urls @(36..45 | ForEach-Object { "http://127.0.0.1:$port/heavy?tab=$_" })
        Start-Sleep -Seconds 3
        Send-ExtraTabs -Browser $b -ProfileDir $profileDir -Urls @(46..50 | ForEach-Object { "http://127.0.0.1:$port/heavy?tab=$_" })
        Start-Sleep -Seconds 8
        $m50 = Format-MemObj ([BenchWin32]::SampleMemory($instM.RootPid, $instM.Job))
        Write-Host ("        50 tabs : {0} procs | root={1} MiB | total={2} MiB PWS ({3} MiB commit)" -f $m50.processes, $m50.root_pws_mib, $m50.total_pws_mib, $m50.total_commit_mib)

        # Clean close to persist 50-tab session (wait extra 2s for Emblem debounce flush before WM_CLOSE)
        Start-Sleep -Seconds 2
        Stop-TrackedBrowser -Inst $instM
        Start-Sleep -Seconds 1

        # 50-Tab Session Restore!
        $srv.ClearLog()
        $srv.ClearBeacons()
        $tRes0 = $srv.Clock.ElapsedMilliseconds
        $instR = Start-TrackedBrowser -Browser $b -ProfileDir $profileDir -Urls @() -RestoreSession
        $resWinMs = -1
        $resDeadline = $tRes0 + 15000
        while ($srv.Clock.ElapsedMilliseconds -lt $resDeadline) {
            if ($resWinMs -lt 0) {
                $pids = [BenchWin32]::GetTreePids($instR.RootPid, $instR.Job)
                if ([BenchWin32]::HasVisibleWindow($pids)) {
                    $resWinMs = $srv.Clock.ElapsedMilliseconds - $tRes0
                    break
                }
            }
            Start-Sleep -Milliseconds 15
        }
        Start-Sleep -Seconds 8
        $mRestore = Format-MemObj ([BenchWin32]::SampleMemory($instR.RootPid, $instR.Job))
        $restoreHeavyHits = @($srv.RequestLog.ToArray() | Where-Object { $_ -like '/heavy*' }).Count
        Stop-TrackedBrowser -Inst $instR
        Write-Host ("        50-tab restore: window={0} ms | tabs_woken={1} | {2} procs | root={3} MiB | total={4} MiB PWS ({5} MiB commit)" -f $resWinMs, $restoreHeavyHits, $mRestore.processes, $mRestore.root_pws_mib, $mRestore.total_pws_mib, $mRestore.total_commit_mib)

        # --- Test 5: Engine Compute, DOM, Layout, Crypto, Canvas 2D & 128 MiB Memory Spike Stress ---
        Write-Host "  [5/5] Deterministic Web Engine & Graphics Stress Suite..."
        Copy-DirFresh -Src $snapshotDir -Dst $profileDir
        $rKey = "eng_$name"
        $removedVal = ''
        $null = $srv.Reports.TryRemove($rKey, [ref]$removedVal)
        $instE = Start-TrackedBrowser -Browser $b -ProfileDir $profileDir -Urls @("http://127.0.0.1:$port/engine-bench?key=$rKey")
        $reportJson = $null
        $eDeadline = (Get-Date).AddSeconds(60)
        while ((Get-Date) -lt $eDeadline) {
            $tmp = ''
            if ($srv.Reports.TryGetValue($rKey, [ref]$tmp)) {
                $reportJson = $tmp
                break
            }
            Start-Sleep -Milliseconds 200
        }
        $peakAfterBench = Format-MemObj ([BenchWin32]::SampleMemory($instE.RootPid, $instE.Job))
        Stop-TrackedBrowser -Inst $instE
        $engineObj = if ($reportJson) { $reportJson | ConvertFrom-Json } else { $null }
        if ($engineObj) {
            Write-Host ("        DOM={0}ms | JS={1}ms | Crypto+Math={2}ms | MemSpike128M={3}ms | Canvas={4}fps (render={5}ms, p95={6}ms)" -f $engineObj.dom_ms, $engineObj.js_ms, $engineObj.crypto_math_ms, $engineObj.mem_spike_ms, $engineObj.canvas_fps, $engineObj.canvas_render_ms, $engineObj.canvas_p95_ms)
        } else {
            Write-Host "        WARNING: Engine benchmark timed out!" -ForegroundColor Red
        }

        $allResults.browsers[$name] = [ordered]@{
            version        = $ver
            disk_mib       = $diskMib
            cold_start     = [ordered]@{
                window_ms_runs   = $coldWinMs
                window_ms_median = $coldWinMed
                paint_ms_runs    = $coldPaintMs
                paint_ms_median  = $coldPaintMed
            }
            single_tab     = [ordered]@{
                memory            = $m1
                idle_cpu_total    = $idleTotalPct
                idle_cpu_root     = $idleRootPct
                idle_cpu_helpers  = $idleHelpersPct
            }
            stress_tabs    = [ordered]@{
                tabs_10 = $m10
                tabs_25 = $m25
                tabs_50 = $m50
            }
            restore_50_tabs = [ordered]@{
                window_ms  = $resWinMs
                tabs_woken = $restoreHeavyHits
                memory     = $mRestore
            }
            engine_stress  = $engineObj
            post_engine_mem = $peakAfterBench
        }

        Remove-DirSafe $profileDir
        Remove-DirSafe $snapshotDir
    }

    $jsonText = $allResults | ConvertTo-Json -Depth 10
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($OutJson, $jsonText, $utf8NoBom)
    Write-Host ""
    Write-Host "=== ALL BENCHMARKS COMPLETE! Saved JSON to: $OutJson ===" -ForegroundColor Green
} finally {
    $srv.Dispose()
    Remove-DirSafe $emblemWorldDir
    Remove-DirSafe $benchRoot
}
