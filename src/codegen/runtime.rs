//! 執行期：只產生程式實際用到的部分。
//!
//! | 功能 | Windows | Linux | macOS |
//! | --- | --- | --- | --- |
//! | 輸出 | kernel32 `WriteFile` | 系統呼叫 `write` | libSystem `write` |
//! | 結束 | kernel32 `ExitProcess` | 系統呼叫 `exit_group` | libSystem `exit` |
//! | Shell | kernel32 `CreateProcessW` 啟動 `%SystemRoot%\System32\cmd.exe` | 系統呼叫 `clone` + `execve("/bin/sh")` + `wait4` | libSystem `posix_spawn("/bin/sh")` + `waitpid` |
//!
//! 所有功能都直接以 Cranelift IR（或 Linux 上的手寫系統呼叫機器碼）產生，不連結 C 執行期。

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, Value, types,
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{DataId, FuncId, Linkage, Module};
use cranelift_object::object::write::{Relocation, StandardSection, Symbol, SymbolSection};
use cranelift_object::object::{self, RelocationFlags, SymbolFlags, SymbolKind, SymbolScope};
use cranelift_object::{ObjectModule, ObjectProduct};

use super::{Gen, STDERR, STDOUT, Uses, err, unreachable_after_call};
use crate::target::{Arch, Os};

const SHELL_FAIL_MSG: &[u8] = b"runX runtime error: failed to start shell\n";
pub(crate) const INDEX_MSG: &[u8] = b"runX runtime error: index out of bounds\n";
pub(crate) const NEG_SIZE_MSG: &[u8] = b"runX runtime error: negative array size\n";
pub(crate) const OOM_MSG: &[u8] = b"runX runtime error: out of memory\n";

/// 一般用途的記憶體存取旗標（已對齊、不會失敗）。
pub(crate) fn flags() -> MemFlagsData {
    MemFlagsData::trusted()
}

#[derive(Clone, Copy)]
pub(crate) struct WinConsole {
    get_cp: FuncId,
    set_cp: FuncId,
    old_cp: DataId,
}

/// Linux 上以手寫機器碼實作的函式（在 `patch_linux_stubs` 中填入）。
#[derive(Clone, Copy, Default)]
pub(crate) struct LinuxStubs {
    sys_write: Option<FuncId>,
    exit: Option<FuncId>,
    syscall: Option<FuncId>,
}

/// 執行期函式與資料；`None` 表示程式沒用到，不會產生。
#[derive(Clone, Copy, Default)]
pub(crate) struct Rt {
    pub write_all: Option<FuncId>,
    pub print_i64: Option<FuncId>,
    pub shell: Option<FuncId>,
    /// `__runx_str_eq(p1, l1, p2, l2) -> i8`
    pub str_eq: Option<FuncId>,
    pub exit_fn: Option<FuncId>,
    pub div_msg: Option<DataId>,
    pub rem_msg: Option<DataId>,
    pub newline: Option<DataId>,
    /// Linux / macOS：環境變數陣列指標（Shell 需要）
    pub envp: Option<DataId>,
    /// `__runx_alloc(size) -> ptr`: zeroed heap memory (exits on out of memory).
    pub alloc: Option<FuncId>,
    pub index_msg: Option<DataId>,
    pub neg_size_msg: Option<DataId>,
    pub oom_msg: Option<DataId>,
    console: Option<WinConsole>,
    linux: LinuxStubs,
}

impl Rt {
    /// 輸出一段常數資料。
    pub(crate) fn write_data(
        &self,
        b: &mut FunctionBuilder,
        m: &mut ObjectModule,
        fd: i64,
        data: DataId,
        len: usize,
    ) {
        let gv = m.declare_data_in_func(data, b.func);
        let ptr = b.ins().symbol_value(types::I64, gv);
        let len = b.ins().iconst(types::I64, len as i64);
        let fd = b.ins().iconst(types::I64, fd);
        let f = m.declare_func_in_func(self.write_all.expect("write_all"), b.func);
        b.ins().call(f, &[fd, ptr, len]);
    }

    /// 以 `code` 結束整個程式（不會返回）。
    pub(crate) fn exit(&self, b: &mut FunctionBuilder, m: &mut ObjectModule, code: Value) {
        let f = m.declare_func_in_func(self.exit_fn.expect("exit"), b.func);
        b.ins().call(f, &[code]);
        unreachable_after_call(b);
    }
}

fn i64c(b: &mut FunctionBuilder, v: i64) -> Value {
    b.ins().iconst(types::I64, v)
}

fn i32c(b: &mut FunctionBuilder, v: i64) -> Value {
    b.ins().iconst(types::I32, v)
}

fn slot(b: &mut FunctionBuilder, size: u32) -> Value {
    let s = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 3));
    b.ins().stack_addr(types::I64, s, 0)
}

fn call(b: &mut FunctionBuilder, m: &mut ObjectModule, f: FuncId, args: &[Value]) -> Option<Value> {
    let r = m.declare_func_in_func(f, b.func);
    let c = b.ins().call(r, args);
    b.inst_results(c).first().copied()
}

