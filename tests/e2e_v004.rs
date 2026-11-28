//! v0.2 language features end to end: `const`, multi-file modules.
//! Every test compiles with the real runxc and runs the native executable.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const RUNXC: &str = env!("CARGO_BIN_EXE_runxc");

fn dir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("e2e_v004")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn runxc(dir: &Path, args: &[&str]) -> Output {
    Command::new(RUNXC)
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

fn exe(dir: &Path, stem: &str) -> PathBuf {
    dir.join(format!("{stem}{}", if cfg!(windows) { ".exe" } else { "" }))
}

/// Build `main.rux` in `d` and run it; returns stdout.
fn build_run(d: &Path) -> String {
    let o = runxc(d, &["main.rux", "--quiet"]);
    assert!(
        o.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    let r = Command::new(exe(d, "main")).output().unwrap();
    assert!(r.status.success(), "{r:?}");
    String::from_utf8_lossy(&r.stdout).replace("\r\n", "\n")
}

fn errors(d: &Path, file: &str) -> Vec<(String, String)> {
    let o = runxc(d, &["check", file, "--message-format", "json"]);
    let j: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    j["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["code"].as_str().unwrap().to_string(),
                Path::new(d["file"].as_str().unwrap())
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_string(),
            )
        })
        .collect()
}

