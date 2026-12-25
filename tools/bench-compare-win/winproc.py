"""What the memory benchmark asks Windows: a launch in its own Job Object, and the counters of every process in it."""
import ctypes as C
import ctypes.wintypes as W
import re
import subprocess
import time

k32 = C.WinDLL("kernel32", use_last_error=True)
psapi = C.WinDLL("psapi", use_last_error=True)
u32 = C.WinDLL("user32", use_last_error=True)
ntdll = C.WinDLL("ntdll")
for f in (k32.CreateJobObjectW, k32.OpenProcess, k32.CreateToolhelp32Snapshot, u32.OpenInputDesktop):
    f.restype = C.c_void_p
u32.SetProcessDpiAwarenessContext(C.c_void_p(-4))
MIB = 2**20


class Startup(C.Structure):
    _fields_ = [("cb", W.DWORD), ("a", W.LPWSTR), ("b", W.LPWSTR), ("c", W.LPWSTR), ("n", W.DWORD * 8), ("show", W.WORD),
                ("cb2", W.WORD), ("d", C.c_void_p), ("i", W.HANDLE), ("o", W.HANDLE), ("e", W.HANDLE)]


class Started(C.Structure):
    _fields_ = [("process", W.HANDLE), ("thread", W.HANDLE), ("pid", W.DWORD), ("tid", W.DWORD)]


class Memory(C.Structure):  # PROCESS_MEMORY_COUNTERS_EX2
    _fields_ = [("cb", W.DWORD), ("faults", W.DWORD)] + [(n, C.c_size_t) for n in (
        "peak_ws", "ws", "qpp", "qp", "qpnp", "qnp", "pagefile", "peak_pagefile", "private_usage", "private_ws", "shared")]


class Entry(C.Structure):  # PROCESSENTRY32W
    _fields_ = [("size", W.DWORD), ("usage", W.DWORD), ("pid", W.DWORD), ("heap", C.c_size_t), ("module", W.DWORD),
                ("threads", W.DWORD), ("parent", W.DWORD), ("pri", W.LONG), ("flags", W.DWORD), ("name", W.WCHAR * 260)]


class Text(C.Structure):  # UNICODE_STRING
    _fields_ = [("len", W.USHORT), ("max", W.USHORT), ("buf", C.c_void_p)]


class Free(C.Structure):  # MEMORYSTATUSEX
    _fields_ = [("cb", W.DWORD), ("load", W.DWORD)] + [(n, C.c_ulonglong) for n in "total avail a b c d e".split()]