/// 依照程式用到的功能建立執行期。
pub(crate) fn build(g: &mut Gen, uses: Uses) -> Result<Rt, String> {
    let (i32t, i64t) = (types::I32, types::I64);
    let mut rt = Rt::default();
    let os = g.target.os;

    // ── 平台基本功能 ──
    match os {
        Os::Linux => {
            if uses.write_all() {
                let s = g.sig(&[i64t, i64t, i64t], &[i64t]);
                rt.linux.sys_write = Some(g.declare("__runx_sys_write", Linkage::Import, &s)?);
            }
            if uses.exit() {
                let s = g.sig(&[i32t], &[]);
                rt.linux.exit = Some(g.declare("__runx_exit", Linkage::Import, &s)?);
                rt.exit_fn = rt.linux.exit;
            }
            if uses.shell || uses.alloc {
                let s = g.sig(&[i64t; 6], &[i64t]);
                rt.linux.syscall = Some(g.declare("__runx_syscall", Linkage::Import, &s)?);
            }
        }
        Os::Windows => {
            // 有輸出（含 Shell 子程序的輸出）時，把主控台切換為 UTF-8，結束時還原。
            if uses.write_all() || uses.shell {
                rt.console = Some(WinConsole {
                    get_cp: g.import("GetConsoleOutputCP", &[], &[i32t])?,
                    set_cp: g.import("SetConsoleOutputCP", &[i32t], &[i32t])?,
                    old_cp: g.global(8)?,
                });
            }
            if uses.exit() || rt.console.is_some() {
                let exit_process = g.import("ExitProcess", &[i32t], &[])?;
                let s = g.sig(&[i32t], &[]);
                let id = g.declare("__runx_exit", Linkage::Local, &s)?;
                let console = rt.console;
                g.define(id, s, |b, m| {
                    let blk = b.create_block();
                    b.append_block_params_for_function_params(blk);
                    b.switch_to_block(blk);
                    let code = b.block_params(blk)[0];
                    if let Some(con) = console {
                        let restore = b.create_block();
                        let fin = b.create_block();
                        let gv = m.declare_data_in_func(con.old_cp, b.func);
                        let addr = b.ins().symbol_value(i64t, gv);
                        let old = b.ins().load(i32t, flags(), addr, 0);
                        b.ins().brif(old, restore, &[], fin, &[]);
                        b.switch_to_block(restore);
                        call(b, m, con.set_cp, &[old]);
                        b.ins().jump(fin, &[]);
                        b.switch_to_block(fin);
                    }
                    call(b, m, exit_process, &[code]);
                    unreachable_after_call(b);
                })?;
                rt.exit_fn = Some(id);
            }
        }
        Os::MacOs => {
            if uses.exit() {
                rt.exit_fn = Some(g.import("exit", &[i32t], &[])?);
            }
        }
    }

    // ── 資料 ──
    if uses.div {
        rt.div_msg = Some(g.data(super::DIV_ZERO_MSG)?);
    }
    if uses.rem {
        rt.rem_msg = Some(g.data(super::REM_ZERO_MSG)?);
    }
    if uses.newline {
        rt.newline = Some(g.data(b"\n")?);
    }
    if uses.shell && os != Os::Windows {
        rt.envp = Some(g.global(8)?);
    }
    if uses.alloc {
        rt.index_msg = Some(g.data(INDEX_MSG)?);
        rt.neg_size_msg = Some(g.data(NEG_SIZE_MSG)?);
        rt.oom_msg = Some(g.data(OOM_MSG)?);
    }

    // ── write_all(fd, ptr, len)：重複寫入直到寫完或出錯 ──
    if uses.write_all() {
        rt.write_all = Some(define_write_all(g, rt)?);
    }
    if uses.write_i64 {
        rt.print_i64 = Some(define_print_i64(g, rt)?);
    }
    if uses.str_eq {
        rt.str_eq = Some(define_str_eq(g)?);
    }
    if uses.alloc {
        rt.alloc = Some(define_alloc(g, rt)?);
    }
    if uses.shell {
        rt.shell = Some(match os {
            Os::Windows => define_shell_windows(g, rt)?,
            Os::Linux => define_shell_linux(g, rt)?,
            Os::MacOs => define_shell_macos(g, rt)?,
        });
    }
    Ok(rt)
}

fn define_write_all(g: &mut Gen, rt: Rt) -> Result<FuncId, String> {
    let (i32t, i64t) = (types::I32, types::I64);
    let os = g.target.os;
    let win = if os == Os::Windows {
        Some((
            g.import("GetStdHandle", &[i32t], &[i64t])?,
            g.import("WriteFile", &[i64t, i64t, i32t, i64t, i64t], &[i32t])?,
        ))
    } else {
        None
    };
    let mac_write = if os == Os::MacOs {
        Some(g.import("write", &[i32t, i64t, i64t], &[i64t])?)
    } else {
        None
    };
    let sig = g.sig(&[i64t, i64t, i64t], &[]);
    let id = g.declare("__runx_write_all", Linkage::Local, &sig)?;
    g.define(id, sig, |b, m| {
        let entry = b.create_block();
        let head = b.create_block();
        let body = b.create_block();
        let done = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.append_block_param(head, i64t);
        b.append_block_param(head, i64t);
        b.switch_to_block(entry);
        let (fd, ptr, len) = (
            b.block_params(entry)[0],
            b.block_params(entry)[1],
            b.block_params(entry)[2],
        );
        // Windows：STD_OUTPUT_HANDLE = -11、STD_ERROR_HANDLE = -12，即 -10 - fd。
        let win_state = win.map(|(get_std, _)| {
            let fd32 = b.ins().ireduce(i32t, fd);
            let neg10 = i32c(b, -10);
            let which = b.ins().isub(neg10, fd32);
            let handle = call(b, m, get_std, &[which]).unwrap();
            (handle, slot(b, 8))
        });
        b.ins().jump(head, &[ptr.into(), len.into()]);

        b.switch_to_block(head);
        let (p, n) = (b.block_params(head)[0], b.block_params(head)[1]);
        let more = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, n, 0);
        b.ins().brif(more, body, &[], done, &[]);

        b.switch_to_block(body);
        let r = match os {
            Os::Windows => {
                let (handle, written) = win_state.unwrap();
                let write_file = win.unwrap().1;
                // WriteFile 一次最多寫入 DWORD 大小，分段寫入（每段 1 GiB）。
                let cap = i64c(b, 1 << 30);
                let too_big = b.ins().icmp(IntCC::SignedGreaterThan, n, cap);
                let chunk = b.ins().select(too_big, cap, n);
                let chunk32 = b.ins().ireduce(i32t, chunk);
                let zero32 = i32c(b, 0);
                b.ins().store(flags(), zero32, written, 0);
                let null = i64c(b, 0);
                let ok = call(b, m, write_file, &[handle, p, chunk32, written, null]).unwrap();
                let w = b.ins().uload32(flags(), written, 0);
                let zero = i64c(b, 0);
                b.ins().select(ok, w, zero)
            }
            Os::Linux => call(b, m, rt.linux.sys_write.unwrap(), &[fd, p, n]).unwrap(),
            Os::MacOs => {
                let fd32 = b.ins().ireduce(i32t, fd);
                call(b, m, mac_write.unwrap(), &[fd32, p, n]).unwrap()
            }
        };
        let ok = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, r, 0);
        let p2 = b.ins().iadd(p, r);
        let n2 = b.ins().isub(n, r);
        b.ins().brif(ok, head, &[p2.into(), n2.into()], done, &[]);

        b.switch_to_block(done);
        b.ins().return_(&[]);
    })?;
    Ok(id)
}