fn write(d: &Path, rel: &str, text: &str) {
    let p = d.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[test]
fn constants_fold_and_are_read_only() {
    let d = dir("const");
    write(
        &d,
        "main.rux",
        "--init using io\n--init using string\nconst int MINUTE = 60\nconst int HOUR = MINUTE * 60\nconst string NAME = \"runX\"\nconst bool BIG = HOUR > 3000\nint seen = HOUR + 1\n\narea(int w) -> int {\n    const int H = 3\n    return w * H\n}\n\n--main\n    io.print(HOUR)\n    io.print(NAME)\n    io.print(BIG)\n    io.print(seen)\n    io.print(area(5))\n    int MINUTE = 1\n    MINUTE += 1\n    io.print(MINUTE)\n--end\n",
    );
    assert_eq!(build_run(&d), "3600\nrunX\ntrue\n3601\n15\n2\n");
    // Constants take no data storage: the IR only has the global `seen`.
    let ir = runxc(&d, &["main.rux", "--emit", "ir"]);
    let ir = String::from_utf8_lossy(&ir.stdout);
    assert_eq!(
        ir.lines().filter(|l| l.starts_with("global.")).count(),
        1,
        "{ir}"
    );
    write(
        &d,
        "bad.rux",
        "const int A = 1\nconst int A = 2\nf() -> int {\n    return 1\n}\nconst int B = f()\nconst int C = 1 / 0\n--main\n    A = 3\n    const int x = 1\n    x += 1\n--end\n",
    );
    let codes: Vec<String> = errors(&d, "bad.rux").into_iter().map(|e| e.0).collect();
    assert_eq!(codes, ["E0228", "E0226", "E0227", "E0230", "E0230"]);
}

#[test]
fn modules_across_files() {
    let d = dir("modules");
    write(
        &d,
        "main.rux",
        "--init using io\n--init using \"util.rux\"\n--init using \"lib/geometry.rux\"\n\nconst int TWICE = util.SCALE * 2\n\n--main\n    io.print(util.add(2, 3))\n    io.print(util.SCALE)\n    io.print(TWICE)\n    io.print(util.count)\n    io.print(geometry.area(3, 4))\n    io.print(util.add(geometry.area(1, 1), 0))\n--end\n",
    );
    write(
        &d,
        "util.rux",
        "--init using \"lib/geometry.rux\"\n\nconst int SCALE = 10\nint count = SCALE + 5\n\nadd(int a, int b) -> int {\n    return helper(a) + b\n}\n\nhelper(int x) -> int {\n    return x\n}\n",
    );
    write(
        &d,
        "lib/geometry.rux",
        "area(int w, int h) -> int {\n    return w * h\n}\n",
    );
    assert_eq!(build_run(&d), "5\n10\n20\n15\n12\n1\n");
    // A function with the same name in two modules does not clash.
    write(&d, "a.rux", "f() -> int {\n    return 1\n}\n");
    write(&d, "b.rux", "f() -> int {\n    return 2\n}\n");
    write(
        &d,
        "main.rux",
        "--init using io\n--init using \"a.rux\"\n--init using \"b.rux\"\nf() -> int {\n    return 3\n}\n--main\n    io.print(a.f() * 100 + b.f() * 10 + f())\n--end\n",
    );
    assert_eq!(build_run(&d), "123\n");
}

#[test]
fn module_errors_name_their_files() {
    let d = dir("module-errors");
    write(&d, "runs.rux", "--main\n    int x = 1\n--end\n");
    write(
        &d,
        "typo.rux",
        "add(int a) -> int {\n    return a + true\n}\n",
    );
    write(&d, "io.rux", "f() {\n}\n");
    write(
        &d,
        "main1.rux",
        "--init using \"missing.rux\"\n--init using \"runs.rux\"\n--init using \"io.rux\"\n--main\n--end\n",
    );
    let e = errors(&d, "main1.rux");
    assert!(e.contains(&("E0232".into(), "main1.rux".into())), "{e:?}");
    assert!(e.contains(&("E0231".into(), "runs.rux".into())), "{e:?}");
    assert!(e.contains(&("E0234".into(), "main1.rux".into())), "{e:?}");
    // A type error inside a module is reported in the module's file.
    write(
        &d,
        "main2.rux",
        "--init using \"typo.rux\"\n--main\n    int y = typo.add(1)\n--end\n",
    );
    assert_eq!(
        errors(&d, "main2.rux"),
        [("E0211".into(), "typo.rux".into())]
    );
    // Unknown members and functions of a module.
    write(&d, "ok.rux", "const int A = 1\n");
    write(
        &d,
        "main3.rux",
        "--init using \"ok.rux\"\n--main\n    int y = ok.B\n    int z = ok.g()\n    int w = nothing.x\n--end\n",
    );
    let codes: Vec<String> = errors(&d, "main3.rux").into_iter().map(|e| e.0).collect();
    assert_eq!(codes, ["E0215", "E0221", "E0215"]);
}

#[test]
fn module_cycles_load_each_file_once() {
    let d = dir("cycle");
    write(
        &d,
        "even.rux",
        "--init using \"odd.rux\"\nis_even(int n) -> bool {\n    if n == 0 {\n        return true\n    }\n    return odd.is_odd(n - 1)\n}\n",
    );
    write(
        &d,
        "odd.rux",
        "--init using \"even.rux\"\nis_odd(int n) -> bool {\n    if n == 0 {\n        return false\n    }\n    return even.is_even(n - 1)\n}\n",
    );
    write(
        &d,
        "main.rux",
        "--init using io\n--init using \"even.rux\"\n--main\n    io.print(even.is_even(10))\n    io.print(even.is_even(7))\n--end\n",
    );
    assert_eq!(build_run(&d), "true\nfalse\n");
}

/// Compile `native.c` in `d` to an object file with the platform's C compiler.
/// Returns the object file name, or None (with a note) when no compiler exists.
fn c_object(d: &Path) -> Option<String> {
    if cfg!(windows) {
        let mut cl = find_msvc_tools::find("x86_64", "cl.exe")?;
        let o = cl
            .args(["/nologo", "/c", "/O2", "/GS-", "native.c"])
            .current_dir(d)
            .output()
            .ok()?;
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        Some("native.obj".into())
    } else {
        let o = Command::new("cc")
            .args([
                "-c",
                "-O2",
                "-fno-stack-protector",
                "native.c",
                "-o",
                "native.o",
            ])
            .current_dir(d)
            .output()
            .ok()?;
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        Some("native.o".into())
    }
}

#[test]
fn extern_c_functions_from_an_object_file() {
    let d = dir("extern-c");
    write(
        &d,
        "native.c",
        "long long add3(long long a, long long b, long long c) { return a + b + c; }\nlong long c_strlen(const char *s) { long long n = 0; while (s[n]) n++; return n; }\n_Bool is_even(long long n) { return n % 2 == 0; }\nlong long pick(_Bool flag, long long a, long long b) { return flag ? a : b; }\n",
    );
    let Some(obj) = c_object(&d) else {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI runners have a C compiler"
        );
        eprintln!("SKIPPED: no C compiler on this machine");
        return;
    };
    write(
        &d,
        "main.rux",
        &format!(
            "--init using io\n--init using string\nextern \"{obj}\" add3(int a, int b, int c) -> int\nextern \"{obj}\" c_strlen(string s) -> int\nextern \"{obj}\" is_even(int n) -> bool\nextern \"{obj}\" pick(bool flag, int a, int b) -> int\n\n--main\n    io.print(add3(1, 2, 39))\n    io.print(c_strlen(\"héllo\"))\n    io.print(is_even(10))\n    io.print(is_even(7))\n    io.print(pick(true, 5, 6) + pick(false, 50, 60))\n--end\n"
        ),
    );
    assert_eq!(build_run(&d), "42\n6\ntrue\nfalse\n65\n");
}

