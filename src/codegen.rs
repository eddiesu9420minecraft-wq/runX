//! 原生程式碼產生：runX IR → Cranelift IR → 目的檔（COFF / ELF / Mach-O）。
//!
//! 產生的程式不依賴 C 執行期：
//! - Windows：直接呼叫 kernel32（GetStdHandle / WriteFile / ExitProcess）。
//! - Linux：內嵌幾段手寫的系統呼叫機器碼（write / exit_group / _start），可靜態連結。
//! - macOS：系統呼叫介面不穩定，因此透過 libSystem 的 `write` / `exit`。

use std::collections::HashMap;
use std::str::FromStr;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AbiParam, Function, GlobalValueData, InstBuilder, MemFlagsData, Signature, StackSlotData,
    StackSlotKind, TrapCode, UserFuncName, Value, types,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, isa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module, default_libcall_names};
use cranelift_object::object::write::{Relocation, StandardSection, Symbol, SymbolSection};
use cranelift_object::object::{self, RelocationFlags, SymbolFlags, SymbolKind, SymbolScope};
use cranelift_object::{ObjectBuilder, ObjectModule};
use target_lexicon::Triple;

use crate::ir::{Inst, IrBinOp, IrModule, IrType, VReg};
use crate::target::{Arch, Os, Target};

/// 各平台執行檔的進入點符號名稱。
pub fn entry_symbol(target: &Target) -> &'static str {
    match target.os {
        Os::Windows => "runx_entry",
        Os::Linux => "_start",
        Os::MacOs => "main",
    }
}

const STDOUT: i64 = 1;
const STDERR: i64 = 2;
const DIV_ZERO_MSG: &[u8] = b"runX runtime error: division by zero\n";

/// 執行期輔助函式的 ID（皆由本模組產生）。
#[derive(Clone, Copy)]
struct Runtime {
    sys_write: FuncId,
    write_all: FuncId,
    print_i64: FuncId,
    exit: FuncId,
}

#[derive(Clone, Copy)]
struct WinConsole {
    get_cp: FuncId,
    set_cp: FuncId,
    old_cp: DataId,
}

struct Gen {
    module: ObjectModule,
    ctx: Context,
    fctx: FunctionBuilderContext,
    target: Target,
    win_console: Option<WinConsole>,
}

fn err<E: std::fmt::Debug>(what: &str) -> impl FnOnce(E) -> String + '_ {
    move |e| format!("{what}: {e:?}")
}

impl Gen {
    fn sig(&self, params: &[types::Type], ret: Option<types::Type>) -> Signature {
        let mut s = self.module.make_signature();
        s.params.extend(params.iter().map(|t| AbiParam::new(*t)));
        s.returns.extend(ret.map(AbiParam::new));
        s
    }

    fn declare(&mut self, name: &str, linkage: Linkage, sig: &Signature) -> Result<FuncId, String> {
        self.module
            .declare_function(name, linkage, sig)
            .map_err(err("宣告函式失敗"))
    }

    /// 定義一個函式；`body` 負責產生指令（不需處理 seal / finalize）。
    fn define(
        &mut self,
        id: FuncId,
        sig: Signature,
        body: impl FnOnce(&mut FunctionBuilder, &mut ObjectModule),
    ) -> Result<(), String> {
        let cfg = self.module.target_config();
        self.ctx.func = Function::with_name_signature(UserFuncName::user(0, id.as_u32()), sig);
        {
            let mut b = FunctionBuilder::new(&mut self.ctx.func, &mut self.fctx);
            body(&mut b, &mut self.module);
            b.seal_all_blocks();
            b.finalize(cfg);
        }
        if self.target
            == (Target {
                arch: Arch::Aarch64,
                os: Os::Windows,
            })
        {
            // Cranelift 的 COFF 輸出尚不支援 ARM64 的 ADRP/ADD 頁面重定位；
            // 將資料符號標為非同址（non-colocated），改用 64 位元絕對位址（IMAGE_REL_ARM64_ADDR64）。
            for gv in self.ctx.func.global_values.values_mut() {
                if let GlobalValueData::Symbol { colocated, .. } = gv {
                    *colocated = false;
                }
            }
        }
        self.module
            .define_function(id, &mut self.ctx)
            .map_err(err("產生機器碼失敗"))?;
        self.module.clear_context(&mut self.ctx);
        Ok(())
    }