/// `__runx_alloc(size) -> ptr`: zero-filled memory that lives until the program
/// ends (runX never frees; arrays grow by allocating a larger block).
///
/// - Windows: `HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, size)`.
/// - Linux: a bump allocator over 1 MiB (or larger) `mmap` chunks (no libc).
/// - macOS: `calloc(1, size)`.
fn define_alloc(g: &mut Gen, rt: Rt) -> Result<FuncId, String> {
    let i64t = types::I64;
    let os = g.target.os;
    let arch = g.target.arch;
    let win = if os == Os::Windows {
        Some((
            g.import("GetProcessHeap", &[], &[i64t])?,
            g.import("HeapAlloc", &[i64t, types::I32, i64t], &[i64t])?,
        ))
    } else {
        None
    };
    let calloc = if os == Os::MacOs {
        Some(g.import("calloc", &[i64t, i64t], &[i64t])?)
    } else {
        None
    };
    // Linux arena state: [next, end].
    let arena = if os == Os::Linux {
        Some(g.global(16)?)
    } else {
        None
    };
    let oom = g.data(OOM_MSG)?;
    let sig = g.sig(&[i64t], &[i64t]);
    let id = g.declare("__runx_alloc", Linkage::Local, &sig)?;
    g.define(id, sig, |b, m| {
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let size = b.block_params(entry)[0];
        // Round up to 16 bytes, at least 16.
        let s15 = b.ins().iadd_imm_s(size, 15);
        let mask = i64c(b, -16);
        let rounded = b.ins().band(s15, mask);
        let min = i64c(b, 16);
        let small = b.ins().icmp(IntCC::SignedLessThan, rounded, min);
        let size = b.ins().select(small, min, rounded);
        let ptr = match os {
            Os::Windows => {
                let (heap_f, alloc_f) = win.unwrap();
                let heap = call(b, m, heap_f, &[]).unwrap();
                let zero_flag = i32c(b, 8); // HEAP_ZERO_MEMORY
                call(b, m, alloc_f, &[heap, zero_flag, size]).unwrap()
            }
            Os::MacOs => {
                let one = i64c(b, 1);
                call(b, m, calloc.unwrap(), &[one, size]).unwrap()
            }
            Os::Linux => {
                let gv = m.declare_data_in_func(arena.unwrap(), b.func);
                let st = b.ins().symbol_value(i64t, gv);
                let next = b.ins().load(i64t, flags(), st, 0);
                let end = b.ins().load(i64t, flags(), st, 8);
                let after = b.ins().iadd(next, size);
                let fits = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, after, end);
                let have = b.ins().icmp_imm_s(IntCC::NotEqual, next, 0);
                let ok = b.ins().band(fits, have);
                let fast = b.create_block();
                let slow = b.create_block();
                let done = b.create_block();
                b.append_block_param(done, i64t);
                b.ins().brif(ok, fast, &[], slow, &[]);
                b.switch_to_block(fast);
                b.ins().store(flags(), after, st, 0);
                b.ins().jump(done, &[next.into()]);
                b.switch_to_block(slow);
                // New chunk: max(size, 1 MiB), anonymous private read/write mapping.
                let mib = i64c(b, 1 << 20);
                let big = b.ins().icmp(IntCC::SignedGreaterThan, size, mib);
                let chunk = b.ins().select(big, size, mib);
                let nr = i64c(b, if arch == Arch::X86_64 { 9 } else { 222 });
                let z = i64c(b, 0);
                let prot = i64c(b, 3);
                let mflags = i64c(b, 0x22); // MAP_PRIVATE | MAP_ANONYMOUS
                // `__runx_syscall` forwards five arguments; the sixth register (the
                // offset) keeps the fifth value. Linux ignores the fd of an anonymous
                // mapping, so passing 0 makes the offset 0 too.
                let fd = i64c(b, 0);
                let p = call(
                    b,
                    m,
                    rt.linux.syscall.unwrap(),
                    &[nr, z, chunk, prot, mflags, fd],
                )
                .unwrap();
                // Errors are -4095..-1.
                let bad = b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, p, -4096);
                let zero = i64c(b, 0);
                let p = b.ins().select(bad, zero, p);
                let rest = b.ins().iadd(p, size);
                let cend = b.ins().iadd(p, chunk);
                b.ins().store(flags(), rest, st, 0);
                b.ins().store(flags(), cend, st, 8);
                b.ins().jump(done, &[p.into()]);
                b.switch_to_block(done);
                b.block_params(done)[0]
            }
        };
        let fail = b.create_block();
        let ok = b.create_block();
        b.ins().brif(ptr, ok, &[], fail, &[]);
        b.switch_to_block(fail);
        rt.write_data(b, m, STDERR, oom, OOM_MSG.len());
        let one = i32c(b, 1);
        rt.exit(b, m, one);
        b.switch_to_block(ok);
        b.ins().return_(&[ptr]);
    })?;
    Ok(id)
}

