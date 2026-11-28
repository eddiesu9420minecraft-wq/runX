"""Measure runX benchmarks on this Windows PC, Linux (WSL) and macOS (over SSH).

usage: python bench.py <runxc.exe> <out.json> [--mac user@host --mac-key KEY --mac-dir DIR]

For every benchmark: build time (median of 5 end-to-end `runxc` builds, including
the linker), executable size, run time (median of 10 runs after a warm-up) and peak
memory. Release = `-O 2`; debug = `-g` (opt-level 0, every local in memory, PDB /
DWARF). C reference: MSVC `cl /O2` (Windows only). Nothing here is estimated: a
number that could not be measured is left out.
"""
import json, os, shutil, statistics, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
RUNXC = sys.argv[1]
OUT = sys.argv[2]
args = sys.argv[3:]
mac = args[args.index("--mac") + 1] if "--mac" in args else None
mac_key = args[args.index("--mac-key") + 1] if "--mac-key" in args else None
mac_dir = args[args.index("--mac-dir") + 1] if "--mac-dir" in args else None
WORK = os.path.join(os.environ.get("TEMP", "/tmp"), "runx-bench-v02")
shutil.rmtree(WORK, ignore_errors=True)
os.makedirs(WORK)

BENCHES = {
    "empty": ("empty.rux", HERE),
    "fib": ("fib.rux", HERE),
    "sort": ("sort.rux", HERE),
    "strings": ("strings.rux", HERE),
    "multifile": ("main.rux", os.path.join(HERE, "multifile")),
}

def timed(cmd, cwd):
    t = time.perf_counter()
    r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    if r.returncode != 0:
        raise SystemExit(f"failed: {cmd}\n{r.stdout}\n{r.stderr}")
    return time.perf_counter() - t

def build(name, flags, target=None, emit=None, suffix=".exe"):
    src, cwd = BENCHES[name]
    out = os.path.join(WORK, f"{name}{'-' + '-'.join(f.strip('-') for f in flags) if flags else ''}{('-' + target) if target else ''}{suffix}")
    cmd = [RUNXC, src, "-o", out, "--quiet"] + flags
    if target:
        cmd += ["--target", target]
    if emit:
        cmd += ["--emit", emit]
    times = [timed(cmd, cwd) for _ in range(5)]
    return out, round(statistics.median(times) * 1000, 1)

result = {"host": {}, "linux": {}, "macos": {}, "compile_ms": {}, "runxc": RUNXC}
exes = {}
for name in BENCHES:
    for label, flags in [("release", ["-O", "2"]), ("debug", ["-g"])]:
        exe, ms = build(name, flags)
        exes[f"{name}/{label}"] = exe
        result["compile_ms"][f"{name}/{label}"] = ms

# C reference with MSVC (no vcvars: explicit include-free sources and library paths).
cl = None
try:
    sys.path.insert(0, HERE)
    vs = r"C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC"
    ver = sorted(os.listdir(vs))[-1]
    cl = os.path.join(vs, ver, "bin", "Hostx64", "x64", "cl.exe")
    kits = r"C:\Program Files (x86)\Windows Kits\10\Lib"
    kver = sorted(os.listdir(kits))[-1]
    libpaths = [os.path.join(vs, ver, "lib", "x64"), os.path.join(kits, kver, "ucrt", "x64"), os.path.join(kits, kver, "um", "x64")]
    for name in ["empty", "fib", "sort"]:
        exe = os.path.join(WORK, f"{name}-c.exe")
        cmd = [cl, "/nologo", "/O2", os.path.join(HERE, f"{name}.c"), f"/Fe{exe}", f"/Fo{os.path.join(WORK, name + '.obj')}", "/link"] + [f"/LIBPATH:{p}" for p in libpaths]
        result["compile_ms"][f"{name}/c-msvc-O2"] = round(statistics.median([timed(cmd, WORK) for _ in range(5)]) * 1000, 1)
        exes[f"{name}/c-msvc-O2"] = exe
except Exception as e:  # noqa: BLE001 - report, never invent
    result["c_error"] = str(e)

r = subprocess.run([sys.executable, os.path.join(HERE, "run_bench.py"), "10"] + [f"{k}={v}" for k, v in exes.items()], capture_output=True, text=True)
result["host"] = json.loads(r.stdout)

# Linux: ELF executables built here, run in WSL.
try:
    elfs = {}
    for name in BENCHES:
        exe, ms = build(name, ["-O", "2"], target="x86_64-linux", suffix=".elf")
        elfs[f"{name}/release"] = exe
        result["compile_ms"][f"{name}/release-x86_64-linux"] = ms
    to_wsl = lambda p: "/mnt/" + p[0].lower() + p[2:].replace("\\", "/")
    r = subprocess.run(["wsl", "-d", "Ubuntu", "--", "python3", to_wsl(os.path.join(HERE, "run_bench.py")), "10"] + [f"{k}={to_wsl(v)}" for k, v in elfs.items()], capture_output=True, text=True)
    result["linux"] = json.loads(r.stdout) if r.returncode == 0 else {"error": r.stderr[-500:]}
    result["linux_system"] = subprocess.run(["wsl", "-d", "Ubuntu", "--", "uname", "-srm"], capture_output=True, text=True).stdout.strip()
except Exception as e:  # noqa: BLE001
    result["linux"] = {"error": str(e)}

# macOS: arm64 object files built here, linked with cc and run on the Mac.
if mac:
    ssh = [r"C:\Windows\System32\OpenSSH\ssh.exe", "-i", mac_key, "-o", "BatchMode=yes", mac]
    try:
        names = []
        for name in BENCHES:
            obj, ms = build(name, ["-O", "2"], target="aarch64-macos", emit="obj", suffix=".o")
            result["compile_ms"][f"{name}/release-aarch64-macos-obj"] = ms
            with open(obj, "rb") as f:
                subprocess.run(ssh + [f"cat > '{mac_dir}/{name}.o'"], input=f.read(), check=True)
            names.append(name)
        with open(os.path.join(HERE, "run_bench.py"), "rb") as f:
            subprocess.run(ssh + [f"cat > '{mac_dir}/run_bench.py'"], input=f.read(), check=True)
        link = " && ".join(f"cc -arch arm64 -o '{mac_dir}/{n}' '{mac_dir}/{n}.o'" for n in names)
        runs = " ".join(f"'{n}/release={mac_dir}/{n}'" for n in names)
        r = subprocess.run(ssh + [f"{link} && python3 '{mac_dir}/run_bench.py' 10 {runs}"], capture_output=True, text=True)
        result["macos"] = json.loads(r.stdout) if r.returncode == 0 else {"error": r.stderr[-500:]}
        result["macos_system"] = subprocess.run(ssh + ["sw_vers -productVersion; sysctl -n machdep.cpu.brand_string"], capture_output=True, text=True).stdout.strip().replace("\n", ", ")
    except Exception as e:  # noqa: BLE001
        result["macos"] = {"error": str(e)}

result["windows_system"] = subprocess.run(["powershell", "-NoProfile", "-Command", "(Get-CimInstance Win32_Processor).Name; [Environment]::OSVersion.VersionString"], capture_output=True, text=True).stdout.strip().replace("\r\n", ", ").replace("\n", ", ")
with open(OUT, "w", encoding="utf-8") as f:
    json.dump(result, f, indent=2)
print(json.dumps(result, indent=2))
