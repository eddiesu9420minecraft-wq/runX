//! CLI tooling for editors: build profiles and JSON, test, fmt, doctor, clean,
//! and the structure of the debug information in object files.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use object::{Object, ObjectSection};
use serde_json::Value;

const RUNXC: &str = env!("CARGO_BIN_EXE_runxc");

fn dir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("tooling")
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

fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}\nstderr: {}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}

fn project(name: &str, main: &str) -> PathBuf {
    let d = dir(name);
    std::fs::write(d.join("runx.toml"), "[project]\nname = \"app\"\n").unwrap();
    std::fs::write(d.join("main.rux"), main).unwrap();
    d
}

const HELLO: &str = "--init using io\n--main\n    io.print(\"hi\")\n--end\n";

#[test]
fn build_profiles_and_json() {
    let d = project("profiles", HELLO);
    let exe = if cfg!(windows) { "app.exe" } else { "app" };
    let o = runxc(
        &d,
        &["build", "--profile", "debug", "--message-format", "json"],
    );
    assert!(o.status.success(), "{o:?}");
    let j = json(&o);
    assert_eq!(j["success"], true);
    assert_eq!(j["profile"], "debug");
    let artifact = PathBuf::from(j["artifact"].as_str().unwrap());
    assert_eq!(artifact, d.join("build").join("debug").join(exe));
    assert!(artifact.is_file());
    if cfg!(windows) {
        let pdb = PathBuf::from(j["debugSymbols"].as_str().unwrap());
        assert!(pdb.is_file() && pdb.extension().unwrap() == "pdb", "{j}");
    }
    assert_eq!(j["sha256"].as_str().unwrap().len(), 64);
    // Release goes to build.output (default build/<name>), separately.
    let o = runxc(&d, &["build", "--release", "--message-format", "json"]);
    let j = json(&o);
    assert_eq!(j["profile"], "release");
    assert_eq!(
        PathBuf::from(j["artifact"].as_str().unwrap()),
        d.join("build").join(exe)
    );
    assert_eq!(j["debugSymbols"], Value::Null);
    // A compile error: success false + the same diagnostics as `check`.
    std::fs::write(d.join("main.rux"), "--main\n    int x = true\n--end\n").unwrap();
    let o = runxc(&d, &["build", "--message-format", "json"]);
    assert!(!o.status.success());
    let j = json(&o);
    assert_eq!(j["success"], false);
    assert_eq!(j["diagnostics"][0]["code"], "E0206");
    assert_eq!(j["diagnostics"][0]["line"], 2);
    // `run` never mixes JSON with program output.
    let o = runxc(&d, &["run", "--message-format", "json"]);
    assert_eq!(o.status.code(), Some(1));
    // clean removes both profiles (and the PDB) and nothing else.
    std::fs::write(d.join("main.rux"), HELLO).unwrap();
    assert!(
        runxc(&d, &["build", "--profile", "debug", "--quiet"])
            .status
            .success()
    );
    std::fs::write(d.join("build").join("keep.txt"), "user file").unwrap();
    let o = runxc(&d, &["clean"]);
    assert!(o.status.success(), "{o:?}");
    assert!(!d.join("build").join(exe).exists());
    assert!(
        !d.join("build").join("debug").exists(),
        "debug dir removed when empty"
    );
    assert!(
        d.join("build").join("keep.txt").is_file(),
        "user files are never deleted"
    );
}