    fn data(&mut self, bytes: &[u8]) -> Result<DataId, String> {
        let id = self
            .module
            .declare_anonymous_data(false, false)
            .map_err(err("宣告資料失敗"))?;
        let mut d = DataDescription::new();
        let mut contents = bytes.to_vec();
        contents.push(0); // 保證非空，也方便除錯時當 C 字串看
        d.define(contents.into_boxed_slice());
        self.module
            .define_data(id, &d)
            .map_err(err("定義資料失敗"))?;
        Ok(id)
    }

    /// 平台相關的基本功能：sys_write(fd, ptr, len) -> i64 與 exit(code)。
    fn platform_primitives(&mut self) -> Result<(FuncId, FuncId), String> {
        let i64t = types::I64;
        let i32t = types::I32;
        let write_sig = self.sig(&[i64t, i64t, i64t], Some(i64t));
        let exit_sig = self.sig(&[i32t], None);
        match self.target.os {
            Os::Linux => {
                // 以手寫機器碼實作，見 `patch_linux_stubs`。
                let w = self.declare("__runx_sys_write", Linkage::Import, &write_sig)?;
                let e = self.declare("__runx_exit", Linkage::Import, &exit_sig)?;
                Ok((w, e))
            }
            Os::Windows => {
                let get_std = self.declare(
                    "GetStdHandle",
                    Linkage::Import,
                    &self.sig(&[i32t], Some(i64t)),
                )?;
                let write_file = self.declare(
                    "WriteFile",
                    Linkage::Import,
                    &self.sig(&[i64t, i64t, i32t, i64t, i64t], Some(i32t)),
                )?;
                let exit_process = self.declare("ExitProcess", Linkage::Import, &exit_sig)?;

                let w = self.declare("__runx_sys_write", Linkage::Local, &write_sig)?;
                self.define(w, write_sig, |b, m| {
                    let blk = b.create_block();
                    b.append_block_params_for_function_params(blk);
                    b.switch_to_block(blk);
                    let tf = MemFlagsData::trusted();
                    let (fd, ptr, len) = (
                        b.block_params(blk)[0],
                        b.block_params(blk)[1],
                        b.block_params(blk)[2],
                    );
                    // STD_OUTPUT_HANDLE = -11, STD_ERROR_HANDLE = -12  =>  -10 - fd
                    let fd32 = b.ins().ireduce(i32t, fd);
                    let neg10 = b.ins().iconst(i32t, -10);
                    let which = b.ins().isub(neg10, fd32);
                    let f = m.declare_func_in_func(get_std, b.func);
                    let call = b.ins().call(f, &[which]);
                    let handle = b.inst_results(call)[0];
                    let slot = b.create_sized_stack_slot(StackSlotData::new(
                        StackSlotKind::ExplicitSlot,
                        8,
                        3,
                    ));
                    let written_ptr = b.ins().stack_addr(i64t, slot, 0);
                    let zero32 = b.ins().iconst(i32t, 0);
                    b.ins().store(tf, zero32, written_ptr, 0);
                    let len32 = b.ins().ireduce(i32t, len);
                    let null = b.ins().iconst(i64t, 0);
                    let f = m.declare_func_in_func(write_file, b.func);
                    let call = b.ins().call(f, &[handle, ptr, len32, written_ptr, null]);
                    let ok = b.inst_results(call)[0];
                    let written = b.ins().uload32(tf, written_ptr, 0);
                    let minus1 = b.ins().iconst(i64t, -1);
                    let r = b.ins().select(ok, written, minus1);
                    b.ins().return_(&[r]);
                })?;

                // 主控台字碼頁：進入點切換為 UTF-8，結束時還原。
                let get_cp = self.declare(
                    "GetConsoleOutputCP",
                    Linkage::Import,
                    &self.sig(&[], Some(i32t)),
                )?;
                let set_cp = self.declare(
                    "SetConsoleOutputCP",
                    Linkage::Import,
                    &self.sig(&[i32t], Some(i32t)),
                )?;
                let old_cp = self
                    .module
                    .declare_anonymous_data(true, false)
                    .map_err(err("宣告資料失敗"))?;
                let mut d = DataDescription::new();
                d.define_zeroinit(8);
                self.module
                    .define_data(old_cp, &d)
                    .map_err(err("定義資料失敗"))?;
                self.win_console = Some(WinConsole {
                    get_cp,
                    set_cp,
                    old_cp,
                });

                let e = self.declare("__runx_exit", Linkage::Local, &exit_sig)?;
                self.define(e, exit_sig, |b, m| {
                    let blk = b.create_block();
                    let restore = b.create_block();
                    let fin = b.create_block();
                    b.append_block_params_for_function_params(blk);
                    b.switch_to_block(blk);
                    let tf = MemFlagsData::trusted();
                    let code = b.block_params(blk)[0];
                    let gv = m.declare_data_in_func(old_cp, b.func);
                    let addr = b.ins().symbol_value(i64t, gv);
                    let old = b.ins().load(i32t, tf, addr, 0);
                    b.ins().brif(old, restore, &[], fin, &[]);
                    b.switch_to_block(restore);
                    let f = m.declare_func_in_func(set_cp, b.func);
                    b.ins().call(f, &[old]);
                    b.ins().jump(fin, &[]);
                    b.switch_to_block(fin);
                    let f = m.declare_func_in_func(exit_process, b.func);
                    b.ins().call(f, &[code]);
                    b.ins().trap(TrapCode::unwrap_user(1));
                })?;
                Ok((w, e))
            }
            Os::MacOs => {
                let libc_write = self.declare(
                    "write",
                    Linkage::Import,
                    &self.sig(&[i32t, i64t, i64t], Some(i64t)),
                )?;
                let libc_exit = self.declare("exit", Linkage::Import, &exit_sig)?;

                let w = self.declare("__runx_sys_write", Linkage::Local, &write_sig)?;
                self.define(w, write_sig, |b, m| {
                    let blk = b.create_block();
                    b.append_block_params_for_function_params(blk);
                    b.switch_to_block(blk);
                    let p = b.block_params(blk).to_vec();
                    let fd32 = b.ins().ireduce(i32t, p[0]);
                    let f = m.declare_func_in_func(libc_write, b.func);
                    let call = b.ins().call(f, &[fd32, p[1], p[2]]);
                    let r = b.inst_results(call)[0];
                    b.ins().return_(&[r]);
                })?;

                let e = self.declare("__runx_exit", Linkage::Local, &exit_sig)?;
                self.define(e, exit_sig, |b, m| {
                    let blk = b.create_block();
                    b.append_block_params_for_function_params(blk);
                    b.switch_to_block(blk);
                    let code = b.block_params(blk)[0];
                    let f = m.declare_func_in_func(libc_exit, b.func);
                    b.ins().call(f, &[code]);
                    b.ins().trap(TrapCode::unwrap_user(1));
                })?;
                Ok((w, e))
            }
        }
    }