/// `__runx_str_eq(p1, l1, p2, l2) -> i8`: byte-wise string equality.
///
/// Equal lengths are required first; the bytes are then compared one by one
/// (the same address with the same length is equal without looking at the bytes).
fn define_str_eq(g: &mut Gen) -> Result<FuncId, String> {
    let (i8t, i64t) = (types::I8, types::I64);
    let sig = g.sig(&[i64t; 4], &[i8t]);
    let id = g.declare("__runx_str_eq", Linkage::Local, &sig)?;
    g.define(id, sig, |b, _m| {
        let entry = b.create_block();
        let cmp_bytes = b.create_block();
        let head = b.create_block();
        let body = b.create_block();
        let yes = b.create_block();
        let no = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.append_block_param(head, i64t);
        b.switch_to_block(entry);
        let p = b.block_params(entry).to_vec();
        let (p1, l1, p2, l2) = (p[0], p[1], p[2], p[3]);
        let same_len = b.ins().icmp(IntCC::Equal, l1, l2);
        b.ins().brif(same_len, cmp_bytes, &[], no, &[]);

        b.switch_to_block(cmp_bytes);
        let same_ptr = b.ins().icmp(IntCC::Equal, p1, p2);
        let zero = i64c(b, 0);
        b.ins().brif(same_ptr, yes, &[], head, &[zero.into()]);

        b.switch_to_block(head);
        let i = b.block_params(head)[0];
        let more = b.ins().icmp(IntCC::UnsignedLessThan, i, l1);
        b.ins().brif(more, body, &[], yes, &[]);

        b.switch_to_block(body);
        let a1 = b.ins().iadd(p1, i);
        let a2 = b.ins().iadd(p2, i);
        let c1 = b.ins().uload8(i64t, flags(), a1, 0);
        let c2 = b.ins().uload8(i64t, flags(), a2, 0);
        let eq = b.ins().icmp(IntCC::Equal, c1, c2);
        let next = b.ins().iadd_imm_s(i, 1);
        b.ins().brif(eq, head, &[next.into()], no, &[]);

        b.switch_to_block(yes);
        let one = b.ins().iconst(i8t, 1);
        b.ins().return_(&[one]);
        b.switch_to_block(no);
        let zero8 = b.ins().iconst(i8t, 0);
        b.ins().return_(&[zero8]);
    })?;
    Ok(id)
}

/// print_i64(value, newline)：轉成十進位字串後輸出。
fn define_print_i64(g: &mut Gen, rt: Rt) -> Result<FuncId, String> {
    let i64t = types::I64;
    let sig = g.sig(&[i64t, i64t], &[]);
    let id = g.declare("__runx_print_i64", Linkage::Local, &sig)?;
    let write_all = rt.write_all.unwrap();
    g.define(id, sig, |b, m| {
        const BUF: i64 = 32;
        let entry = b.create_block();
        let digit = b.create_block();
        let sign = b.create_block();
        let minus = b.create_block();
        let out = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.append_block_param(digit, i64t); // 剩餘數值（無號）
        b.append_block_param(digit, i64t); // 目前寫入位置
        b.append_block_param(sign, i64t);
        b.append_block_param(out, i64t);

        b.switch_to_block(entry);
        let (v, nl) = (b.block_params(entry)[0], b.block_params(entry)[1]);
        let buf = slot(b, BUF as u32);
        let newline = i64c(b, b'\n' as i64);
        b.ins().istore8(flags(), newline, buf, (BUF - 1) as i32);
        let is_neg = b.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
        let negated = b.ins().ineg(v); // 對 i64 最小值也能得到正確的無號絕對值
        let mag = b.ins().select(is_neg, negated, v);
        let end = i64c(b, BUF);
        let nl_flag = b.ins().icmp_imm_s(IntCC::NotEqual, nl, 0);
        let one = i64c(b, 1);
        let zero = i64c(b, 0);
        let nl_len = b.ins().select(nl_flag, one, zero);
        let start = b.ins().isub(end, nl_len);
        b.ins().jump(digit, &[mag.into(), start.into()]);

        b.switch_to_block(digit);
        let (rest, pos) = (b.block_params(digit)[0], b.block_params(digit)[1]);
        let pos1 = b.ins().iadd_imm_s(pos, -1);
        let d = b.ins().urem_imm_u(rest, 10);
        let ch = b.ins().iadd_imm_s(d, b'0' as i64);
        let addr = b.ins().iadd(buf, pos1);
        b.ins().istore8(flags(), ch, addr, 0);
        let q = b.ins().udiv_imm_u(rest, 10);
        b.ins()
            .brif(q, digit, &[q.into(), pos1.into()], sign, &[pos1.into()]);

        b.switch_to_block(sign);
        let pos = b.block_params(sign)[0];
        b.ins().brif(is_neg, minus, &[], out, &[pos.into()]);

        b.switch_to_block(minus);
        let pos1 = b.ins().iadd_imm_s(pos, -1);
        let dash = i64c(b, b'-' as i64);
        let addr = b.ins().iadd(buf, pos1);
        b.ins().istore8(flags(), dash, addr, 0);
        b.ins().jump(out, &[pos1.into()]);

        b.switch_to_block(out);
        let pos = b.block_params(out)[0];
        let ptr = b.ins().iadd(buf, pos);
        let len = b.ins().isub(end, pos);
        let fd = i64c(b, STDOUT);
        call(b, m, write_all, &[fd, ptr, len]);
        b.ins().return_(&[]);
    })?;
    Ok(id)
}

/// 把一串 UTF-16 字元（常數）寫到 `base + offset`。
fn store_utf16(b: &mut FunctionBuilder, base: Value, offset: i32, text: &str) {
    for (i, unit) in text.encode_utf16().enumerate() {
        let v = i32c(b, unit as i64);
        b.ins().istore16(flags(), v, base, offset + 2 * i as i32);
    }
}

