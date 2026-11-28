//! Every ```rux block in the tutorials and READMEs must compile (`runxc check`), and the tutorial
//! programs that print deterministic output are also built and run on the host to check that output.

use std::path::{Path, PathBuf};
use std::process::Command;

const RUNXC: &str = env!("CARGO_BIN_EXE_runxc");

fn rux_blocks(md: &str) -> Vec<(usize, String)> {
    let mut out = vec![];
    let mut cur: Option<(usize, Vec<&str>)> = None;
    for (i, line) in md.lines().enumerate() {
        let t = line.trim_end();
        match &mut cur {
            None if t == "```rux" => cur = Some((i + 1, vec![])),
            Some((start, lines)) if t == "```" => {
                out.push((*start, lines.join("\n") + "\n"));
                cur = None;
            }
            Some((_, lines)) => lines.push(line),
            None => {}
        }
    }
    out
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("runx-docs-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn tutorial_examples_compile() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = scratch("check");
    let mut checked = 0;
    for doc in ["docs/tutorial.md", "docs/tutorial.en.md"] {
        let md = std::fs::read_to_string(root.join(doc)).unwrap();
        let blocks = rux_blocks(&md);
        assert!(
            blocks.len() >= 7,
            "{doc}: expected the tutorial's code blocks, found {}",
            blocks.len()
        );
        for (line, src) in blocks {
            let f = dir.join(format!("block{checked}.rux"));
            std::fs::write(&f, &src).unwrap();
            let o = Command::new(RUNXC)
                .args(["check", f.to_str().unwrap(), "--no-color"])
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "{doc}:{line}: example does not compile:\n{src}\n{}",
                String::from_utf8_lossy(&o.stderr)
            );
            checked += 1;
        }
    }
    let _ = std::fs::remove_dir_all(dir);
    assert!(checked >= 14);
}

/// Build and run the deterministic tutorial programs on the host (skipped on hosts runxc cannot link for).
#[test]
fn tutorial_examples_run_with_the_documented_output() {
    let dir = scratch("run");
    let cases: &[(&str, &str)] = &[
        (
            "--init using io\n\ngrade(int score) {\n    if score >= 90 {\n        io.print(\"A\")\n    } else if score >= 60 {\n        io.print(\"PASS\")\n    } else {\n        io.print(\"FAIL\")\n    }\n}\n\n--main\n    grade(95)\n    grade(70)\n    grade(30)\n\n    int i = 0\n    while i < 3 {\n        i += 1\n    }\n    io.print(i)\n\n    for n in 1..=5 {\n        if n == 2 {\n            continue\n        }\n        if n == 4 {\n            break\n        }\n        io.print(n)\n    }\n--end\n",
            "A\nPASS\nFAIL\n3\n1\n3\n",
        ),
        (
            "--init using io\n--init using string\n\nint counter = 0\n\nincrement {\n    counter += 1\n}\n\nshow(string label) {\n    io.write(label)\n    io.print(counter)\n}\n\n--run increment\n--run increment\n--run show(\"counter = \")\n",
            "counter = 2\n",
        ),
        (
            "--init using io\n\n--main\n    int a = 17\n    int b = 5\n\n    io.print(a + b)\n    io.print(a - b)\n    io.print(a * b)\n    io.print(a / b)\n    io.print(a % b)\n\n    int total = 10\n    total += 5\n    total *= 2\n    io.print(total)\n\n    io.print(a > b && b > 0)\n    io.print(!(a == b))\n--end\n",
            "22\n12\n85\n3\n2\n30\ntrue\ntrue\n",
        ),
    ];
    for (i, (src, want)) in cases.iter().enumerate() {
        let f = dir.join(format!("run{i}.rux"));
        let exe = dir.join(format!("run{i}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&f, src).unwrap();
        let o = Command::new(RUNXC)
            .args([
                f.to_str().unwrap(),
                "-o",
                exe.to_str().unwrap(),
                "--quiet",
                "--no-color",
            ])
            .output()
            .unwrap();
        if !o.status.success() {
            let err = String::from_utf8_lossy(&o.stderr);
            if err.contains("no linker found") {
                eprintln!("skipped: no linker on this host");
                return;
            }
            panic!("case {i} failed to build:\n{err}");
        }
        let r = Command::new(&exe).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&r.stdout), *want, "case {i}");
    }
    let _ = std::fs::remove_dir_all(dir);
}