    /// 與平台無關的執行期函式（以 Cranelift IR 撰寫）。
    fn runtime(&mut self) -> Result<Runtime, String> {
        let i64t = types::I64;
        let (sys_write, exit) = self.platform_primitives()?;

        // write_all(fd, ptr, len)：重複呼叫 sys_write 直到寫完或出錯。
        let sig = self.sig(&[i64t, i64t, i64t], None);
        let write_all = self.declare("__runx_write_all", Linkage::Local, &sig)?;
        self.define(write_all, sig, |b, m| {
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
            b.ins().jump(head, &[ptr.into(), len.into()]);

            b.switch_to_block(head);
            let (p, n) = (b.block_params(head)[0], b.block_params(head)[1]);
            let more = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, n, 0);
            b.ins().brif(more, body, &[], done, &[]);

            b.switch_to_block(body);
            let f = m.declare_func_in_func(sys_write, b.func);
            let call = b.ins().call(f, &[fd, p, n]);
            let r = b.inst_results(call)[0];
            let ok = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, r, 0);
            let p2 = b.ins().iadd(p, r);
            let n2 = b.ins().isub(n, r);
            b.ins().brif(ok, head, &[p2.into(), n2.into()], done, &[]);

            b.switch_to_block(done);
            b.ins().return_(&[]);
        })?;

        // print_i64(value, newline)：轉成十進位字串後輸出。
        let sig = self.sig(&[i64t, i64t], None);
        let print_i64 = self.declare("__runx_print_i64", Linkage::Local, &sig)?;
        self.define(print_i64, sig, |b, m| {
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
            let tf = MemFlagsData::trusted();
            let (v, nl) = (b.block_params(entry)[0], b.block_params(entry)[1]);
            let slot = b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                BUF as u32,
                0,
            ));
            let buf = b.ins().stack_addr(i64t, slot, 0);
            let newline = b.ins().iconst(i64t, b'\n' as i64);
            b.ins().istore8(tf, newline, buf, (BUF - 1) as i32);
            let is_neg = b.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
            let negated = b.ins().ineg(v); // 對 i64 最小值也能得到正確的無號絕對值
            let mag = b.ins().select(is_neg, negated, v);
            let end = b.ins().iconst(i64t, BUF);
            let nl_flag = b.ins().icmp_imm_s(IntCC::NotEqual, nl, 0);
            let one = b.ins().iconst(i64t, 1);
            let zero = b.ins().iconst(i64t, 0);
            let nl_len = b.ins().select(nl_flag, one, zero);
            let start = b.ins().isub(end, nl_len);
            b.ins().jump(digit, &[mag.into(), start.into()]);

            b.switch_to_block(digit);
            let (rest, pos) = (b.block_params(digit)[0], b.block_params(digit)[1]);
            let pos1 = b.ins().iadd_imm_s(pos, -1);
            let d = b.ins().urem_imm_u(rest, 10);
            let ch = b.ins().iadd_imm_s(d, b'0' as i64);
            let addr = b.ins().iadd(buf, pos1);
            b.ins().istore8(tf, ch, addr, 0);
            let q = b.ins().udiv_imm_u(rest, 10);
            b.ins()
                .brif(q, digit, &[q.into(), pos1.into()], sign, &[pos1.into()]);

            b.switch_to_block(sign);
            let pos = b.block_params(sign)[0];
            b.ins().brif(is_neg, minus, &[], out, &[pos.into()]);

            b.switch_to_block(minus);
            let pos1 = b.ins().iadd_imm_s(pos, -1);
            let dash = b.ins().iconst(i64t, b'-' as i64);
            let addr = b.ins().iadd(buf, pos1);
            b.ins().istore8(tf, dash, addr, 0);
            b.ins().jump(out, &[pos1.into()]);

            b.switch_to_block(out);
            let pos = b.block_params(out)[0];
            let ptr = b.ins().iadd(buf, pos);
            let len = b.ins().isub(end, pos);
            let fd = b.ins().iconst(i64t, STDOUT);
            let f = m.declare_func_in_func(write_all, b.func);
            b.ins().call(f, &[fd, ptr, len]);
            b.ins().return_(&[]);
        })?;

        Ok(Runtime {
            sys_write,
            write_all,
            print_i64,
            exit,
        })
    }

    /// 由 IR 產生 runX 主程式 `runx_main() -> i32`。
    fn main_function(&mut self, ir: &IrModule, rt: Runtime) -> Result<FuncId, String> {
        let i64t = types::I64;
        let strings: Vec<DataId> = ir
            .strings
            .iter()
            .map(|s| self.data(s))
            .collect::<Result<_, _>>()?;
        let div_msg = self.data(DIV_ZERO_MSG)?;
        let newline_data = self.data(b"\n")?;

        let sig = self.sig(&[], Some(types::I32));
        let id = self.declare("runx_main", Linkage::Export, &sig)?;
        self.define(id, sig, |b, m| {
            let entry = b.create_block();
            b.switch_to_block(entry);

            // 每個 local 對應 1 個（int）或 2 個（string：指標、長度）Cranelift 變數。
            let locals: Vec<Vec<Variable>> = ir
                .locals
                .iter()
                .map(|t| {
                    let n = if *t == IrType::Str { 2 } else { 1 };
                    (0..n)
                        .map(|_| {
                            let v = b.declare_var(i64t);
                            let z = b.ins().iconst(i64t, 0);
                            b.def_var(v, z);
                            v
                        })
                        .collect()
                })
                .collect();
            let mut regs: HashMap<VReg, Vec<Value>> = HashMap::new();

            for inst in &ir.body {
                match inst {
                    Inst::ConstI64 { dst, value } => {
                        let v = b.ins().iconst(i64t, *value);
                        regs.insert(*dst, vec![v]);
                    }
                    Inst::ConstStr { dst, id } => {
                        let gv = m.declare_data_in_func(strings[*id], b.func);
                        let ptr = b.ins().symbol_value(i64t, gv);
                        let len = b.ins().iconst(i64t, ir.strings[*id].len() as i64);
                        regs.insert(*dst, vec![ptr, len]);
                    }
                    Inst::LoadLocal { dst, local } => {
                        let vals = locals[*local].iter().map(|v| b.use_var(*v)).collect();
                        regs.insert(*dst, vals);
                    }
                    Inst::StoreLocal { local, src } => {
                        for (var, val) in locals[*local].iter().zip(&regs[src]) {
                            b.def_var(*var, *val);
                        }
                    }
                    Inst::Bin { dst, op, lhs, rhs } => {
                        let (l, r) = (regs[lhs][0], regs[rhs][0]);
                        let v = match op {
                            IrBinOp::Add => b.ins().iadd(l, r),
                            IrBinOp::Sub => b.ins().isub(l, r),
                            IrBinOp::Mul => b.ins().imul(l, r),
                            IrBinOp::Div => {
                                // 除以 0：輸出錯誤並以結束碼 1 離開。
                                let fail = b.create_block();
                                let ok = b.create_block();
                                b.ins().brif(r, ok, &[], fail, &[]);
                                b.switch_to_block(fail);
                                let gv = m.declare_data_in_func(div_msg, b.func);
                                let ptr = b.ins().symbol_value(i64t, gv);
                                let len = b.ins().iconst(i64t, DIV_ZERO_MSG.len() as i64);
                                let fd = b.ins().iconst(i64t, STDERR);
                                let f = m.declare_func_in_func(rt.write_all, b.func);
                                b.ins().call(f, &[fd, ptr, len]);
                                let code = b.ins().iconst(types::I32, 1);
                                let f = m.declare_func_in_func(rt.exit, b.func);
                                b.ins().call(f, &[code]);
                                b.ins().trap(TrapCode::INTEGER_DIVISION_BY_ZERO);
                                b.switch_to_block(ok);
                                // i64 最小值 / -1 會溢位而觸發硬體例外，改以環繞（wrapping）結果處理。
                                let is_m1 = b.ins().icmp_imm_s(IntCC::Equal, r, -1);
                                let one = b.ins().iconst(i64t, 1);
                                let safe_r = b.ins().select(is_m1, one, r);
                                let q = b.ins().sdiv(l, safe_r);
                                let neg = b.ins().ineg(l);
                                b.ins().select(is_m1, neg, q)
                            }
                        };
                        regs.insert(*dst, vec![v]);
                    }
                    Inst::Neg { dst, src } => {
                        let v = b.ins().ineg(regs[src][0]);
                        regs.insert(*dst, vec![v]);
                    }
                    Inst::WriteStr { src, newline } => {
                        let (ptr, len) = (regs[src][0], regs[src][1]);
                        let fd = b.ins().iconst(i64t, STDOUT);
                        let f = m.declare_func_in_func(rt.write_all, b.func);
                        b.ins().call(f, &[fd, ptr, len]);
                        if *newline {
                            let gv = m.declare_data_in_func(newline_data, b.func);
                            let nl_ptr = b.ins().symbol_value(i64t, gv);
                            let one = b.ins().iconst(i64t, 1);
                            b.ins().call(f, &[fd, nl_ptr, one]);
                        }
                    }
                    Inst::WriteI64 { src, newline } => {
                        let nl = b.ins().iconst(i64t, *newline as i64);
                        let f = m.declare_func_in_func(rt.print_i64, b.func);
                        b.ins().call(f, &[regs[src][0], nl]);
                    }
                    Inst::StrLen { dst, src } => {
                        regs.insert(*dst, vec![regs[src][1]]);
                    }
                }
            }
            let zero = b.ins().iconst(types::I32, 0);
            b.ins().return_(&[zero]);
        })?;
        Ok(id)
    }

    /// Windows / macOS 的進入點（Linux 的 `_start` 是手寫機器碼）。
    fn entry(&mut self, main: FuncId, rt: Runtime) -> Result<(), String> {
        match self.target.os {
            Os::Linux => Ok(()),
            Os::Windows => {
                let sig = self.sig(&[], None);
                let id = self.declare(entry_symbol(&self.target), Linkage::Export, &sig)?;
                let con = self.win_console.expect("Windows 平台基本功能已建立");
                self.define(id, sig, |b, m| {
                    let blk = b.create_block();
                    b.switch_to_block(blk);
                    let tf = MemFlagsData::trusted();
                    let f = m.declare_func_in_func(con.get_cp, b.func);
                    let call = b.ins().call(f, &[]);
                    let old = b.inst_results(call)[0];
                    let gv = m.declare_data_in_func(con.old_cp, b.func);
                    let addr = b.ins().symbol_value(types::I64, gv);
                    b.ins().store(tf, old, addr, 0);
                    let utf8 = b.ins().iconst(types::I32, 65001);
                    let f = m.declare_func_in_func(con.set_cp, b.func);
                    b.ins().call(f, &[utf8]);
                    let f = m.declare_func_in_func(main, b.func);
                    let call = b.ins().call(f, &[]);
                    let code = b.inst_results(call)[0];
                    let f = m.declare_func_in_func(rt.exit, b.func);
                    b.ins().call(f, &[code]);
                    b.ins().return_(&[]);
                })
            }
            Os::MacOs => {
                let sig = self.sig(&[], Some(types::I32));
                let id = self.declare(entry_symbol(&self.target), Linkage::Export, &sig)?;
                self.define(id, sig, |b, m| {
                    let blk = b.create_block();
                    b.switch_to_block(blk);
                    let f = m.declare_func_in_func(main, b.func);
                    let call = b.ins().call(f, &[]);
                    let code = b.inst_results(call)[0];
                    b.ins().return_(&[code]);
                })
            }
        }
    }
}