/// Windows：`__runx_shell(ptr, len) -> i64`
///
/// 以 `CreateProcessW` 啟動 `<GetSystemDirectoryW>\cmd.exe /d /s /c "<指令>"`，
/// 指令先以 `MultiByteToWideChar(CP_UTF8)` 轉成 UTF-16，因此支援 Unicode 指令與路徑。
/// 子程序繼承標準輸入／輸出／錯誤，以 `WaitForSingleObject` 等待結束並回傳結束碼；啟動失敗回傳 -1。
fn define_shell_windows(g: &mut Gen, rt: Rt) -> Result<FuncId, String> {
    let (i32t, i64t) = (types::I32, types::I64);
    let get_sysdir = g.import("GetSystemDirectoryW", &[i64t, i32t], &[i32t])?;
    let mbtowc = g.import(
        "MultiByteToWideChar",
        &[i32t, i32t, i64t, i32t, i64t, i32t],
        &[i32t],
    )?;
    let get_heap = g.import("GetProcessHeap", &[], &[i64t])?;
    let heap_alloc = g.import("HeapAlloc", &[i64t, i32t, i64t], &[i64t])?;
    let heap_free = g.import("HeapFree", &[i64t, i32t, i64t], &[i32t])?;
    let create_process = g.import(
        "CreateProcessW",
        &[i64t, i64t, i64t, i64t, i32t, i32t, i64t, i64t, i64t, i64t],
        &[i32t],
    )?;
    let wait = g.import("WaitForSingleObject", &[i64t, i32t], &[i32t])?;
    let exit_code = g.import("GetExitCodeProcess", &[i64t, i64t], &[i32t])?;
    let close = g.import("CloseHandle", &[i64t], &[i32t])?;
    let get_std = g.import("GetStdHandle", &[i32t], &[i64t])?;
    let fail_msg = g.data(SHELL_FAIL_MSG)?;
    let write_all = rt.write_all.unwrap();

    const PREFIX: &str = "cmd.exe /d /s /c \"";
    const PREFIX_LEN: i64 = 18; // UTF-16 字元數
    debug_assert_eq!(PREFIX.encode_utf16().count() as i64, PREFIX_LEN);

    let sig = g.sig(&[i64t, i64t], &[i64t]);
    let id = g.declare("__runx_shell", Linkage::Local, &sig)?;
    g.define(id, sig, |b, m| {
        let entry = b.create_block();
        let have_dir = b.create_block();
        let have_buf = b.create_block();
        let started = b.create_block();
        let fail_free = b.create_block();
        let fail = b.create_block();
        b.append_block_params_for_function_params(entry);

        b.switch_to_block(entry);
        let (ptr, len) = (b.block_params(entry)[0], b.block_params(entry)[1]);
        // 1. 應用程式路徑：<系統目錄>\cmd.exe（不經過 PATH 搜尋，避免執行到目前目錄中的同名程式）
        let app = slot(b, 528);
        let cap = i32c(b, 250);
        let n = call(b, m, get_sysdir, &[app, cap]).unwrap();
        let nonzero = b.ins().icmp_imm_s(IntCC::NotEqual, n, 0);
        let fits = b.ins().icmp_imm_u(IntCC::UnsignedLessThan, n, 250);
        let ok = b.ins().band(nonzero, fits);
        b.ins().brif(ok, have_dir, &[], fail, &[]);

        b.switch_to_block(have_dir);
        let n64 = b.ins().uextend(i64t, n);
        let off = b.ins().imul_imm_s(n64, 2);
        let tail = b.ins().iadd(app, off);
        store_utf16(b, tail, 0, "\\cmd.exe\0");
        // 2. 指令轉成 UTF-16
        let len32 = b.ins().ireduce(i32t, len);
        let cp_utf8 = i32c(b, 65001);
        let zero32 = i32c(b, 0);
        let null = i64c(b, 0);
        let wlen = call(b, m, mbtowc, &[cp_utf8, zero32, ptr, len32, null, zero32]).unwrap();
        let wlen64 = b.ins().sextend(i64t, wlen);
        let total = b.ins().iadd_imm_s(wlen64, PREFIX_LEN + 2);
        let bytes = b.ins().imul_imm_s(total, 2);
        let heap = call(b, m, get_heap, &[]).unwrap();
        let buf = call(b, m, heap_alloc, &[heap, zero32, bytes]).unwrap();
        let bad_conv = {
            let z = b.ins().icmp_imm_s(IntCC::Equal, wlen, 0);
            let nz = b.ins().icmp_imm_s(IntCC::NotEqual, len, 0);
            b.ins().band(z, nz)
        };
        let no_buf = b.ins().icmp_imm_s(IntCC::Equal, buf, 0);
        let bad = b.ins().bor(bad_conv, no_buf);
        b.ins().brif(bad, fail, &[], have_buf, &[]);

        b.switch_to_block(have_buf);
        store_utf16(b, buf, 0, PREFIX);
        let dst = b.ins().iadd_imm_s(buf, 2 * PREFIX_LEN);
        call(b, m, mbtowc, &[cp_utf8, zero32, ptr, len32, dst, wlen]);
        let woff = b.ins().imul_imm_s(wlen64, 2);
        let end = b.ins().iadd(dst, woff);
        store_utf16(b, end, 0, "\"\0");
        // 3. STARTUPINFOW（104 位元組）：繼承標準輸入／輸出／錯誤
        let si = slot(b, 104);
        let z64 = i64c(b, 0);
        for off in (0..104).step_by(8) {
            b.ins().store(flags(), z64, si, off);
        }
        let cb = i32c(b, 104);
        b.ins().store(flags(), cb, si, 0);
        let use_std = i32c(b, 0x100); // STARTF_USESTDHANDLES
        b.ins().store(flags(), use_std, si, 60);
        for (which, off) in [(-10, 80), (-11, 88), (-12, 96)] {
            let w = i32c(b, which);
            let h = call(b, m, get_std, &[w]).unwrap();
            b.ins().store(flags(), h, si, off);
        }
        let pi = slot(b, 24);
        for off in [0, 8, 16] {
            b.ins().store(flags(), z64, pi, off);
        }
        let inherit = i32c(b, 1);
        let created = call(
            b,
            m,
            create_process,
            &[app, buf, null, null, inherit, zero32, null, null, si, pi],
        )
        .unwrap();
        b.ins().brif(created, started, &[], fail_free, &[]);

        b.switch_to_block(started);
        let process = b.ins().load(i64t, flags(), pi, 0);
        let thread = b.ins().load(i64t, flags(), pi, 8);
        let infinite = i32c(b, -1);
        call(b, m, wait, &[process, infinite]);
        let code_slot = slot(b, 8);
        b.ins().store(flags(), zero32, code_slot, 0);
        call(b, m, exit_code, &[process, code_slot]);
        call(b, m, close, &[thread]);
        call(b, m, close, &[process]);
        call(b, m, heap_free, &[heap, zero32, buf]);
        let code = b.ins().uload32(flags(), code_slot, 0);
        b.ins().return_(&[code]);

        b.switch_to_block(fail_free);
        call(b, m, heap_free, &[heap, zero32, buf]);
        b.ins().jump(fail, &[]);

        b.switch_to_block(fail);
        rt_write_fail(b, m, write_all, fail_msg);
        let minus1 = i64c(b, -1);
        b.ins().return_(&[minus1]);
    })?;
    Ok(id)
}

