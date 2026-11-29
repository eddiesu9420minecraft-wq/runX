//! Compiler robustness: thousands of broken programs must produce diagnostics,
//! never a panic (lexer, parser, type checker, IR lowering, code generation for
//! every target, formatter and the editor analysis).
//!
//! Inputs are deterministic mutations (seeded PRNG) of every shipped example:
//! deleted, duplicated, swapped and inserted characters and lines, plus truncation.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use runx::Target;
use runx::codegen::{OptLevel, compile_object};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const SNIPPETS: &[&str] = &[
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    ",",
    ".",
    "..",
    "..=",
    "=",
    "+=",
    "->",
    "\"",
    "\\",
    "//",
    "--",
    "--main",
    "--end",
    "--init using ",
    "--run ",
    "if ",
    "else",
    "while ",
    "for i in ",
    "return",
    "break",
    "const ",
    "extern \"c\" ",
    "struct ",
    "int",
    "bool",
    "string",
    "int[]",
    "array.new(",
    "string.slice(",
    "x",
    "0",
    "9223372036854775807",
    "-",
    "!",
    "&&",
    "||",
    "==",
    "\n",
    "\t",
    "é",
    "😀",
    "\u{0}",
];

fn mutate(src: &str, rng: &mut Rng) -> String {
    let mut chars: Vec<char> = src.chars().collect();
    for _ in 0..1 + rng.below(4) {
        if chars.is_empty() {
            break;
        }
        let at = rng.below(chars.len());
        match rng.below(6) {
            0 => {
                let n = 1 + rng.below(8).min(chars.len() - at);
                chars.drain(at..(at + n).min(chars.len()));
            }
            1 => {
                let s = SNIPPETS[rng.below(SNIPPETS.len())];
                for (k, c) in s.chars().enumerate() {
                    chars.insert(at + k, c);
                }
            }
            2 => {
                let b = rng.below(chars.len());
                chars.swap(at, b);
            }
            3 => {
                let n = rng.below(20).min(chars.len() - at);
                let dup: Vec<char> = chars[at..at + n].to_vec();
                for (k, c) in dup.into_iter().enumerate() {
                    chars.insert(at + k, c);
                }
            }
            4 => chars.truncate(at),
            _ => {
                // Swap two lines.
                let text: String = chars.iter().collect();
                let mut lines: Vec<&str> = text.lines().collect();
                if lines.len() > 1 {
                    let (a, b) = (rng.below(lines.len()), rng.below(lines.len()));
                    lines.swap(a, b);
                }
                chars = lines.join("\n").chars().collect();
            }
        }
    }
    chars.into_iter().collect()
}

fn corpus() -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    for dir in ["examples", "tests/cross", "scripts/bench/v0.2"] {
        for e in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "rux") {
                out.push(std::fs::read_to_string(e.path()).unwrap());
            }
        }
    }
    assert!(out.len() >= 20);
    out
}

fn exercise(src: &str) {
    let a = runx::analyze(src);
    // Every diagnostic must point inside the file (editors index lines with it).
    let lines = src.split('\n').count() as u32 + 1;
    for d in &a.diagnostics {
        if d.span.file == 0 {
            assert!(d.span.line >= 1 && d.span.line <= lines, "{d:?} in {src:?}");
        }
    }
    let _ = runx::fmt::format_source(src);
    if let Ok(c) = runx::compile(src) {
        for t in ["x86_64-windows", "x86_64-linux", "aarch64-macos"] {
            let target: Target = t.parse().unwrap();
            compile_object(&c.ir, target, OptLevel::Speed)
                .unwrap_or_else(|e| panic!("codegen {t}: {e}\n{src}"));
        }
    }
}

#[test]
fn mutated_programs_never_crash_the_compiler() {
    let corpus = corpus();
    let mut rng = Rng(0x5EED_2026_1128);
    let mut compiled = 0;
    let total = 4000;
    for i in 0..total {
        let base = &corpus[i % corpus.len()];
        let src = mutate(base, &mut rng);
        let r = catch_unwind(AssertUnwindSafe(|| exercise(&src)));
        assert!(r.is_ok(), "panic on mutation #{i}:\n----\n{src}\n----");
        if runx::compile(&src).is_ok() {
            compiled += 1;
        }
    }
    // Some mutations stay valid programs: code generation is exercised too.
    assert!(
        compiled > 50,
        "only {compiled} of {total} mutations compiled"
    );
}

#[test]
fn pathological_inputs() {
    for src in [
        String::new(),
        "\u{feff}".to_string(),
        "--main".to_string(),
        "--end".to_string(),
        "\"".repeat(10_000),
        "{".repeat(5_000),
        format!(
            "--main\n    int x = {}1{}\n--end\n",
            "(".repeat(2_000),
            ")".repeat(2_000)
        ),
        format!(
            "--main\n    int x = {}\n--end\n",
            "1 + ".repeat(20_000) + "1"
        ),
        format!(
            "--main\n{}--end\n",
            "    if true {\n".repeat(300) + &"    }\n".repeat(300)
        ),
        "x".repeat(100_000),
        "--init using \"nonexistent_dir/../../x.rux\"\n--main\n--end\n".to_string(),
    ] {
        // Deep nesting is handled by a thread with a large stack (like rustc's main).
        let s = src.clone();
        let r = std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(move || exercise(&s))
            .unwrap()
            .join();
        assert!(
            r.is_ok(),
            "panic on input of {} bytes starting {:?}",
            src.len(),
            &src[..src.len().min(60)]
        );
    }
}

#[test]
fn the_compiler_executable_reports_deep_nesting_instead_of_crashing() {
    // These overflowed runxc's main-thread stack before (STATUS_STACK_OVERFLOW / SIGSEGV).
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("robustness");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, src, want) in [
        (
            "parens",
            format!(
                "--main\n    int x = {}1{}\n--end\n",
                "(".repeat(20_000),
                ")".repeat(20_000)
            ),
            "nesting is too deep",
        ),
        (
            "ifs",
            format!(
                "--main\n{}{}--end\n",
                "    if true {\n".repeat(3_000),
                "    }\n".repeat(3_000)
            ),
            "nesting is too deep",
        ),
        (
            "chain",
            format!("--main\n    int x = {}1\n--end\n", "1 + ".repeat(200_000)),
            "expression is too long",
        ),
        (
            "ok_chain",
            format!("--main\n    int x = {}1\n--end\n", "1 + ".repeat(9_000)),
            "",
        ),
    ] {
        let f = dir.join(format!("{name}.rux"));
        std::fs::write(&f, src).unwrap();
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_runxc"))
            .arg("check")
            .arg(&f)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        if want.is_empty() {
            assert_eq!(o.status.code(), Some(0), "{name}: {err}");
        } else {
            assert_eq!(o.status.code(), Some(1), "{name}: {err}");
            assert!(err.contains("E0112") && err.contains(want), "{name}: {err}");
        }
    }
}