def command_line(pid):
    h = k32.OpenProcess(0x1000, False, pid)
    if not h:
        return ""
    buf, need = C.create_string_buffer(65536), W.ULONG()
    bad = ntdll.NtQueryInformationProcess(C.c_void_p(h), 60, buf, len(buf), C.byref(need))
    k32.CloseHandle(C.c_void_p(h))
    if bad:
        return ""
    s = Text.from_buffer(buf)
    return C.wstring_at(s.buf, s.len // 2) if s.buf else ""


def processes():
    """{pid: name} of every process."""
    snap, e, out = C.c_void_p(k32.CreateToolhelp32Snapshot(2, 0)), Entry(), {}
    e.size = C.sizeof(Entry)
    more = k32.Process32FirstW(snap, C.byref(e))
    while more:
        out[e.pid] = e.name
        more = k32.Process32NextW(snap, C.byref(e))
    k32.CloseHandle(snap)
    return out


def cpu_seconds(pid):
    h = k32.OpenProcess(0x1000, False, pid)
    if not h:
        return None
    t = [C.c_ulonglong() for _ in range(4)]
    ok = k32.GetProcessTimes(C.c_void_p(h), *[C.byref(x) for x in t])
    k32.CloseHandle(C.c_void_p(h))
    return (t[2].value + t[3].value) / 1e7 if ok else None


def memory_of(pid):
    """(private working set, private commit) in MiB, or None when the process is gone."""
    h = k32.OpenProcess(0x1000, False, pid)
    if not h:
        return None
    m = Memory()
    m.cb = C.sizeof(Memory)
    ok = psapi.GetProcessMemoryInfo(C.c_void_p(h), C.byref(m), m.cb)
    k32.CloseHandle(C.c_void_p(h))
    return (m.private_ws / MIB, m.private_usage / MIB) if ok else None


def machine_times():
    """(busy, all) CPU seconds of the machine, summed over its logical processors."""
    idle, kernel, user = C.c_ulonglong(), C.c_ulonglong(), C.c_ulonglong()
    k32.GetSystemTimes(C.byref(idle), C.byref(kernel), C.byref(user))
    total = kernel.value + user.value  # The kernel time holds the idle time.
    return (total - idle.value) / 1e7, total / 1e7


def free_mib():
    m = Free()
    m.cb = C.sizeof(Free)
    k32.GlobalMemoryStatusEx(C.byref(m))
    return round(m.avail / MIB)


def desktop_open():
    """False when the screen is locked or a system prompt is up: pages are not drawn then."""
    d = u32.OpenInputDesktop(0, False, 0x0100)
    if d:
        u32.CloseDesktop(C.c_void_p(d))
    return bool(d)


def idle_seconds():
    info = (W.DWORD * 2)(8, 0)
    u32.GetLastInputInfo(info)
    return ((k32.GetTickCount() - info[1]) & 0xFFFFFFFF) / 1000


def keep_display_on():
    k32.SetThreadExecutionState(0x80000003)


class Job:
    """One launch: every process it starts is in the job, so none is missed and none is counted twice."""

    def __init__(self, command):
        self.job, si, pi = C.c_void_p(k32.CreateJobObjectW(None, None)), Startup(), Started()
        si.cb = C.sizeof(Startup)
        line = C.create_unicode_buffer(subprocess.list2cmdline(command))
        # Suspended, so it is in the job before it can start anything.
        if not k32.CreateProcessW(None, line, None, None, False, 4, None, None, C.byref(si), C.byref(pi)):
            raise C.WinError(C.get_last_error())
        if not k32.AssignProcessToJobObject(self.job, C.c_void_p(pi.process)):
            raise C.WinError(C.get_last_error())
        k32.ResumeThread(C.c_void_p(pi.thread))
        self.pid, self.types = pi.pid, {}

    def pids(self):
        b = (C.c_size_t * 2049)()
        k32.QueryInformationJobObject(self.job, 3, b, C.sizeof(b), None)
        return [b[1 + i] for i in range(b[0] >> 32)]

    def cpu(self):
        """CPU seconds of the whole job, the processes that ended included."""
        b = (C.c_ulonglong * 6)()
        k32.QueryInformationJobObject(self.job, 1, b, C.sizeof(b), None)
        return (b[0] + b[1]) / 1e7

    def type_of(self, pid):
        if pid not in self.types:
            line = command_line(pid)
            m = re.search(r"--type=([\w-]+)", line)
            t = m.group(1) if m else "browser"
            self.types[pid] = "app" if pid == self.pid and "msedge" not in line.lower() else t
        return self.types[pid]

    def memory(self):
        """{type: [processes, private working set, private commit]} in MiB, each process once."""
        out = {}
        for pid in self.pids():
            m = memory_of(pid)
            if m:
                row = out.setdefault(self.type_of(pid), [0, 0.0, 0.0])
                row[0] += 1
                row[1] += m[0]
                row[2] += m[1]
        return out

    def window(self):
        """The largest visible window of the launch."""
        pids, best = set(self.pids()), [0, None]

        @C.WINFUNCTYPE(W.BOOL, C.c_void_p, C.c_void_p)
        def look(h, _):
            pid, r = W.DWORD(), W.RECT()
            u32.GetWindowThreadProcessId(C.c_void_p(h), C.byref(pid))
            if pid.value in pids and u32.IsWindowVisible(C.c_void_p(h)):
                u32.GetWindowRect(C.c_void_p(h), C.byref(r))
                area = (r.right - r.left) * (r.bottom - r.top)
                if area > best[0]:
                    best[:] = [area, h]
            return True

        u32.EnumWindows(look, None)
        return best[1]

    def place(self, dw=0, dh=0):
        """Puts the window at the top left, over the others (a covered page stops drawing), `dw`x`dh` larger."""
        h, r = C.c_void_p(self.window()), W.RECT()
        u32.GetWindowRect(h, C.byref(r))
        u32.SetWindowPos(h, C.c_void_p(-1), 40, 40, r.right - r.left + dw, r.bottom - r.top + dh, 0)

    def close(self):
        """Asks the window to close, as a click on its X does. The seconds it took to end, or None when it had to be killed."""
        t = time.perf_counter()
        h = self.window()
        if h:
            u32.PostMessageW(C.c_void_p(h), 0x0010, None, None)
        while time.perf_counter() - t < 20:
            if not self.pids():
                return round(time.perf_counter() - t, 1)
            time.sleep(0.1)
        k32.TerminateJobObject(self.job, 0)
        return None