fn rt_write_fail(b: &mut FunctionBuilder, m: &mut ObjectModule, write_all: FuncId, msg: DataId) {
    let gv = m.declare_data_in_func(msg, b.func);
    let ptr = b.ins().symbol_value(types::I64, gv);
    let len = i64c(b, SHELL_FAIL_MSG.len() as i64);
    let fd = i64c(b, STDERR);
    call(b, m, write_all, &[fd, ptr, len]);
}

/// 把 wait 狀態轉成結束碼：正常結束取低 8 位元，被訊號終止則為 128 + 訊號編號。
fn decode_wait_status(b: &mut FunctionBuilder, status: Value) -> Value {
    let sig = b.ins().band_imm_u(status, 0x7f);
    let code = b.ins().ushr_imm_u(status, 8);
    let code = b.ins().band_imm_u(code, 0xff);
    let signaled = b.ins().iadd_imm_s(sig, 128);
    let exited = b.ins().icmp_imm_s(IntCC::Equal, sig, 0);
    b.ins().select(exited, code, signaled)
}

/// Linux 系統呼叫編號。
struct Nr {
    clone: i64,
    execve: i64,
    wait4: i64,
    exit_group: i64,
}

fn linux_nr(arch: Arch) -> Nr {
    match arch {
        Arch::X86_64 => Nr {
            clone: 56,
            execve: 59,
            wait4: 61,
            exit_group: 231,
        },
        Arch::Aarch64 => Nr {
            clone: 220,
            execve: 221,
            wait4: 260,
            exit_group: 94,
        },
    }
}

/// Linux：`__runx_shell(ptr, len) -> i64`
///
/// 以 `clone(SIGCHLD)`（等同 fork）建立子程序，子程序 `execve("/bin/sh", ["sh", "-c", 指令], envp)`；
/// 父程序以 `wait4` 等待（遇到 EINTR 會重試）。runX 字串一律以 NUL 結尾，可直接傳給 execve。
fn define_shell_linux(g: &mut Gen, rt: Rt) -> Result<FuncId, String> {
    let i64t = types::I64;
    let nr = linux_nr(g.target.arch);
    let syscall = rt.linux.syscall.unwrap();
    let bin_sh = g.data(b"/bin/sh")?;
    let arg0 = g.data(b"sh")?;
    let arg1 = g.data(b"-c")?;
    let fail_msg = g.data(SHELL_FAIL_MSG)?;
    let envp = rt.envp.unwrap();
    let write_all = rt.write_all.unwrap();

    let sig = g.sig(&[i64t, i64t], &[i64t]);
    let id = g.declare("__runx_shell", Linkage::Local, &sig)?;
    g.define(id, sig, |b, m| {
        let entry = b.create_block();
        let forked = b.create_block();
        let child = b.create_block();
        let parent = b.create_block();
        let wait = b.create_block();
        let waited = b.create_block();
        let got = b.create_block();
        let fail = b.create_block();
        b.append_block_params_for_function_params(entry);

        b.switch_to_block(entry);
        let ptr = b.block_params(entry)[0];
        let addr_of = |b: &mut FunctionBuilder, m: &mut ObjectModule, d: DataId| {
            let gv = m.declare_data_in_func(d, b.func);
            b.ins().symbol_value(i64t, gv)
        };
        let argv = slot(b, 32);
        let a0 = addr_of(b, m, arg0);
        let a1 = addr_of(b, m, arg1);
        let z = i64c(b, 0);
        b.ins().store(flags(), a0, argv, 0);
        b.ins().store(flags(), a1, argv, 8);
        b.ins().store(flags(), ptr, argv, 16);
        b.ins().store(flags(), z, argv, 24);
        let path = addr_of(b, m, bin_sh);
        let status = slot(b, 8);
        b.ins().store(flags(), z, status, 0);
        let n_clone = i64c(b, nr.clone);
        let sigchld = i64c(b, 17);
        let pid = call(b, m, syscall, &[n_clone, sigchld, z, z, z, z]).unwrap();
        let failed = b.ins().icmp_imm_s(IntCC::SignedLessThan, pid, 0);
        b.ins().brif(failed, fail, &[], forked, &[]);

        b.switch_to_block(forked);
        b.ins().brif(pid, parent, &[], child, &[]);

        // 子程序：execve 成功就不會返回；失敗則以 127 結束。
        b.switch_to_block(child);
        let gv = m.declare_data_in_func(envp, b.func);
        let envp_addr = b.ins().symbol_value(i64t, gv);
        let env = b.ins().load(i64t, flags(), envp_addr, 0);
        let n_exec = i64c(b, nr.execve);
        call(b, m, syscall, &[n_exec, path, argv, env, z, z]);
        let n_exit = i64c(b, nr.exit_group);
        let c127 = i64c(b, 127);
        call(b, m, syscall, &[n_exit, c127, z, z, z, z]);
        unreachable_after_call(b);

        b.switch_to_block(parent);
        b.ins().jump(wait, &[]);

        b.switch_to_block(wait);
        let n_wait = i64c(b, nr.wait4);
        let r = call(b, m, syscall, &[n_wait, pid, status, z, z, z]).unwrap();
        let eintr = b.ins().icmp_imm_s(IntCC::Equal, r, -4);
        b.ins().brif(eintr, wait, &[], waited, &[]);

        b.switch_to_block(waited);
        let bad = b.ins().icmp_imm_s(IntCC::SignedLessThan, r, 0);
        b.ins().brif(bad, fail, &[], got, &[]);

        b.switch_to_block(got);
        let st = b.ins().uload32(flags(), status, 0);
        let code = decode_wait_status(b, st);
        b.ins().return_(&[code]);

        b.switch_to_block(fail);
        rt_write_fail(b, m, write_all, fail_msg);
        let minus1 = i64c(b, -1);
        b.ins().return_(&[minus1]);
    })?;
    Ok(id)
}