/// Linux 的系統呼叫與 `_start`，以原始機器碼寫入 `.text`。
/// 回傳 (sys_write, exit, _start 的機器碼, _start 中 call 指令的重定位位移, 重定位型別, addend)。
fn linux_stubs(
    arch: Arch,
) -> (
    Vec<u8>,
    Vec<u8>,
    Vec<u8>,
    u64,
    object::elf::RelocationType,
    i64,
) {
    match arch {
        Arch::X86_64 => (
            // mov eax, 1 (SYS_write) ; syscall ; ret      （fd/ptr/len 已依 SysV 位於 rdi/rsi/rdx）
            vec![0xB8, 1, 0, 0, 0, 0x0F, 0x05, 0xC3],
            // mov eax, 231 (SYS_exit_group) ; syscall ; hlt
            vec![0xB8, 231, 0, 0, 0, 0x0F, 0x05, 0xF4],
            // xor ebp,ebp ; and rsp,-16 ; call runx_main ; mov edi,eax ; mov eax,231 ; syscall ; hlt
            vec![
                0x31, 0xED, 0x48, 0x83, 0xE4, 0xF0, 0xE8, 0, 0, 0, 0, 0x89, 0xC7, 0xB8, 231, 0, 0,
                0, 0x0F, 0x05, 0xF4,
            ],
            7,
            object::elf::R_X86_64_PLT32,
            -4,
        ),
        Arch::Aarch64 => {
            let words = |w: &[u32]| w.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
            (
                // mov x8, #64 (write) ; svc #0 ; ret
                words(&[0xD280_0808, 0xD400_0001, 0xD65F_03C0]),
                // mov x8, #94 (exit_group) ; svc #0 ; brk #0
                words(&[0xD280_0BC8, 0xD400_0001, 0xD420_0000]),
                // mov x29, xzr ; bl runx_main ; mov x8, #94 ; svc #0 ; brk #0   （x0 即結束碼）
                words(&[
                    0xAA1F_03FD,
                    0x9400_0000,
                    0xD280_0BC8,
                    0xD400_0001,
                    0xD420_0000,
                ]),
                4,
                object::elf::R_AARCH64_CALL26,
                0,
            )
        }
    }
}

