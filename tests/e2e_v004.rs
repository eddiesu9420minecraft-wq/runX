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
