"""Run benchmark executables and report run time and peak memory, as JSON.

usage: python3 run_bench.py <runs> <name>=<executable> ...

Peak memory: Windows `PeakWorkingSetSize` (GetProcessMemoryInfo on the exited
process); Linux / macOS `ru_maxrss` of the child (each run is measured in its own
fresh Python process so the maximum is per run). Times are wall-clock.
"""
import json, os, statistics, subprocess, sys, time

def one_run(exe):
    if os.name == "nt":
        import ctypes
        from ctypes import wintypes as w

        class PMC(ctypes.Structure):
            _fields_ = [("cb", w.DWORD), ("PageFaultCount", w.DWORD),
                        ("PeakWorkingSetSize", ctypes.c_size_t), ("WorkingSetSize", ctypes.c_size_t),
                        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t), ("QuotaPagedPoolUsage", ctypes.c_size_t),
                        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t), ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                        ("PagefileUsage", ctypes.c_size_t), ("PeakPagefileUsage", ctypes.c_size_t)]
        psapi = ctypes.WinDLL("psapi")
        t = time.perf_counter()
        p = subprocess.Popen([exe], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                             creationflags=0x08000000)  # CREATE_NO_WINDOW
        p.wait()
        el = time.perf_counter() - t
        pmc = PMC()
        pmc.cb = ctypes.sizeof(PMC)
        psapi.GetProcessMemoryInfo(int(p._handle), ctypes.byref(pmc), pmc.cb)
        return el, pmc.PeakWorkingSetSize, p.returncode
    # POSIX: the system `time` tool reports the child's maximum resident set size
    # (GNU time `%M` in KiB on Linux, BSD `time -l` in bytes on macOS). It includes
    # the few hundred KiB the tool's own fork touches before `exec`; the `empty`
    # benchmark shows that baseline.
    if os.path.exists("/usr/bin/time"):
        mac = sys.platform == "darwin"
        cmd = ["/usr/bin/time", "-l", exe] if mac else ["/usr/bin/time", "-f", "%M", exe]
        t = time.perf_counter()
        r = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
        el = time.perf_counter() - t
        if mac:
            rss = next(int(l.split()[0]) for l in r.stderr.splitlines() if "maximum resident set size" in l)
        else:
            rss = int(r.stderr.strip().splitlines()[-1]) * 1024
        return el, rss, r.returncode
    # Fallback: ru_maxrss of a child (overstates: includes the forked Python).
    code = ("import resource,subprocess,sys,time;t=time.perf_counter();"
            "r=subprocess.run([sys.argv[1]],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL);"
            "e=time.perf_counter()-t;m=resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss;"
            "print(e,m,r.returncode)")
    out = subprocess.run([sys.executable, "-c", code, exe], capture_output=True, text=True).stdout.split()
    el, rss, rc = float(out[0]), int(out[1]), int(out[2])
    rss = rss if sys.platform == "darwin" else rss * 1024  # Linux reports KiB
    return el, rss, rc

def main():
    runs = int(sys.argv[1])
    result = {}
    for arg in sys.argv[2:]:
        name, exe = arg.split("=", 1)
        one_run(exe)  # warm-up (page cache, antivirus scan)
        samples = [one_run(exe) for _ in range(runs)]
        if any(s[2] != 0 for s in samples):
            result[name] = {"error": f"exit codes {[s[2] for s in samples]}"}
            continue
        times = [s[0] for s in samples]
        result[name] = {
            "runs": runs,
            "median_ms": round(statistics.median(times) * 1000, 2),
            "min_ms": round(min(times) * 1000, 2),
            "peak_memory_bytes": max(s[1] for s in samples),
            "size_bytes": os.path.getsize(exe),
        }
    print(json.dumps(result))

main()