fn patch_linux_stubs(
    product: &mut cranelift_object::ObjectProduct,
    arch: Arch,
    rt: Runtime,
    main: FuncId,
) -> Result<(), String> {
    let (write_code, exit_code, start_code, call_off, r_type, addend) = linux_stubs(arch);
    let sym_of = |id: FuncId| {
        product.functions[id]
            .map(|(s, _)| s)
            .ok_or_else(|| "找不到符號".to_string())
    };
    let (write_sym, exit_sym, main_sym) = (sym_of(rt.sys_write)?, sym_of(rt.exit)?, sym_of(main)?);
    let obj = &mut product.object;
    let text = obj.section_id(StandardSection::Text);
    for (sym, code) in [(write_sym, &write_code), (exit_sym, &exit_code)] {
        let off = obj.append_section_data(text, code, 16);
        let s = obj.symbol_mut(sym);
        s.kind = SymbolKind::Text;
        s.scope = SymbolScope::Compilation;
        obj.set_symbol_data(sym, text, off, code.len() as u64);
    }
    let off = obj.append_section_data(text, &start_code, 16);
    obj.add_symbol(Symbol {
        name: b"_start".to_vec(),
        value: off,
        size: start_code.len() as u64,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(text),
        flags: SymbolFlags::None,
    });
    obj.add_relocation(
        text,
        Relocation {
            offset: off + call_off,
            symbol: main_sym,
            addend,
            flags: RelocationFlags::Elf { r_type },
        },
    )
    .map_err(err("加入重定位失敗"))?;
    Ok(())
}