#[cfg(windows)]
#[test]
fn extern_system_library_function() {
    let d = dir("extern-kernel32");
    write(
        &d,
        "main.rux",
        "--init using io\nextern \"kernel32\" GetTickCount64() -> int\n--main\n    io.print(GetTickCount64() > 0)\n--end\n",
    );
    assert_eq!(build_run(&d), "true\n");
}

#[test]
fn extern_errors() {
    let d = dir("extern-errors");
    write(
        &d,
        "bad.rux",
        "--init using string\nextern \"c\" name() -> string\nextern \"c\" 計算() -> int\nextern \"\" f() -> int\n--main\n--end\n",
    );
    let codes: Vec<String> = errors(&d, "bad.rux").into_iter().map(|e| e.0).collect();
    assert_eq!(codes, ["E0236", "E0235", "E0235"]);
    // A missing object file is a clear build error (not a linker crash).
    write(
        &d,
        "main.rux",
        "--init using io\nextern \"missing.o\" f() -> int\n--main\n    io.print(f())\n--end\n",
    );
    let o = runxc(&d, &["main.rux"]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("not found"),
        "{o:?}"
    );
}

#[test]
fn arrays_sort_push_and_reference_semantics() {
    let d = dir("arrays");
    write(
        &d,
        "main.rux",
        "--init using io\n--init using string\n--init using array\n\nsort(int[] a) {\n    int n = array.len(a)\n    for i in 0..n {\n        for j in 0..n - 1 - i {\n            if a[j] > a[j + 1] {\n                int t = a[j]\n                a[j] = a[j + 1]\n                a[j + 1] = t\n            }\n        }\n    }\n}\n\nsquares(int n) -> int[] {\n    int[] out = array.new(0, 0)\n    for i in 1..=n {\n        array.push(out, i * i)\n    }\n    return out\n}\n\nnext() -> int {\n    calls += 1\n    return 0\n}\n\nint calls = 0\n\n--main\n    int[] xs = [5, -3, 9, 1, 7]\n    sort(xs)\n    for i in 0..array.len(xs) {\n        io.write(xs[i])\n        io.write(\" \")\n    }\n    io.print(\"\")\n    int[] alias = xs\n    alias[0] = 100\n    io.print(xs[0])\n    int[] sq = squares(1000)\n    io.print(array.len(sq))\n    io.print(sq[999])\n    string[] words = [\"a\", \"bé\"]\n    array.push(words, \"c\")\n    io.print(string.len(words[1]) + array.len(words))\n    bool[] seen = array.new(3, false)\n    seen[2] = !seen[2]\n    io.print(seen[2] && !seen[0])\n    int[] c = [10]\n    c[next()] += 5\n    io.print(c[0])\n    io.print(calls)\n--end\n",
    );
    assert_eq!(
        build_run(&d),
        "-3 1 5 7 9 \n100\n1000\n1000000\n6\ntrue\n15\n1\n"
    );
}