#[test]
fn test_runner() {
    let d = project("tests", HELLO);
    let t = d.join("tests");
    std::fs::create_dir_all(&t).unwrap();
    std::fs::write(
        t.join("ok.rux"),
        "--init using io\n--main\n    io.print(40 + 2)\n--end\n",
    )
    .unwrap();
    std::fs::write(t.join("ok.out"), "42\n").unwrap();
    std::fs::write(
        t.join("exits.rux"),
        "--main\n    int z = 0\n    int x = 1 / z\n--end\n",
    )
    .unwrap();
    std::fs::write(t.join("exits.code"), "1\n").unwrap();
    std::fs::write(
        t.join("bad_output.rux"),
        "--init using io\n--main\n    io.print(1)\n--end\n",
    )
    .unwrap();
    std::fs::write(t.join("bad_output.out"), "2\n").unwrap();
    std::fs::write(t.join("no_compile.rux"), "--main\n    x = 1\n--end\n").unwrap();
    let o = runxc(&d, &["test", "--message-format", "json"]);
    assert_eq!(o.status.code(), Some(1));
    let j = json(&o);
    assert_eq!(j["passed"], 2, "{j}");
    assert_eq!(j["failed"], 2, "{j}");
    let by = |n: &str| {
        j["tests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(by("ok")["passed"], true);
    assert_eq!(by("exits")["exitCode"], 1);
    assert!(
        by("bad_output")["message"]
            .as_str()
            .unwrap()
            .contains("stdout differs")
    );
    assert!(
        by("no_compile")["message"]
            .as_str()
            .unwrap()
            .contains("E0207")
    );
    // A filter selects tests by name; all of these pass.
    let o = runxc(&d, &["test", "ok", "--release"]);
    assert!(o.status.success(), "{o:?}");
}

#[test]
fn fmt_check_write_and_stdin() {
    let d = project(
        "fmt",
        "--init using io\n--main\nint x=1\nio.print(x)\n--end\n",
    );
    let o = runxc(&d, &["fmt", "--check"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("main.rux"));
    assert!(runxc(&d, &["fmt"]).status.success());
    assert_eq!(
        std::fs::read_to_string(d.join("main.rux")).unwrap(),
        "--init using io\n--main\n    int x = 1\n    io.print(x)\n--end\n"
    );
    assert!(runxc(&d, &["fmt", "--check"]).status.success());
    // --stdin writes the result to stdout and never touches files.
    let mut child = Command::new(RUNXC)
        .args(["fmt", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"--main\nint y=2*3\n--end\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "--main\n    int y = 2 * 3\n--end\n"
    );
    // A lexical error: not formatted, file unchanged.
    std::fs::write(d.join("bad.rux"), "--main\nint x = 1 & 2\n--end\n").unwrap();
    assert_eq!(runxc(&d, &["fmt", "bad.rux"]).status.code(), Some(1));
    assert_eq!(
        std::fs::read_to_string(d.join("bad.rux")).unwrap(),
        "--main\nint x = 1 & 2\n--end\n"
    );
}

#[test]
fn every_example_and_tutorial_program_formats_safely() {
    // The formatter must accept all shipped examples, be idempotent, and keep them compiling.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut n = 0;
    for dir in ["examples", "tests/cross"] {
        for e in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "rux") {
                let src = std::fs::read_to_string(&p).unwrap();
                let once = runx::fmt::format_source(&src)
                    .unwrap_or_else(|e| panic!("{}: {e}", p.display()));
                assert_eq!(
                    runx::fmt::format_source(&once).unwrap(),
                    once,
                    "{}",
                    p.display()
                );
                assert_eq!(
                    runx::compile(&src).is_ok(),
                    runx::compile(&once).is_ok(),
                    "{}",
                    p.display()
                );
                n += 1;
            }
        }
    }
    assert!(n >= 20, "only {n} files");
}

#[test]
fn doctor_reports_json() {
    let d = project("doctor", HELLO);
    let o = runxc(&d, &["doctor", "--message-format", "json"]);
    let j = json(&o);
    let names: Vec<&str> = j["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    for n in ["runxc", "host", "linker", "debugger", "project"] {
        assert!(names.contains(&n), "{names:?}");
    }
    assert_eq!(j["version"], runx::VERSION);
}

fn obj_for(target: &str, src: &str, name: &str) -> Vec<u8> {
    let d = dir(name);
    std::fs::write(d.join("p.rux"), src).unwrap();
    let o = runxc(
        &d,
        &[
            "p.rux", "-g", "--target", target, "--emit", "obj", "-o", "p.o",
        ],
    );
    assert!(o.status.success(), "{o:?}");
    std::fs::read(d.join("p.o")).unwrap()
}

const DBG_SRC: &str = "--init using io\nint g = 3\nsq(int x) -> int {\n    int y = x * x\n    return y\n}\n--main\n    int a = sq(g)\n    io.print(a)\n--end\n";

#[test]
fn debug_sections_in_every_object_format() {
    for (target, want) in [
        ("x86_64-windows", &[".debug$S", ".debug$T"][..]),
        (
            "x86_64-linux",
            &[".debug_info", ".debug_line", ".debug_abbrev"][..],
        ),
        (
            "aarch64-linux",
            &[".debug_info", ".debug_line", ".debug_abbrev"][..],
        ),
        (
            "aarch64-macos",
            &["__debug_info", "__debug_line", "__debug_abbrev"][..],
        ),
        (
            "x86_64-macos",
            &["__debug_info", "__debug_line", "__debug_abbrev"][..],
        ),
    ] {
        let bytes = obj_for(target, DBG_SRC, &format!("sections-{target}"));
        let f = object::File::parse(&*bytes).unwrap();
        let names: Vec<String> = f
            .sections()
            .map(|s| s.name().unwrap_or("").to_string())
            .collect();
        for w in want {
            let s = f
                .section_by_name(w)
                .unwrap_or_else(|| panic!("{target}: no {w} in {names:?}"));
            assert!(s.size() > 0, "{target}: {w} is empty");
        }
        // Without -g there is no debug information at all.
        let d = dir(&format!("nodebug-{target}"));
        std::fs::write(d.join("p.rux"), DBG_SRC).unwrap();
        assert!(
            runxc(
                &d,
                &["p.rux", "--target", target, "--emit", "obj", "-o", "p.o"]
            )
            .status
            .success()
        );
        let plain = std::fs::read(d.join("p.o")).unwrap();
        let f = object::File::parse(&*plain).unwrap();
        assert!(
            f.sections()
                .all(|s| !s.name().unwrap_or("").contains("debug")),
            "{target}"
        );
    }
}

#[test]
fn codeview_names_functions_locals_and_globals() {
    let bytes = obj_for("x86_64-windows", DBG_SRC, "codeview");
    let f = object::File::parse(&*bytes).unwrap();
    let s = f
        .section_by_name(".debug$S")
        .unwrap()
        .data()
        .unwrap()
        .to_vec();
    assert_eq!(&s[..4], &4u32.to_le_bytes(), "CV_SIGNATURE_C13");
    let text = String::from_utf8_lossy(&s);
    for name in ["sq\0", "runx_main\0", "x\0", "y\0", "a\0", "g\0", "p.rux"] {
        assert!(text.contains(name), "missing {name:?} in .debug$S");
    }
    // SECREL + SECTION relocations for every function and global.
    assert!(f.section_by_name(".debug$S").unwrap().relocations().count() >= 8);
}

#[test]
fn dwarf_line_rows_follow_statements() {
    // Parse the ELF line program back with gimli and check the statement lines.
    let bytes = obj_for("x86_64-linux", DBG_SRC, "dwarf-lines");
    let f = object::File::parse(&*bytes).unwrap();
    let line = f
        .section_by_name(".debug_line")
        .unwrap()
        .data()
        .unwrap()
        .to_vec();
    // Line program: the rows of sq (4, 5) and --main (8, 9) are all present.
    let rows = dwarf_lines(&line);
    for l in [3, 4, 5, 8, 9] {
        assert!(rows.contains(&l), "line {l} missing from {rows:?}");
    }
}

/// Decode the line numbers of a DWARF 4 line program (enough for the test).
fn dwarf_lines(data: &[u8]) -> Vec<u64> {
    let u32_at = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap()) as usize;
    let header_len = u32_at(6);
    let prog_start = 10 + header_len;
    let min_inst = data[10];
    let _ = min_inst;
    let line_base = data[13] as i8 as i64;
    let line_range = data[14] as i64;
    let opcode_base = data[15];
    let end = 4 + u32_at(0);
    let mut i = prog_start;
    let mut line: i64 = 1;
    let mut out = Vec::new();
    let uleb = |i: &mut usize| {
        let (mut v, mut s) = (0u64, 0);
        loop {
            let b = data[*i];
            *i += 1;
            v |= ((b & 0x7f) as u64) << s;
            s += 7;
            if b & 0x80 == 0 {
                return v;
            }
        }
    };
    let sleb = |i: &mut usize| {
        let (mut v, mut s) = (0i64, 0);
        loop {
            let b = data[*i];
            *i += 1;
            v |= ((b & 0x7f) as i64) << s;
            s += 7;
            if b & 0x80 == 0 {
                if s < 64 && b & 0x40 != 0 {
                    v |= -1 << s;
                }
                return v;
            }
        }
    };
    while i < end {
        let op = data[i];
        i += 1;
        if op >= opcode_base {
            let adj = (op - opcode_base) as i64;
            line += line_base + adj % line_range;
            out.push(line as u64);
        } else {
            match op {
                0 => {
                    let len = uleb(&mut i) as usize;
                    let sub = data[i];
                    if sub == 1 {
                        line = 1;
                    }
                    i += len;
                }
                1 => out.push(line as u64),
                2 => {
                    uleb(&mut i);
                }
                3 => line += sleb(&mut i),
                4 | 5 => {
                    uleb(&mut i);
                }
                9 => i += 2,
                _ => {}
            }
        }
    }
    out
}
