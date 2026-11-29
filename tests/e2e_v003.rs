//! v0.0.3 end-to-end tests: bool, comparisons, logic, reassignment, `%`,
//! if / else, while, for, break / continue, recursion and global variables.
//! Every test runs the real runxc → Cranelift → linker → native executable.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use object::{Architecture, BinaryFormat, Object, ObjectSymbol};

const RUNXC: &str = env!("CARGO_BIN_EXE_runxc");

fn work_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("e2e_v003")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn runxc_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(RUNXC)
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .expect("failed to start runxc")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

fn exe_name(stem: &str) -> String {
    format!("{stem}{}", if cfg!(windows) { ".exe" } else { "" })
}

/// Run a freshly built program; retries transient access denials while an
/// antivirus scanner still holds the file.
fn run_native(exe: &Path) -> Output {
    let start = Instant::now();
    loop {
        match Command::new(exe).output() {
            Ok(o) => return o,
            Err(e)
                if e.kind() == std::io::ErrorKind::PermissionDenied
                    && start.elapsed() < Duration::from_secs(90) =>
            {
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => panic!("failed to run {}: {e}", exe.display()),
        }
    }
}

struct Run {
    stdout: String,
    stderr: String,
    code: i32,
    /// Compiler diagnostics (warnings).
    compile_log: String,
    size: u64,
}

fn build_and_run(name: &str, source: &str) -> Run {
    let dir = work_dir(name);
    std::fs::write(dir.join("main.rux"), source).unwrap();
    let exe = dir.join(exe_name("main"));
    let out = runxc_in(&dir, &["main.rux", "-o", exe.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "compile failed:\n{}",
        text(&out.stderr)
    );
    let run = run_native(&exe);
    Run {
        stdout: text(&run.stdout),
        stderr: text(&run.stderr),
        code: run.status.code().unwrap_or(-1),
        compile_log: text(&out.stderr),
        size: std::fs::metadata(&exe).unwrap().len(),
    }
}

/// Build, run, and require exit code 0; returns stdout.
fn output(name: &str, source: &str) -> String {
    let r = build_and_run(name, source);
    assert_eq!(r.code, 0, "stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
    r.stdout
}

fn lines(v: &[&str]) -> String {
    let mut s = v.join("\n");
    s.push('\n');
    s
}

fn compile_error(name: &str, source: &str) -> String {
    let dir = work_dir(name);
    std::fs::write(dir.join("bad.rux"), source).unwrap();
    let out = runxc_in(&dir, &["bad.rux", "-o", "bad.bin"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected a compile error: {}",
        text(&out.stderr)
    );
    assert!(!dir.join("bad.bin").exists());
    text(&out.stderr)
}

const ACCEPTANCE: &str = "--init using io

int counter = 0

increment {
    counter += 1
}

factorial(int n) -> int {
    if n <= 1 {
        return 1
    }

    return n * factorial(n - 1)
}

--run increment

--main
    bool enabled = true

    if enabled {
        io.print(\"runX v0.0.3\")
    }

    for i in 0..5 {
        io.print(i)
    }

    int x = 0

    while x < 3 {
        x += 1
    }

    io.print(x)
    io.print(counter)
    io.print(factorial(10))
--end
";

#[test]
fn acceptance_program() {
    let r = build_and_run("acceptance", ACCEPTANCE);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert_eq!(r.stdout, "runX v0.0.3\n0\n1\n2\n3\n4\n3\n1\n3628800\n");
    assert!(!r.compile_log.contains("warning"), "{}", r.compile_log);
    // still a tiny executable (Mach-O pads segments to 4 KiB / 16 KiB pages: ~12 KiB on x86_64, ~49 KiB on ARM64)
    let limit = if cfg!(target_os = "macos") {
        64 * 1024
    } else {
        8 * 1024
    };
    assert!(r.size <= limit, "{} bytes", r.size);
}

// ───────────── bool, comparisons, logic ─────────────

#[test]
fn bool_values_and_printing() {
    let out = output(
        "bool_print",
        "--init using io
negate(bool b) -> bool {
    return !b
}
--main
    bool enabled = true
    bool finished = false
    io.print(enabled)
    io.print(finished)
    io.print(!enabled)
    io.print(negate(finished))
    io.write(true)
    io.write(\" \")
    io.print(false)
    io.print(enabled && finished)
    io.print(enabled || finished)
    io.print(!(enabled && !finished))
--end
",
    );
    assert_eq!(
        out,
        lines(&[
            "true",
            "false",
            "false",
            "true",
            "true false",
            "false",
            "true",
            "false"
        ])
    );
}

#[test]
fn comparison_operators() {
    let out = output(
        "compare",
        "--init using io
--main
    int a = 3
    int b = 5
    io.print(a == b)
    io.print(a != b)
    io.print(a < b)
    io.print(a <= 3)
    io.print(a > b)
    io.print(b >= 5)
    io.print(-1 < a - 4)
    bool t = true
    io.print(t == true)
    io.print(t != (a < b))
    io.print(1 + 2 * 3 == 7)
--end
",
    );
    assert_eq!(
        out,
        lines(&[
            "false", "true", "true", "true", "false", "true", "false", "true", "false", "true"
        ])
    );
}

#[test]
fn string_equality_compares_contents() {
    let out = output(
        "string_eq",
        "--init using io
--init using string
string global_name = \"runX\"
same(string a, string b) -> bool {
    return a == b
}
--main
    string a = \"run\"
    string b = \"runX\"
    io.print(same(b, global_name))
    io.print(same(a, global_name))
    io.print(same(\"runY\", global_name))
    io.print(b != \"runX\")
    io.print(\"\" == \"\")
    io.print(\"你好\" == \"你好\")
    io.print(\"你好\" == \"你們\")
    io.print(string.len(a) == 3)
--end
",
    );
    assert_eq!(
        out,
        lines(&[
            "true", "false", "false", "false", "true", "true", "false", "true"
        ])
    );
}

#[test]
fn short_circuit_skips_side_effects() {
    let out = output(
        "short_circuit",
        "--init using io
int calls = 0
yes(int tag) -> bool {
    io.print(tag)
    calls += 1
    return true
}
no(int tag) -> bool {
    io.print(tag)
    calls += 1
    return false
}
--main
    bool r = no(1) && yes(2)
    io.print(r)
    r = yes(3) || no(4)
    io.print(r)
    r = yes(5) && no(6)
    io.print(r)
    r = no(7) || yes(8)
    io.print(r)
    if no(9) && yes(10) {
        io.print(99)
    }
    while yes(11) && no(12) {
        io.print(99)
    }
    io.print(calls)
--end
",
    );
    assert_eq!(
        out,
        lines(&[
            "1", "false", "3", "true", "5", "6", "false", "7", "8", "true", "9", "11", "12", "9"
        ])
    );
}

// ───────────── assignment and integer arithmetic ─────────────

#[test]
fn reassignment_and_compound_assignment() {
    let out = output(
        "assign",
        "--init using io
--main
    int x = 10
    x = 20
    io.print(x)
    x += 5
    io.print(x)
    x -= 2
    io.print(x)
    x *= 3
    io.print(x)
    x /= 2
    io.print(x)
    x %= 5
    io.print(x)
    bool b = false
    b = !b
    io.print(b)
--end
",
    );
    assert_eq!(out, lines(&["20", "25", "23", "69", "34", "4", "true"]));
}

#[test]
fn remainder_follows_the_dividend_sign() {
    let out = output(
        "remainder",
        "--init using io
--main
    int a = 7
    int b = -7
    io.print(a % 3)
    io.print(b % 3)
    io.print(a % -3)
    io.print(b % -3)
    io.print(b / 2)
    io.print(17 % 5)
--end
",
    );
    assert_eq!(out, lines(&["1", "-1", "1", "-1", "-3", "2"]));
}

#[test]
fn division_and_remainder_by_zero_are_runtime_errors() {
    let r = build_and_run(
        "rem_zero",
        "--init using io\n--main\n    int z = 0\n    io.print(1)\n    io.print(5 % z)\n    io.print(2)\n--end\n",
    );
    assert_eq!((r.code, r.stdout.as_str()), (1, "1\n"));
    assert_eq!(r.stderr, "runX runtime error: remainder by zero\n");
    let r = build_and_run(
        "div_zero",
        "--init using io\n--main\n    int z = 0\n    z /= z\n--end\n",
    );
    assert_eq!(r.code, 1);
    assert_eq!(r.stderr, "runX runtime error: division by zero\n");
    // a literal zero divisor is not folded away: it still fails at run time
    let r = build_and_run(
        "rem_zero_literal",
        "--init using io\n--main\n    io.print(7 % 0)\n--end\n",
    );
    assert_eq!(r.code, 1);
    assert!(r.stderr.contains("remainder by zero"));
}

#[test]
fn i64_boundaries() {
    let out = output(
        "i64_bounds",
        "--init using io
--main
    int max = 9223372036854775807
    int min = -9223372036854775807 - 1
    int m1 = -1
    io.print(min / m1)
    io.print(min % m1)
    io.print(max + 1 == min)
    io.print(max % 10)
    io.print(min % 10)
    for i in max - 2..=max {
        io.print(i)
    }
    for i in min..=min + 1 {
        io.print(i)
    }
    int n = 0
    for i in max - 3..max {
        n += 1
    }
    io.print(n)
--end
",
    );
    assert_eq!(
        out,
        lines(&[
            "-9223372036854775808",
            "0",
            "true",
            "7",
            "-8",
            "9223372036854775805",
            "9223372036854775806",
            "9223372036854775807",
            "-9223372036854775808",
            "-9223372036854775807",
            "3",
        ])
    );
}

// ───────────── if / else ─────────────

#[test]
fn if_else_chain() {
    let out = output(
        "if_chain",
        "--init using io
grade(int score) {
    if score >= 90 {
        io.print(\"A\")
    } else if score >= 60 {
        io.print(\"PASS\")
    } else {
        io.print(\"FAIL\")
    }
}
--run grade(95)
--run grade(90)
--run grade(75)
--run grade(59)
--run grade(-3)
",
    );
    assert_eq!(out, lines(&["A", "A", "PASS", "FAIL", "FAIL"]));
}

#[test]
fn nested_if_and_outer_variable_updates() {
    let out = output(
        "nested_if",
        "--init using io
classify(int n) -> int {
    int kind = 0
    if n > 0 {
        if n % 2 == 0 {
            kind = 2
        } else {
            kind = 1
        }
    } else {
        if n == 0 {
            return 0
        }
        kind = -1
    }
    return kind
}
--main
    io.print(classify(4))
    io.print(classify(7))
    io.print(classify(0))
    io.print(classify(-5))
    int x = 1
    if x == 1 {
        x = 10
        int y = x + 1
        io.print(y)
    }
    io.print(x)
--end
",
    );
    assert_eq!(out, lines(&["2", "1", "0", "-1", "11", "10"]));
}

#[test]
fn block_scopes_and_shadowing() {
    let out = output(
        "scopes",
        "--init using io
--init using string
int x = 100
--main
    io.print(x)
    int x = 1
    if true {
        string x = \"inner\"
        io.print(x)
    }
    io.print(x)
    for i in 0..2 {
        int t = i * 10
        io.print(t)
    }
    int i = 7
    io.print(i)
--end
",
    );
    assert_eq!(out, lines(&["100", "inner", "1", "0", "10", "7"]));
}

// ───────────── loops ─────────────

#[test]
fn while_loops_reevaluate_the_condition() {
    let out = output(
        "while",
        "--init using io
int checks = 0
below(int x, int limit) -> bool {
    checks += 1
    return x < limit
}
--main
    int i = 0
    while i < 10 {
        io.write(i)
        i += 1
    }
    io.print(\"\")
    int x = 0
    while below(x, 3) {
        x += 1
    }
    io.print(x)
    io.print(checks)
    int never = 0
    while false {
        never = 1
    }
    io.print(never)
--end
",
    );
    assert_eq!(out, lines(&["0123456789", "3", "4", "0"]));
}

#[test]
fn nested_loops() {
    let out = output(
        "nested_loops",
        "--init using io
--main
    int total = 0
    int row = 1
    while row <= 3 {
        for col in 1..=3 {
            total += row * col
            io.write(row * col)
            io.write(\" \")
        }
        io.print(\"\")
        row += 1
    }
    io.print(total)
--end
",
    );
    assert_eq!(out, lines(&["1 2 3 ", "2 4 6 ", "3 6 9 ", "36"]));
}

#[test]
fn for_ranges() {
    let out = output(
        "for_ranges",
        "--init using io
int evaluations = 0
limit(int n) -> int {
    evaluations += 1
    io.print(\"limit evaluated\")
    return n
}
--main
    for i in 0..3 {
        io.write(i)
    }
    io.print(\"|\")
    for i in 1..=3 {
        io.write(i)
    }
    io.print(\"|\")
    for i in 5..5 {
        io.print(\"never\")
    }
    for i in 5..=4 {
        io.print(\"never\")
    }
    for i in 3..0 {
        io.print(\"never\")
    }
    int start = 2
    int end = 4
    for i in start..=end {
        end = 100
        io.write(i)
    }
    io.print(\"|\")
    for i in 0..limit(3) {
        io.write(i)
    }
    io.print(\"|\")
    io.print(evaluations)
    for i in -2..=-1 {
        io.write(i)
    }
    io.print(\"\")
--end
",
    );
    assert_eq!(
        out,
        lines(&[
            "012|",
            "123|",
            "234|",
            "limit evaluated",
            "012|",
            "1",
            "-2-1"
        ])
    );
}

#[test]
fn break_and_continue() {
    let out = output(
        "break_continue",
        "--init using io
--main
    for i in 0..100 {
        if i == 5 {
            continue
        }

        if i == 10 {
            break
        }

        io.print(i)
    }
    int n = 0
    while true {
        n += 1
        if n % 2 == 0 {
            continue
        }
        if n > 7 {
            break
        }
        io.write(n)
    }
    io.print(\"\")
    for a in 1..=3 {
        for b in 1..=3 {
            if b == 2 {
                continue
            }
            if b > a {
                break
            }
            io.write(a * 10 + b)
            io.write(\" \")
        }
    }
    io.print(\"\")
--end
",
    );
    assert_eq!(
        out,
        lines(&[
            "0",
            "1",
            "2",
            "3",
            "4",
            "6",
            "7",
            "8",
            "9",
            "1357",
            "11 21 31 33 "
        ])
    );
}

#[test]
fn return_from_inside_loops() {
    let out = output(
        "return_in_loop",
        "--init using io
first_divisor(int n) -> int {
    for d in 2..n {
        if n % d == 0 {
            return d
        }
    }
    return n
}
count_down(int n) {
    while true {
        if n == 0 {
            return
        }
        io.write(n)
        n -= 1
    }
}
--main
    io.print(first_divisor(91))
    io.print(first_divisor(97))
    count_down(3)
    io.print(\"\")
--end
",
    );
    assert_eq!(out, lines(&["7", "97", "321"]));
}

// ───────────── recursion ─────────────

#[test]
fn recursive_functions() {
    let out = output(
        "recursion",
        "--init using io
factorial(int n) -> int {
    if n <= 1 {
        return 1
    }

    return n * factorial(n - 1)
}
fib(int n) -> int {
    if n < 2 {
        return n
    }
    return fib(n - 1) + fib(n - 2)
}
gcd(int a, int b) -> int {
    if b == 0 {
        return a
    }
    return gcd(b, a % b)
}
is_even(int n) -> bool {
    if n == 0 {
        return true
    }
    return is_odd(n - 1)
}
is_odd(int n) -> bool {
    if n == 0 {
        return false
    }
    return is_even(n - 1)
}
sum_to(int n) -> int {
    if n == 0 {
        return 0
    }
    return n + sum_to(n - 1)
}
ackermann(int m, int n) -> int {
    if m == 0 {
        return n + 1
    }
    if n == 0 {
        return ackermann(m - 1, 1)
    }
    return ackermann(m - 1, ackermann(m, n - 1))
}
mix(int a, int b, int c, int d, int e, int f, int g, int h, int depth) -> int {
    if depth == 0 {
        return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h
    }
    return mix(b, c, d, e, f, g, h, a, depth - 1) + depth
}
--main
    io.print(factorial(10))
    io.print(factorial(20))
    io.print(fib(20))
    io.print(gcd(1071, 462))
    io.print(gcd(17, 5))
    io.print(is_even(10))
    io.print(is_odd(7))
    io.print(is_even(7))
    io.print(sum_to(10000))
    io.print(ackermann(2, 3))
    io.print(mix(1, 2, 3, 4, 5, 6, 7, 8, 9))
--end
",
    );
    assert_eq!(
        out,
        lines(&[
            "3628800",
            "2432902008176640000",
            "6765",
            "21",
            "1",
            "true",
            "true",
            "false",
            "50005000",
            "9",
            "221",
        ])
    );
}

#[test]
fn unbounded_recursion_is_stopped_by_the_os_guard_page() {
    // runX has no stack-overflow runtime (it would need a larger runtime); the
    // operating system's stack guard page terminates the program instead of
    // letting it corrupt memory.
    let r = build_and_run(
        "stack_overflow",
        "--init using io\nforever(int n) -> int {\n    return forever(n + 1) + 1\n}\n--main\n    io.print(\"start\")\n    io.print(forever(0))\n--end\n",
    );
    assert_eq!(r.stdout, "start\n");
    assert_ne!(r.code, 0);
    if cfg!(windows) {
        // STATUS_STACK_OVERFLOW
        assert_eq!(r.code as u32, 0xC000_00FD, "{}", r.code);
    }
}

// ───────────── globals ─────────────

#[test]
fn global_counter_example() {
    let out = output(
        "global_counter",
        "--init using io

int counter = 0

increment {
    counter += 1
}

--run increment
--run increment

--main
    io.print(counter)
--end
",
    );
    assert_eq!(out, "2\n");
}

#[test]
fn global_types_and_initializers() {
    let out = output(
        "global_types",
        "--init using io
--init using string
int base = 40
int answer = base + 2
bool verbose = !false
string name = \"runX 全域\"
int unused_global = 123
toggle {
    verbose = !verbose
    name = \"changed\"
    answer *= 2
}
--main
    io.print(answer)
    io.print(verbose)
    io.print(name)
    toggle()
    io.print(answer)
    io.print(verbose)
    io.print(name)
    io.print(string.len(name))
--end
",
    );
    assert_eq!(
        out,
        lines(&["42", "true", "runX 全域", "84", "false", "changed", "7"])
    );
}

// ───────────── diagnostics ─────────────

#[test]
fn control_flow_diagnostics_have_help() {
    let err = compile_error(
        "err_cond",
        "--init using io\n--main\n    int x = 1\n    if x {\n        io.print(x)\n    }\n--end\n",
    );
    assert!(
        err.contains("error[E0222]: mismatched types: expected `bool`, found `int`"),
        "{err}"
    );
    assert!(err.contains("--> bad.rux:4:8"), "{err}");
    assert!(
        err.contains("= help: runX never converts `int` to `bool`"),
        "{err}"
    );

    let err = compile_error("err_break", "--main\n    break\n--end\n");
    assert!(
        err.contains("error[E0223]: `break` outside of a loop"),
        "{err}"
    );
    assert!(err.contains("= help:"), "{err}");

    let err = compile_error(
        "err_paths",
        "f(int n) -> int {\n    if n > 0 {\n        return 1\n    }\n}\n--run f(1)\n",
    );
    assert!(
        err.contains(
            "error[E0219]: not all code paths in function `f` return a value of type `int`"
        ),
        "{err}"
    );

    let err = compile_error(
        "err_loopvar",
        "--main\n    for i in 0..3 {\n        i += 1\n    }\n--end\n",
    );
    assert!(
        err.contains("error[E0225]: cannot assign to loop variable `i`"),
        "{err}"
    );

    let err = compile_error(
        "err_global",
        "f -> int {\n    return 1\n}\nint x = f()\n--run f\n",
    );
    assert!(err.contains("error[E0226]"), "{err}");
    assert!(err.contains("compile-time constant"), "{err}");

    let err = compile_error("err_chain", "--main\n    bool b = 1 < 2 < 3\n--end\n");
    assert!(
        err.contains("error[E0110]: comparison operators cannot be chained"),
        "{err}"
    );
    assert!(err.contains("Could not compile `bad.rux`"), "{err}");
}

#[test]
fn json_diagnostics_for_control_flow_errors() {
    let dir = work_dir("json_diag");
    std::fs::write(
        dir.join("bad.rux"),
        "--main\n    int x = 1\n    if x {\n    }\n    continue\n--end\n",
    )
    .unwrap();
    let out = runxc_in(&dir, &["check", "bad.rux", "--message-format", "json"]);
    let stdout = text(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    let diags = v["diagnostics"].as_array().unwrap();
    let codes: Vec<&str> = diags.iter().map(|d| d["code"].as_str().unwrap()).collect();
    assert!(
        codes.contains(&"E0223") && codes.contains(&"E0222"),
        "{stdout}"
    );
    assert!(diags.iter().all(|d| d["help"].is_string()), "{stdout}");
}

#[test]
fn unreachable_code_is_a_warning() {
    let r = build_and_run(
        "unreachable",
        "--init using io\n--main\n    for i in 0..3 {\n        break\n        io.print(i)\n    }\n    io.print(\"done\")\n--end\n",
    );
    assert_eq!((r.code, r.stdout.as_str()), (0, "done\n"));
    assert!(
        r.compile_log
            .contains("warning[W0002]: unreachable code after `break`"),
        "{}",
        r.compile_log
    );
}

// ───────────── compatibility with v0.0.2 syntax ─────────────

#[test]
fn v002_features_inside_control_flow() {
    let out = output(
        "compat",
        "--init using io
--init using string
--init using shell
add(int a, int b) -> int {
    return a + b
}
hello {
    io.print(\"hello\")
}
--run hello
--run add(1, 2)
--run shell(\"exit 0\")
--main
    string s = \"abc\"
    int failures = 0
    for i in 0..3 {
        if shell(\"exit 0\") != 0 {
            failures += 1
        }
    }
    io.print(failures)
    if shell(\"exit 3\") == 3 {
        io.print(\"exit code 3\")
    }
    io.print(add(string.len(s), 4))
--end
",
    );
    assert_eq!(out, lines(&["hello", "0", "exit code 3", "7"]));
}

#[test]
fn legacy_run_block_with_control_flow() {
    let r = build_and_run(
        "legacy",
        "--init using io\n--run\n    int i = 0\n    while i < 2 {\n        io.print(i)\n        i += 1\n    }\n--end\n",
    );
    assert_eq!((r.code, r.stdout.as_str()), (0, "0\n1\n"));
    assert!(r.compile_log.contains("W0001"), "{}", r.compile_log);
}

// ───────────── size, dead code and cross targets ─────────────

fn object_symbols(name: &str, source: &str, target: &str) -> (Vec<String>, Vec<u8>) {
    let dir = work_dir(name);
    std::fs::write(dir.join("main.rux"), source).unwrap();
    let out = runxc_in(
        &dir,
        &[
            "main.rux", "--target", target, "--emit", "obj", "-o", "main.o",
        ],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let bytes = std::fs::read(dir.join("main.o")).unwrap();
    let file = object::File::parse(&*bytes).unwrap();
    let names = file
        .symbols()
        .filter_map(|s| s.name().ok().map(String::from))
        .collect();
    (names, bytes)
}

#[test]
fn unused_runtime_and_folded_code_are_not_emitted() {
    // `10 / 2` and `7 % 4` are folded: no division check, no error message
    let dir = work_dir("folded_ir");
    std::fs::write(
        dir.join("main.rux"),
        "--init using io\nunused -> bool {\n    return \"a\" == \"b\"\n}\n--main\n    io.print(10 / 2)\n    io.print(7 % 4)\n    if false {\n        unused()\n    }\n--end\n",
    )
    .unwrap();
    let out = runxc_in(&dir, &["main.rux", "--emit", "ir"]);
    let ir = text(&out.stdout);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        !ir.contains("div") && !ir.contains("rem") && !ir.contains("str.eq"),
        "{ir}"
    );
    assert!(!ir.contains("fn unused"), "{ir}");
    let (names, _) = object_symbols(
        "folded_obj",
        "--init using io\n--main\n    io.print(10 / 2)\n--end\n",
        "x86_64-linux",
    );
    assert!(
        !names
            .iter()
            .any(|n| n.contains("str_eq") || n.contains("exit")),
        "{names:?}"
    );
    // string equality pulls in exactly one helper
    let (names, _) = object_symbols(
        "str_eq_obj",
        "--init using io\n--init using string\n--main\n    string a = \"x\"\n    io.print(a == \"y\")\n--end\n",
        "x86_64-windows",
    );
    assert!(names.iter().any(|n| n == "__runx_str_eq"), "{names:?}");
}

const CONTROL_FLOW: &str = "--init using io
--init using string
int counter = 0
string label = \"n\"
fact(int n) -> int {
    if n <= 1 {
        return 1
    }
    return n * fact(n - 1)
}
bump {
    counter += 1
}
--run bump
--main
    for i in 0..=3 {
        if i % 2 == 0 && label == \"n\" {
            continue
        }
        io.print(i)
    }
    int x = 0
    while true {
        x += 1
        if x >= 3 || counter > 5 {
            break
        }
    }
    io.print(fact(x + counter))
--end
";

#[test]
fn control_flow_objects_for_all_targets() {
    for (target, format, arch) in [
        ("x86_64-windows", BinaryFormat::Coff, Architecture::X86_64),
        ("aarch64-windows", BinaryFormat::Coff, Architecture::Aarch64),
        ("x86_64-linux", BinaryFormat::Elf, Architecture::X86_64),
        ("aarch64-linux", BinaryFormat::Elf, Architecture::Aarch64),
        ("x86_64-macos", BinaryFormat::MachO, Architecture::X86_64),
        ("aarch64-macos", BinaryFormat::MachO, Architecture::Aarch64),
    ] {
        let (names, bytes) = object_symbols(&format!("cf_{target}"), CONTROL_FLOW, target);
        let file = object::File::parse(&*bytes).unwrap();
        assert_eq!(file.format(), format, "{target}");
        assert_eq!(file.architecture(), arch, "{target}");
        assert!(
            names
                .iter()
                .any(|n| n.contains("__runx_fn") && n.ends_with("_fact")),
            "{target}: {names:?}"
        );
        assert!(
            names.iter().any(|n| n.ends_with("__runx_str_eq")),
            "{target}: {names:?}"
        );
    }
}

#[test]
fn control_flow_links_for_windows_and_linux_on_both_arches() {
    let r = build_and_run("cf_native", CONTROL_FLOW);
    assert_eq!((r.code, r.stdout.as_str()), (0, "1\n3\n24\n"));
    let dir = work_dir("cf_link");
    std::fs::write(dir.join("main.rux"), CONTROL_FLOW).unwrap();
    let mut targets = vec![
        ("x86_64-linux", Architecture::X86_64),
        ("aarch64-linux", Architecture::Aarch64),
    ];
    if cfg!(windows) {
        targets.push(("x86_64-windows", Architecture::X86_64));
        targets.push(("aarch64-windows", Architecture::Aarch64));
    }
    for (target, arch) in targets {
        let out_name = format!("main-{target}.bin");
        let out = runxc_in(&dir, &["main.rux", "--target", target, "-o", &out_name]);
        let err = text(&out.stderr);
        if !out.status.success() && err.contains("no linker found") {
            eprintln!("skipping {target}: {err}");
            continue;
        }
        assert!(out.status.success(), "{target}: {err}");
        let bytes = std::fs::read(dir.join(&out_name)).unwrap();
        let file = object::File::parse(&*bytes).unwrap();
        assert_eq!(file.architecture(), arch, "{target}");
        assert_eq!(file.kind(), object::ObjectKind::Executable, "{target}");
    }
}

#[test]
fn project_with_control_flow_and_auto_run() {
    let dir = work_dir("project space dir");
    let out = runxc_in(&dir, &["new", "Loop Demo"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let root = dir.join("Loop Demo");
    let manifest = std::fs::read_to_string(root.join("runx.toml")).unwrap();
    std::fs::write(
        root.join("runx.toml"),
        manifest.replace("auto_run = false", "auto_run = true"),
    )
    .unwrap();
    let entry = root.join("main.rux");
    assert!(entry.is_file(), "{}", entry.display());
    std::fs::write(
        &entry,
        "--init using io\nint total = 0\n--main\n    for i in 1..=4 {\n        total += i\n    }\n    io.print(total)\n--end\n",
    )
    .unwrap();
    let out = runxc_in(&root, &["build"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "10\n");
}

#[test]
fn windows_executables_reserve_an_8_mib_stack() {
    use object::read::pe::{ImageNtHeaders, ImageOptionalHeader, PeFile64};
    let dir = work_dir("stack_reserve");
    std::fs::write(
        dir.join("main.rux"),
        "--init using io\nsum_to(int n) -> int {\n    if n == 0 {\n        return 0\n    }\n    return n + sum_to(n - 1)\n}\n--main\n    io.print(sum_to(50000))\n--end\n",
    )
    .unwrap();
    for target in ["x86_64-windows", "aarch64-windows"] {
        let name = format!("{target}.exe");
        let out = runxc_in(&dir, &["main.rux", "--target", target, "-o", &name]);
        let err = text(&out.stderr);
        if !out.status.success() && err.contains("no linker found") {
            eprintln!("skipping {target}: {err}");
            continue;
        }
        assert!(out.status.success(), "{target}: {err}");
        let bytes = std::fs::read(dir.join(&name)).unwrap();
        let pe = PeFile64::parse(&*bytes).unwrap();
        assert_eq!(
            pe.nt_headers().optional_header().size_of_stack_reserve(),
            8 * 1024 * 1024,
            "{target}"
        );
    }
    if cfg!(all(windows, target_arch = "x86_64")) {
        // 50 000 nested calls need more than the old 1 MiB default
        let run = run_native(&dir.join("x86_64-windows.exe"));
        assert_eq!(text(&run.stdout), "1250025000\n");
        assert_eq!(run.status.code(), Some(0));
    }
}