/// macOS：`__runx_shell(ptr, len) -> i64`，以 libSystem 的 `posix_spawn` 啟動 `/bin/sh -c` 並 `waitpid`。
fn define_shell_macos(g: &mut Gen, rt: Rt) -> Result<FuncId, String> {
    let (i32t, i64t) = (types::I32, types::I64);
    let spawn = g.import(
        "posix_spawn",
        &[i64t, i64t, i64t, i64t, i64t, i64t],
        &[i32t],
    )?;
    let waitpid = g.import("waitpid", &[i32t, i64t, i32t], &[i32t])?;
    let bin_sh = g.data(b"/bin/sh")?;
    let arg0 = g.data(b"sh")?;
    let arg1 = g.data(b"-c")?;
    let fail_msg = g.data(SHELL_FAIL_MSG)?;
    let envp = rt.envp.unwrap();
    let write_all = rt.write_all.unwrap();

    let sig = g.sig(&[i64t, i64t], &[i64t]);
    let id = g.declare("__runx_shell", Linkage::Local, &sig)?;
    g.define(id, sig, |b, m| {
        let entry = b.create_block();
        let spawned = b.create_block();
        let got = b.create_block();
        let fail = b.create_block();
        b.append_block_params_for_function_params(entry);

        b.switch_to_block(entry);
        let ptr = b.block_params(entry)[0];
        let addr_of = |b: &mut FunctionBuilder, m: &mut ObjectModule, d: DataId| {
            let gv = m.declare_data_in_func(d, b.func);
            b.ins().symbol_value(i64t, gv)
        };
        let argv = slot(b, 32);
        let a0 = addr_of(b, m, arg0);
        let a1 = addr_of(b, m, arg1);
        let z = i64c(b, 0);
        b.ins().store(flags(), a0, argv, 0);
        b.ins().store(flags(), a1, argv, 8);
        b.ins().store(flags(), ptr, argv, 16);
        b.ins().store(flags(), z, argv, 24);
        let path = addr_of(b, m, bin_sh);
        let envp_addr = addr_of(b, m, envp);
        let env = b.ins().load(i64t, flags(), envp_addr, 0);
        let pid_slot = slot(b, 8);
        b.ins().store(flags(), z, pid_slot, 0);
        let r = call(b, m, spawn, &[pid_slot, path, z, z, argv, env]).unwrap();
        b.ins().brif(r, fail, &[], spawned, &[]);

        b.switch_to_block(spawned);
        let pid = b.ins().load(i32t, flags(), pid_slot, 0);
        let status = slot(b, 8);
        b.ins().store(flags(), z, status, 0);
        let zero32 = i32c(b, 0);
        let w = call(b, m, waitpid, &[pid, status, zero32]).unwrap();
        let bad = b.ins().icmp_imm_s(IntCC::SignedLessThan, w, 0);
        b.ins().brif(bad, fail, &[], got, &[]);

        b.switch_to_block(got);
        let st = b.ins().uload32(flags(), status, 0);
        let code = decode_wait_status(b, st);
        b.ins().return_(&[code]);

        b.switch_to_block(fail);
        rt_write_fail(b, m, write_all, fail_msg);
        let minus1 = i64c(b, -1);
        b.ins().return_(&[minus1]);
    })?;
    Ok(id)
}

/// 作業系統進入點（Linux 的 `_start` 是手寫機器碼，見 `patch_linux_stubs`）。
pub(crate) fn entry(g: &mut Gen, rt: Rt, main: FuncId) -> Result<(), String> {
    let (i32t, i64t) = (types::I32, types::I64);
    match g.target.os {
        Os::Linux => Ok(()),
        Os::Windows => {
            let exit_process = g.import("ExitProcess", &[i32t], &[])?;
            let sig = g.sig(&[], &[]);
            let id = g.declare(super::entry_symbol(&g.target), Linkage::Export, &sig)?;
            g.define(id, sig, |b, m| {
                let blk = b.create_block();
                b.switch_to_block(blk);
                if let Some(con) = rt.console {
                    let old = call(b, m, con.get_cp, &[]).unwrap();
                    let gv = m.declare_data_in_func(con.old_cp, b.func);
                    let addr = b.ins().symbol_value(i64t, gv);
                    b.ins().store(flags(), old, addr, 0);
                    let utf8 = i32c(b, 65001);
                    call(b, m, con.set_cp, &[utf8]);
                }
                let zero = i64c(b, 0);
                let code = call(b, m, main, &[zero]).unwrap();
                call(b, m, rt.exit_fn.unwrap_or(exit_process), &[code]);
                b.ins().return_(&[]);
            })
            .map(|_| ())
        }
        Os::MacOs => {
            let sig = g.sig(&[i32t, i64t, i64t], &[i32t]);
            let id = g.declare(super::entry_symbol(&g.target), Linkage::Export, &sig)?;
            g.define(id, sig, |b, m| {
                let blk = b.create_block();
                b.append_block_params_for_function_params(blk);
                b.switch_to_block(blk);
                let envp = b.block_params(blk)[2];
                let code = call(b, m, main, &[envp]).unwrap();
                b.ins().return_(&[code]);
            })
            .map(|_| ())
        }
    }
}

