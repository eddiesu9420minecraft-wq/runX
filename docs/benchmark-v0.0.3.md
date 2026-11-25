# runX benchmark

- Date: 2026-11-25 20:21
- CPU: AMD Ryzen 7 7445HS w/ Radeon 740M Graphics
- New compiler: runxc 0.0.3 (runX v0.0.3, backend: Cranelift); old compiler: runxc 0.0.2 (runX v0.0.2, backend: Cranelift)
- Rust: rustc 1.99.1 (58cf8f9c3 2026-10-13)
- All runX programs built with `-O 2`; *size-tuned Rust: `-C opt-level=z -C panic=abort -C codegen-units=1 -C lto=fat -C strip=symbols`

## Executable size (bytes, x86_64-windows)

| Program | runX v0.0.2 | runX v0.0.3 | Rust `rustc -O` | Rust size-tuned* |
| --- | ---: | ---: | ---: | ---: |
| hello | 3072 | 3072 | 130560 | 108544 |
| v002_acceptance | 5120 | 5120 | - | - |
| v003_acceptance | - | 4096 | - | - |
| factorial | - | 3072 | 131072 | 110080 |
| loop | - | 3584 | 131584 | 110080 |
| primes | - | 3584 | 131584 | 110080 |
| fib | - | 3072 | 131072 | 110080 |

## runX v0.0.3 executable size per target (bytes)

| Program | x86_64-windows | aarch64-windows | x86_64-linux | aarch64-linux |
| --- | ---: | ---: | ---: | ---: |
| hello | 3072 | 3072 | 1400 | 1400 |
| v002_acceptance | 5120 | 4608 | 2816 | 2768 |
| v003_acceptance | 4096 | 3584 | 2120 | 2072 |
| factorial | 3072 | 3072 | 1576 | 1544 |
| loop | 3584 | 3072 | 1776 | 1760 |
| primes | 3584 | 3072 | 1952 | 1904 |
| fib | 3072 | 3072 | 1584 | 1552 |

## Compile time (Windows x86_64, mean of 20 runs)

| Compile | runX v0.0.2 (ms) | runX v0.0.3 (ms) |
| --- | ---: | ---: |
| hello -> object file | 15.3 | 15.6 |
| hello -> executable (incl. link.exe) | 54.5 | 54.4 |
| v002_acceptance -> object file | 20.0 | 17.3 |
| v002_acceptance -> executable (incl. link.exe) | 59.7 | 66.3 |
| v003_acceptance -> object file | - | 17.0 |
| v003_acceptance -> executable (incl. link.exe) | - | 55.4 |
| factorial -> object file | - | 16.9 |
| factorial -> executable (incl. link.exe) | - | 55.6 |
| primes -> object file | - | 16.2 |
| primes -> executable (incl. link.exe) | - | 55.8 |
| reference: rustc -O hello.rs (one run) | | 165 |
| reference: rustc -O factorial.rs (one run) | | 164 |
| reference: rustc -O loop.rs (one run) | | 162 |
| reference: rustc -O primes.rs (one run) | | 167 |
| reference: rustc -O fib.rs (one run) | | 155 |

## Start-up and memory (Windows x86_64)

| Program | Platform | Mean start + exit (ms, 100 runs) | Peak working set (KB) |
| --- | --- | ---: | ---: |
| v002-hello-x86_64-windows | Windows x86_64 | 8.74 | 4840 |
| v003-hello-x86_64-windows | Windows x86_64 | 8.70 | 4848 |
| rust-hello | Windows x86_64 | 9.45 | 5424 |
| rustsmall-hello | Windows x86_64 | 9.92 | 5388 |

## CPU-bound programs (Windows x86_64, 7 runs each)

| Program | Output (runX = Rust) | runX v0.0.3 median (ms) | runX min | Rust -O median (ms) | Rust min | runX / Rust | runX peak WS (KB) | Rust peak WS (KB) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| primes | 78498 (match) | 118.4 | 114.7 | 99.2 | 97.3 | 1.19x | 4844 | 5440 |
| fib | 9227465 (match) | 60.9 | 59.6 | 27.2 | 25.7 | 2.24x | 4840 | 5428 |
| loop | 995335 (match) | 8.8 | 8.2 | 9.6 | 9.0 | 0.92x | 4840 | 5436 |
| factorial | 2432902008176640000 (match) | 8.6 | 7.3 | 9.5 | 8.6 | 0.91x | 4840 | 5428 |

## Linux x86_64 (WSL 2)

| Measurement (Linux x86_64, WSL 2) | Value |
| --- | ---: |
| hello v0.0.2 mean start + exit (100 runs, ms) | .632 |
| hello v0.0.3 mean start + exit (100 runs, ms) | .621 |
| /bin/true mean start + exit (reference, ms) | .969 |
| hello v0.0.2 max RSS (KB) | 392 |
| hello v0.0.3 max RSS (KB) | 392 |
| primes v0.0.3 max RSS (KB) | 392 |
| /bin/true max RSS (reference, KB) | 1600 |
| primes output / fib(35) output | 78498 / 9227465 |
| primes run time, 3 runs (ms) | 111.6, 114.3, 110.7 |
| fib(35) run time, 3 runs (ms) | 55.3, 56.9, 55.9 |