/// 將 IR 編譯成指定目標的目的檔位元組。
pub fn compile_object(ir: &IrModule, target: Target) -> Result<Vec<u8>, String> {
    let triple = Triple::from_str(target.triple()).map_err(err("無效的 target triple"))?;
    let mut flags = settings::builder();
    flags.set("opt_level", "speed").map_err(err("設定失敗"))?;
    // macOS 要求位置無關程式碼；Windows 與 Linux（靜態連結）使用絕對位址即可。
    flags
        .set(
            "is_pic",
            if target.os == Os::MacOs {
                "true"
            } else {
                "false"
            },
        )
        .map_err(err("設定失敗"))?;
    let isa = isa::lookup(triple)
        .map_err(err("Cranelift 不支援此目標"))?
        .finish(settings::Flags::new(flags))
        .map_err(err("建立 ISA 失敗"))?;
    let builder =
        ObjectBuilder::new(isa, "runx", default_libcall_names()).map_err(err("建立目的檔失敗"))?;
    let mut g = Gen {
        module: ObjectModule::new(builder),
        ctx: Context::new(),
        fctx: FunctionBuilderContext::new(),
        target,
        win_console: None,
    };

    let rt = g.runtime()?;
    let main = g.main_function(ir, rt)?;
    g.entry(main, rt)?;

    let mut product = g.module.finish();
    if target.os == Os::Linux {
        patch_linux_stubs(&mut product, target.arch, rt, main)?;
    }
    product.emit().map_err(err("輸出目的檔失敗"))
}