/// Linux 手寫機器碼：`_start`、`write`、`exit_group` 與通用 `syscall`。
struct LinuxCode {
    start: Vec<u8>,
    /// `_start` 中 call 指令的重定位位置、型別與 addend
    call_off: u64,
    r_type: object::elf::RelocationType,
    addend: i64,
    sys_write: Vec<u8>,
    exit: Vec<u8>,
    syscall: Vec<u8>,
}

fn linux_code(arch: Arch) -> LinuxCode {
    let words = |w: &[u32]| w.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    match arch {
        Arch::X86_64 => LinuxCode {
            // xor ebp,ebp ; mov rdi,rsp ; and rsp,-16 ; call runx_main ; mov edi,eax ; mov eax,231 ; syscall ; hlt
            start: vec![
                0x31, 0xED, 0x48, 0x89, 0xE7, 0x48, 0x83, 0xE4, 0xF0, 0xE8, 0, 0, 0, 0, 0x89, 0xC7,
                0xB8, 231, 0, 0, 0, 0x0F, 0x05, 0xF4,
            ],
            call_off: 10,
            r_type: object::elf::R_X86_64_PLT32,
            addend: -4,
            // mov eax, 1 (SYS_write) ; syscall ; ret      （fd/ptr/len 已依 SysV 位於 rdi/rsi/rdx）
            sys_write: vec![0xB8, 1, 0, 0, 0, 0x0F, 0x05, 0xC3],
            // mov eax, 231 (SYS_exit_group) ; syscall ; hlt
            exit: vec![0xB8, 231, 0, 0, 0, 0x0F, 0x05, 0xF4],
            // syscall(nr, a1..a5)：mov rax,rdi ; mov rdi,rsi ; mov rsi,rdx ; mov rdx,rcx ; mov r10,r8 ; mov r8,r9 ; syscall ; ret
            syscall: vec![
                0x48, 0x89, 0xF8, 0x48, 0x89, 0xF7, 0x48, 0x89, 0xD6, 0x48, 0x89, 0xCA, 0x4D, 0x89,
                0xC2, 0x4D, 0x89, 0xC8, 0x0F, 0x05, 0xC3,
            ],
        },
        Arch::Aarch64 => LinuxCode {
            // mov x0, sp ; mov x29, xzr ; bl runx_main ; mov x8, #94 ; svc #0 ; brk #0   （x0 即結束碼）
            start: words(&[
                0x9100_03E0,
                0xAA1F_03FD,
                0x9400_0000,
                0xD280_0BC8,
                0xD400_0001,
                0xD420_0000,
            ]),
            call_off: 8,
            r_type: object::elf::R_AARCH64_CALL26,
            addend: 0,
            // mov x8, #64 (write) ; svc #0 ; ret
            sys_write: words(&[0xD280_0808, 0xD400_0001, 0xD65F_03C0]),
            // mov x8, #94 (exit_group) ; svc #0 ; brk #0
            exit: words(&[0xD280_0BC8, 0xD400_0001, 0xD420_0000]),
            // syscall(nr, a1..a5)：mov x8,x0 ; mov x0,x1 ; mov x1,x2 ; mov x2,x3 ; mov x3,x4 ; mov x4,x5 ; svc #0 ; ret
            syscall: words(&[
                0xAA00_03E8,
                0xAA01_03E0,
                0xAA02_03E1,
                0xAA03_03E2,
                0xAA04_03E3,
                0xAA05_03E4,
                0xD400_0001,
                0xD65F_03C0,
            ]),
        },
    }
}

/// 將 Linux 的手寫機器碼寫入 `.text`，並把對應的未定義符號改為已定義。
pub(crate) fn patch_linux_stubs(
    product: &mut ObjectProduct,
    arch: Arch,
    rt: Rt,
    main: FuncId,
) -> Result<(), String> {
    let code = linux_code(arch);
    let sym_of = |id: FuncId| {
        product.functions[id]
            .map(|(s, _)| s)
            .ok_or_else(|| "symbol not found".to_string())
    };
    let main_sym = sym_of(main)?;
    let mut stubs = Vec::new();
    for (id, bytes) in [
        (rt.linux.sys_write, &code.sys_write),
        (rt.linux.exit, &code.exit),
        (rt.linux.syscall, &code.syscall),
    ] {
        if let Some(id) = id {
            stubs.push((sym_of(id)?, bytes));
        }
    }
    let obj = &mut product.object;
    let text = obj.section_id(StandardSection::Text);
    for (sym, bytes) in stubs {
        let off = obj.append_section_data(text, bytes, 16);
        let s = obj.symbol_mut(sym);
        s.kind = SymbolKind::Text;
        s.scope = SymbolScope::Compilation;
        obj.set_symbol_data(sym, text, off, bytes.len() as u64);
    }
    let off = obj.append_section_data(text, &code.start, 16);
    obj.add_symbol(Symbol {
        name: b"_start".to_vec(),
        value: off,
        size: code.start.len() as u64,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(text),
        flags: SymbolFlags::None,
    });
    obj.add_relocation(
        text,
        Relocation {
            offset: off + code.call_off,
            symbol: main_sym,
            addend: code.addend,
            flags: RelocationFlags::Elf {
                r_type: code.r_type,
            },
        },
    )
    .map_err(err("failed to add relocation"))?;
    Ok(())
}