#[test]
fn array_runtime_errors() {
    let d = dir("array-errors");
    for (name, src, msg) in [
        (
            "oob",
            "--init using array\n--main\n    int[] a = [1, 2]\n    int i = 2\n    int x = a[i]\n--end\n",
            "index out of bounds",
        ),
        (
            "neg",
            "--init using array\n--main\n    int[] a = [1]\n    int i = -1\n    a[i] = 3\n--end\n",
            "index out of bounds",
        ),
        (
            "size",
            "--init using array\n--main\n    int n = -5\n    int[] a = array.new(n, 0)\n--end\n",
            "negative array size",
        ),
        (
            "huge",
            "--init using array\n--main\n    int[] a = array.new(1152921504606846976, 0)\n--end\n",
            "out of memory",
        ),
    ] {
        write(&d, &format!("{name}.rux"), src);
        let o = runxc(&d, &[&format!("{name}.rux"), "--quiet"]);
        assert!(o.status.success(), "{name}: {o:?}");
        let r = Command::new(exe(&d, name)).output().unwrap();
        assert_eq!(r.status.code(), Some(1), "{name}");
        assert!(
            String::from_utf8_lossy(&r.stderr).contains(msg),
            "{name}: {r:?}"
        );
    }
}

#[test]
fn array_compile_errors() {
    let d = dir("array-compile-errors");
    write(
        &d,
        "bad.rux",
        "--init using io\n--init using array\n--main\n    int[] a = []\n    int[] b = [1, true]\n    int[] c = [1]\n    bool x = c == c\n    io.print(c)\n    int y = c[true]\n    int z = 5\n    int w = z[0]\n    array.push(c, \"s\")\n--end\n",
    );
    let codes: Vec<String> = errors(&d, "bad.rux").into_iter().map(|e| e.0).collect();
    assert_eq!(
        codes,
        [
            "E0237", "E0206", "E0211", "E0206", "E0206", "E0211", "E0206"
        ]
    );
    write(
        &d,
        "nolib.rux",
        "--main\n    int[] a = [1]\n    int n = array.len(a)\n--end\n",
    );
    let codes: Vec<String> = errors(&d, "nolib.rux").into_iter().map(|e| e.0).collect();
    assert_eq!(codes, ["E0203"]);
}

#[test]
fn structs_fields_nesting_and_references() {
    let d = dir("structs");
    write(
        &d,
        "main.rux",
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("examples")
                .join("structs.rux"),
        )
        .unwrap(),
    );
    assert_eq!(build_run(&d), "勇者\n5\nfalse\n30\n");
    write(
        &d,
        "bad.rux",
        "--init using io\nstruct P {\n    int x\n    int x\n}\nstruct Q {\n    nope y\n}\nstruct E {\n}\n--main\n    P p = P(1, 2)\n    P q = P(true)\n    int z = p.w\n    p.x = \"s\"\n    int n = 5\n    int m = n.x\n    io.print(p)\n    bool b = p == p\n--end\n",
    );
    let codes: Vec<String> = errors(&d, "bad.rux").into_iter().map(|e| e.0).collect();
    assert_eq!(
        codes,
        [
            "E0208", "E0209", "E0238", "E0238", "E0205", "E0206", "E0215", "E0206", "E0215",
            "E0206", "E0211"
        ]
    );
}

#[test]
fn string_library() {
    let d = dir("strings");
    write(
        &d,
        "main.rux",
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("examples")
                .join("strings.rux"),
        )
        .unwrap(),
    );
    assert_eq!(
        build_run(&d),
        "runX\n65\nworld\n0\n-9223372036854775808\n1234567\ncba\ntrue\n"
    );
    write(
        &d,
        "bad.rux",
        "--init using string\n--main\n    int b = string.byte(\"ab\", 2)\n--end\n",
    );
    assert!(runxc(&d, &["bad.rux", "--quiet"]).status.success());
    let r = Command::new(exe(&d, "bad")).output().unwrap();
    assert_eq!(r.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&r.stderr).contains("index out of bounds"));
}
