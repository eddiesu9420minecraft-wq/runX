//! 原生程式碼產生：runX IR → Cranelift IR → 目的檔（COFF / ELF / Mach-O）。
//!
//! - 每個自訂函數都編譯成一個真正的原生函數（遵守目標平台預設的呼叫慣例）。
//! - 所有 `--run` 指令與 `--main` 區塊依原始碼順序整合在 `runx_main` 中，
//!   由各平台唯一的作業系統進入點呼叫。
//! - 執行期（輸出、結束、Shell）只產生程式實際用到的部分，見 [`runtime`]。

pub mod debuginfo;
mod runtime;

use std::collections::HashMap;
use std::str::FromStr;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AbiParam, Block, Function, GlobalValue, GlobalValueData, InstBuilder, Signature, SourceLoc,
    StackSlot, StackSlotData, StackSlotKind, TrapCode, UserFuncName, Value, types,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, isa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use target_lexicon::Triple;

use crate::ir::{GlobalInit, Inst, IrBinOp, IrCmp, IrGlobal, IrModule, IrType, VReg};
use crate::target::{Arch, Os, Target};
use crate::types::Elem;

use runtime::Rt;

/// 各平台執行檔的進入點符號名稱。
pub fn entry_symbol(target: &Target) -> &'static str {
    match target.os {
        Os::Windows => "runx_entry",
        Os::Linux => "_start",
        Os::MacOs => "main",
    }
}

/// Cranelift 的最佳化等級（對應 `opt_level` 設定）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptLevel {
    /// 0：`none`，幾乎不最佳化，編譯最快
    None,
    /// 1：`speed`
    Speed,
    /// 2：`speed_and_size`，最佳化速度並縮小程式碼
    SpeedAndSize,
}

impl OptLevel {
    pub fn from_level(level: u8) -> Option<OptLevel> {
        match level {
            0 => Some(OptLevel::None),
            1 => Some(OptLevel::Speed),
            2 => Some(OptLevel::SpeedAndSize),
            _ => None,
        }
    }

    pub fn cranelift_name(self) -> &'static str {
        match self {
            OptLevel::None => "none",
            OptLevel::Speed => "speed",
            OptLevel::SpeedAndSize => "speed_and_size",
        }
    }
}

const STDOUT: i64 = 1;
const STDERR: i64 = 2;
const DIV_ZERO_MSG: &[u8] = b"runX runtime error: division by zero\n";
const REM_ZERO_MSG: &[u8] = b"runX runtime error: remainder by zero\n";

pub(crate) struct Gen {
    module: ObjectModule,
    ctx: Context,
    fctx: FunctionBuilderContext,
    target: Target,
    imports: HashMap<&'static str, FuncId>,
    /// Generate debug information (stack-slot locals, line tables).
    debug: bool,
}

/// Machine-code facts of one compiled function (debug builds).
pub(crate) struct CompiledInfo {
    pub size: u32,
    /// (code offset, source-location bits) at every change of location.
    pub rows: Vec<(u32, u32)>,
    pub frame: cranelift_codegen::MachBufferFrameLayout,
}

pub(crate) fn err<E: std::fmt::Debug>(what: &str) -> impl FnOnce(E) -> String + '_ {
    move |e| format!("{what}: {e:?}")
}

impl Gen {
    pub(crate) fn sig(&self, params: &[types::Type], rets: &[types::Type]) -> Signature {
        let mut s = self.module.make_signature();
        s.params.extend(params.iter().map(|t| AbiParam::new(*t)));
        s.returns.extend(rets.iter().map(|t| AbiParam::new(*t)));
        s
    }

    pub(crate) fn declare(
        &mut self,
        name: &str,
        linkage: Linkage,
        sig: &Signature,
    ) -> Result<FuncId, String> {
        self.module
            .declare_function(name, linkage, sig)
            .map_err(err("failed to declare function"))
    }

    /// 宣告（或取得已宣告的）外部函式。
    pub(crate) fn import(
        &mut self,
        name: &'static str,
        params: &[types::Type],
        rets: &[types::Type],
    ) -> Result<FuncId, String> {
        if let Some(id) = self.imports.get(name) {
            return Ok(*id);
        }
        let sig = self.sig(params, rets);
        let id = self.declare(name, Linkage::Import, &sig)?;
        self.imports.insert(name, id);
        Ok(id)
    }

    /// 定義一個函式；`body` 負責產生指令（不需處理 seal / finalize）。
    pub(crate) fn define(
        &mut self,
        id: FuncId,
        sig: Signature,
        body: impl FnOnce(&mut FunctionBuilder, &mut ObjectModule),
    ) -> Result<Option<CompiledInfo>, String> {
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
            .map_err(err("failed to generate machine code"))?;
        let info = if self.debug {
            let base = self.ctx.func.params.base_srcloc();
            let cc = self
                .ctx
                .compiled_code()
                .ok_or("missing compiled code for debug information")?;
            let mut rows: Vec<(u32, u32)> = Vec::new();
            for l in cc.buffer.get_srclocs_sorted() {
                let loc = if l.loc.is_abs() {
                    l.loc.as_abs()
                } else {
                    l.loc.relocate(base)
                };
                if loc.is_default() || l.start == l.end {
                    continue;
                }
                if rows.last().map(|r| r.1) != Some(loc.bits()) {
                    rows.push((l.start, loc.bits()));
                }
            }
            Some(CompiledInfo {
                size: cc.buffer.data().len() as u32,
                rows,
                frame: cc
                    .buffer
                    .frame_layout()
                    .cloned()
                    .ok_or("missing frame layout for debug information")?,
            })
        } else {
            None
        };
        self.module.clear_context(&mut self.ctx);
        Ok(info)
    }

    /// 唯讀資料；結尾一律補上 NUL（runX 字串的不變式：內容以 NUL 結尾）。
    pub(crate) fn data(&mut self, bytes: &[u8]) -> Result<DataId, String> {
        let id = self
            .module
            .declare_anonymous_data(false, false)
            .map_err(err("failed to declare data"))?;
        let mut d = DataDescription::new();
        let mut contents = bytes.to_vec();
        contents.push(0);
        d.define(contents.into_boxed_slice());
        self.module
            .define_data(id, &d)
            .map_err(err("failed to define data"))?;
        Ok(id)
    }

    /// 可寫入、初始為 0 的全域變數。
    pub(crate) fn global(&mut self, size: usize) -> Result<DataId, String> {
        let id = self
            .module
            .declare_anonymous_data(true, false)
            .map_err(err("failed to declare data"))?;
        let mut d = DataDescription::new();
        d.define_zeroinit(size);
        self.module
            .define_data(id, &d)
            .map_err(err("failed to define data"))?;
        Ok(id)
    }
}

/// 把 runX 型別攤平成 Cranelift 型別（bool = 8 位元整數，string = 指標 + 長度）。
fn flat(t: IrType) -> &'static [types::Type] {
    match t {
        IrType::I64 => &[types::I64],
        IrType::Bool => &[types::I8],
        IrType::Str => &[types::I64, types::I64],
        IrType::Arr(_) | IrType::Struct(_) => &[types::I64],
    }
}

/// Bytes per array element (a `bool` takes a full word; a string is pointer + length).
fn stride(e: Elem) -> i64 {
    if e == Elem::Str { 16 } else { 8 }
}

/// 自訂函數的符號名稱：加上前綴以免與執行期或系統函式衝突。
fn mangle(index: usize, name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("__runx_fn{index}_{ascii}")
}

/// 產生函數本體時需要的共用資訊。
#[derive(Clone, Copy)]
struct BodyCx<'a> {
    rt: Rt,
    funcs: &'a [FuncId],
    strings: &'a [DataId],
    globals: &'a [DataId],
    ir: &'a IrModule,
}

impl BodyCx<'_> {
    /// 產生一個函數（或進入點）的本體。`params` 為函數參數（已攤平）；
    /// 回傳控制流程是否已經在最後離開（return），也就是不會再往下執行。
    #[allow(clippy::too_many_arguments)]
    fn lower(
        &self,
        b: &mut FunctionBuilder,
        m: &mut ObjectModule,
        locals: &[IrType],
        n_params: usize,
        params: &[Value],
        insts: &[Inst],
        debug: bool,
    ) -> (bool, Vec<Option<StackSlot>>) {
        // Release: each local is 1 (int, bool) or 2 (string: pointer, length) Cranelift
        // variables; the SSA builder inserts block parameters (phi) at the joins.
        // Debug: each local lives in its own stack slot for its whole lifetime, so a
        // debugger always finds the current value at a fixed frame offset.
        let mut param_vals = params.iter().copied();
        let mut slots = Vec::new();
        let mut vars: Vec<Store> = Vec::new();
        for (i, t) in locals.iter().enumerate() {
            let mut init = |b: &mut FunctionBuilder, ty: types::Type| {
                if i < n_params {
                    param_vals.next().expect("parameter count matches")
                } else {
                    b.ins().iconst(ty, 0)
                }
            };
            if debug {
                let size = 8 * flat(*t).len() as u32;
                let slot = b.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    size,
                    3,
                ));
                for (k, ty) in flat(*t).iter().enumerate() {
                    let v = init(b, *ty);
                    b.ins().stack_store(types::I64, v, slot, 8 * k as i32);
                }
                slots.push(Some(slot));
                vars.push(Store::Slot(slot));
            } else {
                slots.push(None);
                let mut vs = Vec::new();
                for ty in flat(*t) {
                    let v = b.declare_var(*ty);
                    let val = init(b, *ty);
                    b.def_var(v, val);
                    vs.push(v);
                }
                vars.push(Store::Vars(vs));
            }
        }
        let mut st = FnState {
            cx: *self,
            vars,
            types: locals.to_vec(),
            regs: HashMap::new(),
            loops: Vec::new(),
            data: HashMap::new(),
            loc: SourceLoc::default(),
        };
        (st.block(b, m, insts), slots)
    }
}

/// Where a local lives.
enum Store {
    /// SSA variables (release builds).
    Vars(Vec<Variable>),
    /// A stack slot (debug builds): component `k` at offset `8 * k`.
    Slot(StackSlot),
}

/// Source-location bits of a position (see [`debuginfo::loc_bits`]).
pub(crate) fn srcloc(file: u32, line: u32) -> SourceLoc {
    SourceLoc::new(debuginfo::loc_bits(file, line))
}

/// Code generation state of one function.
struct FnState<'a> {
    cx: BodyCx<'a>,
    vars: Vec<Store>,
    types: Vec<IrType>,
    /// Current source location (debug builds).
    loc: SourceLoc,
    regs: HashMap<VReg, Vec<Value>>,
    /// Innermost loop last: (`continue` target, `break` target).
    loops: Vec<(Block, Block)>,
    /// Data symbols already imported into this function.
    data: HashMap<DataId, GlobalValue>,
}

impl FnState<'_> {
    fn addr(&mut self, b: &mut FunctionBuilder, m: &mut ObjectModule, data: DataId) -> Value {
        let gv = *self
            .data
            .entry(data)
            .or_insert_with(|| m.declare_data_in_func(data, b.func));
        b.ins().symbol_value(types::I64, gv)
    }

    fn val(&self, r: &VReg) -> Value {
        self.regs[r][0]
    }

    /// Copy `n` bytes from `src` to `dst`.
    fn copy_bytes(b: &mut FunctionBuilder, dst: Value, src: Value, n: Value) {
        let i64t = types::I64;
        let head = b.create_block();
        let body = b.create_block();
        let done = b.create_block();
        b.append_block_param(head, i64t);
        let zero = b.ins().iconst(i64t, 0);
        b.ins().jump(head, &[zero.into()]);
        b.switch_to_block(head);
        let k = b.block_params(head)[0];
        let more = b.ins().icmp(IntCC::SignedLessThan, k, n);
        b.ins().brif(more, body, &[], done, &[]);
        b.switch_to_block(body);
        let s = b.ins().iadd(src, k);
        let d = b.ins().iadd(dst, k);
        let byte = b.ins().uload8(i64t, runtime::flags(), s, 0);
        b.ins().istore8(runtime::flags(), byte, d, 0);
        let k1 = b.ins().iadd_imm_s(k, 1);
        b.ins().jump(head, &[k1.into()]);
        b.switch_to_block(done);
    }

    /// Fail with "index out of bounds" unless `cond` holds.
    fn check(&self, b: &mut FunctionBuilder, m: &mut ObjectModule, cond: Value) {
        let ok = b.create_block();
        let fail = b.create_block();
        b.ins().brif(cond, ok, &[], fail, &[]);
        b.switch_to_block(fail);
        self.fail_with(
            b,
            m,
            self.cx.rt.index_msg.expect("index message"),
            runtime::INDEX_MSG.len(),
        );
        b.switch_to_block(ok);
    }

    /// A run-time error: print `msg` to stderr and exit with code 1.
    fn fail_with(&self, b: &mut FunctionBuilder, m: &mut ObjectModule, msg: DataId, len: usize) {
        let rt = self.cx.rt;
        rt.write_data(b, m, STDERR, msg, len);
        let one = b.ins().iconst(types::I32, 1);
        rt.exit(b, m, one);
    }

    fn alloc(&self, b: &mut FunctionBuilder, m: &mut ObjectModule, size: Value) -> Value {
        let f = m.declare_func_in_func(self.cx.rt.alloc.expect("alloc"), b.func);
        let c = b.ins().call(f, &[size]);
        b.inst_results(c)[0]
    }

    /// A new array header `{ len, cap, data }` with room for `cap` (≥ 1) elements.
    fn new_array(
        &self,
        b: &mut FunctionBuilder,
        m: &mut ObjectModule,
        elem: Elem,
        len: Value,
        cap: Value,
    ) -> Value {
        // More than 2^52 elements cannot exist (and `cap * stride` must not overflow).
        let too_big = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, cap, 1 << 52);
        let ok = b.create_block();
        let fail = b.create_block();
        b.ins().brif(too_big, fail, &[], ok, &[]);
        b.switch_to_block(fail);
        self.fail_with(
            b,
            m,
            self.cx.rt.oom_msg.expect("oom message"),
            runtime::OOM_MSG.len(),
        );
        b.switch_to_block(ok);
        let hdr_size = b.ins().iconst(types::I64, 24);
        let hdr = self.alloc(b, m, hdr_size);
        let bytes = b.ins().imul_imm_s(cap, stride(elem));
        let data = self.alloc(b, m, bytes);
        b.ins().store(runtime::flags(), len, hdr, 0);
        b.ins().store(runtime::flags(), cap, hdr, 8);
        b.ins().store(runtime::flags(), data, hdr, 16);
        hdr
    }

    fn store_elem(b: &mut FunctionBuilder, elem: Elem, addr: Value, vals: &[Value]) {
        match elem {
            Elem::Str => {
                b.ins().store(runtime::flags(), vals[0], addr, 0);
                b.ins().store(runtime::flags(), vals[1], addr, 8);
            }
            _ => {
                b.ins().store(runtime::flags(), vals[0], addr, 0);
            }
        }
    }

    fn load_elem(b: &mut FunctionBuilder, elem: Elem, addr: Value) -> Vec<Value> {
        match elem {
            Elem::Int => vec![b.ins().load(types::I64, runtime::flags(), addr, 0)],
            Elem::Bool => vec![b.ins().load(types::I8, runtime::flags(), addr, 0)],
            Elem::Str => vec![
                b.ins().load(types::I64, runtime::flags(), addr, 0),
                b.ins().load(types::I64, runtime::flags(), addr, 8),
            ],
        }
    }

    /// Address of `arr[index]` after the bounds check (out of bounds: run-time error).
    fn elem_addr(
        &self,
        b: &mut FunctionBuilder,
        m: &mut ObjectModule,
        elem: Elem,
        arr: Value,
        index: Value,
    ) -> Value {
        let len = b.ins().load(types::I64, runtime::flags(), arr, 0);
        // Unsigned comparison: a negative index is also out of bounds.
        let inside = b.ins().icmp(IntCC::UnsignedLessThan, index, len);
        let ok = b.create_block();
        let fail = b.create_block();
        b.ins().brif(inside, ok, &[], fail, &[]);
        b.switch_to_block(fail);
        self.fail_with(
            b,
            m,
            self.cx.rt.index_msg.expect("index message"),
            runtime::INDEX_MSG.len(),
        );
        b.switch_to_block(ok);
        let data = b.ins().load(types::I64, runtime::flags(), arr, 16);
        let off = b.ins().imul_imm_s(index, stride(elem));
        b.ins().iadd(data, off)
    }

    fn load_local(&self, b: &mut FunctionBuilder, local: usize) -> Vec<Value> {
        match &self.vars[local] {
            Store::Vars(vs) => vs.iter().map(|v| b.use_var(*v)).collect(),
            Store::Slot(slot) => flat(self.types[local])
                .iter()
                .enumerate()
                .map(|(k, ty)| b.ins().stack_load(types::I64, *ty, *slot, 8 * k as i32))
                .collect(),
        }
    }

    fn store_local(&self, b: &mut FunctionBuilder, local: usize, vals: &[Value]) {
        match &self.vars[local] {
            Store::Vars(vs) => {
                for (var, val) in vs.iter().zip(vals) {
                    b.def_var(*var, *val);
                }
            }
            Store::Slot(slot) => {
                for (k, val) in vals.iter().enumerate() {
                    b.ins().stack_store(types::I64, *val, *slot, 8 * k as i32);
                }
            }
        }
    }

    /// Lower a list of instructions; returns `true` when control has left
    /// (return / break / continue) and nothing after it can run.
    fn block(&mut self, b: &mut FunctionBuilder, m: &mut ObjectModule, insts: &[Inst]) -> bool {
        for inst in insts {
            if self.inst(b, m, inst) {
                return true;
            }
        }
        false
    }

    /// Division or remainder with the run-time zero check.
    fn div_rem(
        &mut self,
        b: &mut FunctionBuilder,
        m: &mut ObjectModule,
        rem: bool,
        l: Value,
        r: Value,
    ) -> Value {
        let i64t = types::I64;
        let rt = self.cx.rt;
        // 除以 0：輸出錯誤並以結束碼 1 離開。
        let fail = b.create_block();
        let ok = b.create_block();
        b.ins().brif(r, ok, &[], fail, &[]);
        b.switch_to_block(fail);
        let (msg, len) = if rem {
            (rt.rem_msg.expect("remainder message"), REM_ZERO_MSG.len())
        } else {
            (rt.div_msg.expect("division message"), DIV_ZERO_MSG.len())
        };
        rt.write_data(b, m, STDERR, msg, len);
        let code = b.ins().iconst(types::I32, 1);
        rt.exit(b, m, code);
        b.switch_to_block(ok);
        // i64 最小值 / -1 會溢位而觸發硬體例外，改以環繞（wrapping）結果處理：
        // MIN / -1 = MIN（即 -l），MIN % -1 = 0（任何數 % 1 也是 0）。
        let is_m1 = b.ins().icmp_imm_s(IntCC::Equal, r, -1);
        let one = b.ins().iconst(i64t, 1);
        let safe_r = b.ins().select(is_m1, one, r);
        if rem {
            b.ins().srem(l, safe_r)
        } else {
            let q = b.ins().sdiv(l, safe_r);
            let neg = b.ins().ineg(l);
            b.ins().select(is_m1, neg, q)
        }
    }

    fn inst(&mut self, b: &mut FunctionBuilder, m: &mut ObjectModule, inst: &Inst) -> bool {
        let i64t = types::I64;
        let rt = self.cx.rt;
        match inst {
            Inst::ConstI64 { dst, value } => {
                let v = b.ins().iconst(i64t, *value);
                self.regs.insert(*dst, vec![v]);
            }
            Inst::ConstBool { dst, value } => {
                let v = b.ins().iconst(types::I8, *value as i64);
                self.regs.insert(*dst, vec![v]);
            }
            Inst::ConstStr { dst, id } => {
                let ptr = self.addr(b, m, self.cx.strings[*id]);
                let len = b.ins().iconst(i64t, self.cx.ir.strings[*id].len() as i64);
                self.regs.insert(*dst, vec![ptr, len]);
            }
            Inst::LoadLocal { dst, local } => {
                let vals = self.load_local(b, *local);
                self.regs.insert(*dst, vals);
            }
            Inst::StoreLocal { local, src } => {
                let vals = self.regs[src].clone();
                self.store_local(b, *local, &vals);
            }
            Inst::StructNew { dst, sid, fields } => {
                let st = &self.cx.ir.structs[*sid as usize];
                let (offs, size) = st.layout();
                let size = b.ins().iconst(i64t, size.max(8));
                let p = self.alloc(b, m, size);
                for (k, f) in fields.iter().enumerate() {
                    for (w, v) in self.regs[f].clone().into_iter().enumerate() {
                        b.ins()
                            .store(runtime::flags(), v, p, offs[k] + 8 * w as i32);
                    }
                }
                self.regs.insert(*dst, vec![p]);
            }
            Inst::FieldGet {
                dst,
                sid,
                base,
                field,
            } => {
                let st = &self.cx.ir.structs[*sid as usize];
                let (offs, _) = st.layout();
                let p = self.val(base);
                let vals = flat(st.fields[*field].1)
                    .iter()
                    .enumerate()
                    .map(|(w, ty)| {
                        b.ins()
                            .load(*ty, runtime::flags(), p, offs[*field] + 8 * w as i32)
                    })
                    .collect();
                self.regs.insert(*dst, vals);
            }
            Inst::FieldSet {
                sid,
                base,
                field,
                value,
            } => {
                let (offs, _) = self.cx.ir.structs[*sid as usize].layout();
                let p = self.val(base);
                for (w, v) in self.regs[value].clone().into_iter().enumerate() {
                    b.ins()
                        .store(runtime::flags(), v, p, offs[*field] + 8 * w as i32);
                }
            }
            Inst::ArrayNew { dst, elem, items } => {
                let n = b.ins().iconst(i64t, items.len() as i64);
                let cap = b.ins().iconst(i64t, items.len().max(1) as i64);
                let arr = self.new_array(b, m, *elem, n, cap);
                let data = b.ins().load(i64t, runtime::flags(), arr, 16);
                for (k, it) in items.iter().enumerate() {
                    let addr = b.ins().iadd_imm_s(data, k as i64 * stride(*elem));
                    let vals = self.regs[it].clone();
                    Self::store_elem(b, *elem, addr, &vals);
                }
                self.regs.insert(*dst, vec![arr]);
            }
            Inst::ArrayFill {
                dst,
                elem,
                count,
                value,
            } => {
                let n = self.val(count);
                let neg = b.ins().icmp_imm_s(IntCC::SignedLessThan, n, 0);
                let ok = b.create_block();
                let fail = b.create_block();
                b.ins().brif(neg, fail, &[], ok, &[]);
                b.switch_to_block(fail);
                self.fail_with(
                    b,
                    m,
                    rt.neg_size_msg.expect("size message"),
                    runtime::NEG_SIZE_MSG.len(),
                );
                b.switch_to_block(ok);
                let one = b.ins().iconst(i64t, 1);
                let small = b.ins().icmp(IntCC::SignedLessThan, n, one);
                let cap = b.ins().select(small, one, n);
                let arr = self.new_array(b, m, *elem, n, cap);
                let data = b.ins().load(i64t, runtime::flags(), arr, 16);
                // for k in 0..n: data[k] = value
                let head = b.create_block();
                let body = b.create_block();
                let exit = b.create_block();
                b.append_block_param(head, i64t);
                let zero = b.ins().iconst(i64t, 0);
                b.ins().jump(head, &[zero.into()]);
                b.switch_to_block(head);
                let k = b.block_params(head)[0];
                let more = b.ins().icmp(IntCC::SignedLessThan, k, n);
                b.ins().brif(more, body, &[], exit, &[]);
                b.switch_to_block(body);
                let off = b.ins().imul_imm_s(k, stride(*elem));
                let addr = b.ins().iadd(data, off);
                let vals = self.regs[value].clone();
                Self::store_elem(b, *elem, addr, &vals);
                let k1 = b.ins().iadd_imm_s(k, 1);
                b.ins().jump(head, &[k1.into()]);
                b.switch_to_block(exit);
                self.regs.insert(*dst, vec![arr]);
            }
            Inst::ArrayGet {
                dst,
                elem,
                arr,
                index,
            } => {
                let (a, i) = (self.val(arr), self.val(index));
                let addr = self.elem_addr(b, m, *elem, a, i);
                let vals = Self::load_elem(b, *elem, addr);
                self.regs.insert(*dst, vals);
            }
            Inst::ArraySet {
                elem,
                arr,
                index,
                value,
            } => {
                let (a, i) = (self.val(arr), self.val(index));
                let addr = self.elem_addr(b, m, *elem, a, i);
                let vals = self.regs[value].clone();
                Self::store_elem(b, *elem, addr, &vals);
            }
            Inst::ArrayLen { dst, arr } => {
                let a = self.val(arr);
                let len = b.ins().load(i64t, runtime::flags(), a, 0);
                self.regs.insert(*dst, vec![len]);
            }
            Inst::ArrayPush { elem, arr, value } => {
                let a = self.val(arr);
                let len = b.ins().load(i64t, runtime::flags(), a, 0);
                let cap = b.ins().load(i64t, runtime::flags(), a, 8);
                let full = b.ins().icmp(IntCC::Equal, len, cap);
                let grow = b.create_block();
                let store = b.create_block();
                b.ins().brif(full, grow, &[], store, &[]);
                // Grow: twice the capacity, copy the elements word by word.
                b.switch_to_block(grow);
                let new_cap = b.ins().imul_imm_s(cap, 2);
                let bytes = b.ins().imul_imm_s(new_cap, stride(*elem));
                let new_data = self.alloc(b, m, bytes);
                let old_data = b.ins().load(i64t, runtime::flags(), a, 16);
                let words = b.ins().imul_imm_s(len, stride(*elem) / 8);
                let head = b.create_block();
                let body = b.create_block();
                let done = b.create_block();
                b.append_block_param(head, i64t);
                let zero = b.ins().iconst(i64t, 0);
                b.ins().jump(head, &[zero.into()]);
                b.switch_to_block(head);
                let k = b.block_params(head)[0];
                let more = b.ins().icmp(IntCC::SignedLessThan, k, words);
                b.ins().brif(more, body, &[], done, &[]);
                b.switch_to_block(body);
                let off = b.ins().imul_imm_s(k, 8);
                let src = b.ins().iadd(old_data, off);
                let dst_p = b.ins().iadd(new_data, off);
                let w = b.ins().load(i64t, runtime::flags(), src, 0);
                b.ins().store(runtime::flags(), w, dst_p, 0);
                let k1 = b.ins().iadd_imm_s(k, 1);
                b.ins().jump(head, &[k1.into()]);
                b.switch_to_block(done);
                b.ins().store(runtime::flags(), new_data, a, 16);
                b.ins().store(runtime::flags(), new_cap, a, 8);
                b.ins().jump(store, &[]);
                b.switch_to_block(store);
                let data = b.ins().load(i64t, runtime::flags(), a, 16);
                let off = b.ins().imul_imm_s(len, stride(*elem));
                let addr = b.ins().iadd(data, off);
                let vals = self.regs[value].clone();
                Self::store_elem(b, *elem, addr, &vals);
                let len1 = b.ins().iadd_imm_s(len, 1);
                b.ins().store(runtime::flags(), len1, a, 0);
            }
            Inst::Line { line, file, .. } => {
                self.loc = srcloc(*file as u32, *line);
                b.set_srcloc(self.loc);
            }
            Inst::LoadGlobal { dst, global } => {
                let addr = self.addr(b, m, self.cx.globals[*global]);
                let ty = self.cx.ir.globals[*global].ty;
                let vals = flat(ty)
                    .iter()
                    .enumerate()
                    .map(|(i, t)| b.ins().load(*t, runtime::flags(), addr, 8 * i as i32))
                    .collect();
                self.regs.insert(*dst, vals);
            }
            Inst::StoreGlobal { global, src } => {
                let addr = self.addr(b, m, self.cx.globals[*global]);
                for (i, v) in self.regs[src].clone().into_iter().enumerate() {
                    b.ins().store(runtime::flags(), v, addr, 8 * i as i32);
                }
            }
            Inst::Bin { dst, op, lhs, rhs } => {
                let (l, r) = (self.val(lhs), self.val(rhs));
                let v = match op {
                    IrBinOp::Add => b.ins().iadd(l, r),
                    IrBinOp::Sub => b.ins().isub(l, r),
                    IrBinOp::Mul => b.ins().imul(l, r),
                    IrBinOp::Div => self.div_rem(b, m, false, l, r),
                    IrBinOp::Rem => self.div_rem(b, m, true, l, r),
                };
                self.regs.insert(*dst, vec![v]);
            }
            Inst::Neg { dst, src } => {
                let v = b.ins().ineg(self.val(src));
                self.regs.insert(*dst, vec![v]);
            }
            Inst::Not { dst, src } => {
                let v = b.ins().icmp_imm_s(IntCC::Equal, self.val(src), 0);
                self.regs.insert(*dst, vec![v]);
            }
            Inst::Cmp { dst, op, lhs, rhs } => {
                let cc = match op {
                    IrCmp::Eq => IntCC::Equal,
                    IrCmp::Ne => IntCC::NotEqual,
                    IrCmp::Lt => IntCC::SignedLessThan,
                    IrCmp::Le => IntCC::SignedLessThanOrEqual,
                    IrCmp::Gt => IntCC::SignedGreaterThan,
                    IrCmp::Ge => IntCC::SignedGreaterThanOrEqual,
                };
                let v = b.ins().icmp(cc, self.val(lhs), self.val(rhs));
                self.regs.insert(*dst, vec![v]);
            }
            Inst::StrEq { dst, lhs, rhs } => {
                let mut args = self.regs[lhs].clone();
                args.extend(self.regs[rhs].iter().copied());
                let f = m.declare_func_in_func(rt.str_eq.expect("str_eq"), b.func);
                let call = b.ins().call(f, &args);
                self.regs.insert(*dst, vec![b.inst_results(call)[0]]);
            }
            Inst::Select {
                dst,
                cond,
                if_true,
                if_false,
            } => {
                let c = self.val(cond);
                let vals = self.regs[if_true]
                    .clone()
                    .into_iter()
                    .zip(self.regs[if_false].clone())
                    .map(|(t, f)| b.ins().select(c, t, f))
                    .collect();
                self.regs.insert(*dst, vals);
            }
            Inst::WriteStr { src, newline } => {
                let (ptr, len) = (self.regs[src][0], self.regs[src][1]);
                let fd = b.ins().iconst(i64t, STDOUT);
                let f = m.declare_func_in_func(rt.write_all.expect("write_all"), b.func);
                b.ins().call(f, &[fd, ptr, len]);
                if *newline {
                    rt.write_data(b, m, STDOUT, rt.newline.expect("newline"), 1);
                }
            }
            Inst::WriteI64 { src, newline } => {
                let nl = b.ins().iconst(i64t, *newline as i64);
                let f = m.declare_func_in_func(rt.print_i64.expect("print_i64"), b.func);
                b.ins().call(f, &[self.val(src), nl]);
            }
            Inst::StrLen { dst, src } => {
                self.regs.insert(*dst, vec![self.regs[src][1]]);
            }
            Inst::StrConcat { dst, a, b: bb } => {
                let (pa, la) = (self.regs[a][0], self.regs[a][1]);
                let (pb, lb) = (self.regs[bb][0], self.regs[bb][1]);
                let len = b.ins().iadd(la, lb);
                // The memory is zero-filled, so the result ends with NUL.
                let size = b.ins().iadd_imm_s(len, 1);
                let p = self.alloc(b, m, size);
                Self::copy_bytes(b, p, pa, la);
                let second = b.ins().iadd(p, la);
                Self::copy_bytes(b, second, pb, lb);
                self.regs.insert(*dst, vec![p, len]);
            }
            Inst::StrByte { dst, src, index } => {
                let (p, len) = (self.regs[src][0], self.regs[src][1]);
                let i = self.val(index);
                let inside = b.ins().icmp(IntCC::UnsignedLessThan, i, len);
                self.check(b, m, inside);
                let at = b.ins().iadd(p, i);
                let v = b.ins().uload8(i64t, runtime::flags(), at, 0);
                self.regs.insert(*dst, vec![v]);
            }
            Inst::StrSlice {
                dst,
                src,
                start,
                end,
            } => {
                let (p, len) = (self.regs[src][0], self.regs[src][1]);
                let (s0, e0) = (self.val(start), self.val(end));
                // 0 <= start <= end <= len (unsigned compares reject negatives).
                let a_ok = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, s0, e0);
                let b_ok = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, e0, len);
                let ok = b.ins().band(a_ok, b_ok);
                self.check(b, m, ok);
                let n = b.ins().isub(e0, s0);
                let size = b.ins().iadd_imm_s(n, 1);
                let out = self.alloc(b, m, size);
                let from = b.ins().iadd(p, s0);
                Self::copy_bytes(b, out, from, n);
                self.regs.insert(*dst, vec![out, n]);
            }
            Inst::IntToStr { dst, src } => {
                // Digits are written backwards into a 24-byte buffer, then copied.
                let v = self.val(src);
                let size = b.ins().iconst(i64t, 24);
                let buf = self.alloc(b, m, size);
                let neg = b.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                // |v| as unsigned (i64::MIN stays 2^63, which is correct unsigned).
                let negv = b.ins().ineg(v);
                let mag = b.ins().select(neg, negv, v);
                let head = b.create_block();
                let body = b.create_block();
                let done = b.create_block();
                b.append_block_param(head, i64t); // remaining value
                b.append_block_param(head, i64t); // write position
                b.append_block_param(done, i64t); // first digit
                let pos0 = b.ins().iconst(i64t, 23);
                b.ins().jump(head, &[mag.into(), pos0.into()]);
                b.switch_to_block(head);
                let (x, pos) = (b.block_params(head)[0], b.block_params(head)[1]);
                b.ins().jump(body, &[]);
                b.switch_to_block(body);
                let q = b.ins().udiv_imm_u(x, 10);
                let q10 = b.ins().imul_imm_s(q, 10);
                let digit = b.ins().isub(x, q10);
                let ch = b.ins().iadd_imm_s(digit, b'0' as i64);
                let pos1 = b.ins().iadd_imm_s(pos, -1);
                let at = b.ins().iadd(buf, pos1);
                b.ins().istore8(runtime::flags(), ch, at, 0);
                let more = b.ins().icmp_imm_s(IntCC::NotEqual, q, 0);
                b.ins()
                    .brif(more, head, &[q.into(), pos1.into()], done, &[pos1.into()]);
                b.switch_to_block(done);
                let mut first = b.block_params(done)[0];
                let sign = b.create_block();
                let fin = b.create_block();
                b.append_block_param(fin, i64t);
                b.ins().brif(neg, sign, &[], fin, &[first.into()]);
                b.switch_to_block(sign);
                let p2 = b.ins().iadd_imm_s(first, -1);
                let at = b.ins().iadd(buf, p2);
                let minus = b.ins().iconst(i64t, b'-' as i64);
                b.ins().istore8(runtime::flags(), minus, at, 0);
                b.ins().jump(fin, &[p2.into()]);
                b.switch_to_block(fin);
                first = b.block_params(fin)[0];
                let ptr = b.ins().iadd(buf, first);
                let end = b.ins().iconst(i64t, 23);
                let len = b.ins().isub(end, first);
                self.regs.insert(*dst, vec![ptr, len]);
            }
            Inst::Call { dst, func, args } => {
                let external = self.cx.ir.functions[*func].external.is_some();
                let argv: Vec<Value> = args
                    .iter()
                    .flat_map(|a| {
                        let v = &self.regs[a];
                        // A string goes to C as its (NUL-terminated) pointer only.
                        if external { v[..1].to_vec() } else { v.clone() }
                    })
                    .collect();
                let f = m.declare_func_in_func(self.cx.funcs[*func], b.func);
                let call = b.ins().call(f, &argv);
                if let Some(d) = dst {
                    self.regs.insert(*d, b.inst_results(call).to_vec());
                }
            }
            Inst::Ret { src } => {
                let vals: Vec<Value> = src.map(|s| self.regs[&s].clone()).unwrap_or_default();
                b.ins().return_(&vals);
                return true;
            }
            Inst::Shell { dst, cmd } => {
                let (ptr, len) = (self.regs[cmd][0], self.regs[cmd][1]);
                let f = m.declare_func_in_func(rt.shell.expect("shell"), b.func);
                let call = b.ins().call(f, &[ptr, len]);
                self.regs.insert(*dst, vec![b.inst_results(call)[0]]);
            }
            Inst::ExitOnFailure { status } => {
                let s = self.val(status);
                let fail = b.create_block();
                let ok = b.create_block();
                b.ins().brif(s, fail, &[], ok, &[]);
                b.switch_to_block(fail);
                // 啟動失敗（-1）依 Shell 慣例以 127 結束；其餘直接傳遞子程序的結束碼。
                let neg = b.ins().icmp_imm_s(IntCC::SignedLessThan, s, 0);
                let c127 = b.ins().iconst(i64t, 127);
                let code = b.ins().select(neg, c127, s);
                let code = b.ins().ireduce(types::I32, code);
                rt.exit(b, m, code);
                b.switch_to_block(ok);
            }
            Inst::If {
                cond,
                then_body,
                else_body,
            } => {
                let then_b = b.create_block();
                let else_b = b.create_block();
                b.ins().brif(self.val(cond), then_b, &[], else_b, &[]);
                let mut merge = None;
                for (blk, body) in [(then_b, then_body), (else_b, else_body)] {
                    b.switch_to_block(blk);
                    if !self.block(b, m, body) {
                        let mg = *merge.get_or_insert_with(|| b.create_block());
                        b.ins().jump(mg, &[]);
                    }
                }
                match merge {
                    Some(mg) => b.switch_to_block(mg),
                    // Every branch left (return / break / continue): nothing follows.
                    None => return true,
                }
            }
            Inst::While {
                cond_body,
                cond,
                body,
            } => {
                let header = b.create_block();
                let body_b = b.create_block();
                let exit = b.create_block();
                let loop_loc = self.loc;
                b.ins().jump(header, &[]);
                // The condition is recomputed at the top of every iteration.
                b.switch_to_block(header);
                if !loop_loc.is_default() {
                    b.set_srcloc(loop_loc);
                }
                self.block(b, m, cond_body);
                match cond {
                    Some(c) => {
                        b.ins().brif(self.val(c), body_b, &[], exit, &[]);
                    }
                    None => {
                        b.ins().jump(body_b, &[]);
                    }
                }
                b.switch_to_block(body_b);
                self.loops.push((header, exit));
                if !self.block(b, m, body) {
                    b.ins().jump(header, &[]);
                }
                self.loops.pop();
                b.switch_to_block(exit);
            }
            Inst::For {
                var,
                start,
                end,
                inclusive,
                body,
            } => {
                // start / end were evaluated once, before the loop.
                let (s, e) = (self.val(start), self.val(end));
                let loop_loc = self.loc;
                let body_b = b.create_block();
                let latch = b.create_block();
                let exit = b.create_block();
                let cc = if *inclusive {
                    IntCC::SignedLessThanOrEqual
                } else {
                    IntCC::SignedLessThan
                };
                let enter = b.ins().icmp(cc, s, e);
                self.store_local(b, *var, &[s]);
                b.ins().brif(enter, body_b, &[], exit, &[]);

                b.switch_to_block(body_b);
                self.loops.push((latch, exit));
                if !self.block(b, m, body) {
                    b.ins().jump(latch, &[]);
                }
                self.loops.pop();

                // `continue` lands here. The counter is compared before it is
                // incremented, so `..=i64::MAX` ends without overflowing.
                b.switch_to_block(latch);
                if !loop_loc.is_default() {
                    b.set_srcloc(loop_loc);
                }
                let i = self.load_local(b, *var)[0];
                if *inclusive {
                    let step = b.create_block();
                    let done = b.ins().icmp(IntCC::Equal, i, e);
                    b.ins().brif(done, exit, &[], step, &[]);
                    b.switch_to_block(step);
                    let next = b.ins().iadd_imm_s(i, 1);
                    self.store_local(b, *var, &[next]);
                    b.ins().jump(body_b, &[]);
                } else {
                    // i < end, so i + 1 <= i64::MAX.
                    let next = b.ins().iadd_imm_s(i, 1);
                    self.store_local(b, *var, &[next]);
                    let more = b.ins().icmp(IntCC::SignedLessThan, next, e);
                    b.ins().brif(more, body_b, &[], exit, &[]);
                }
                b.switch_to_block(exit);
            }
            Inst::Break => {
                let (_, brk) = *self.loops.last().expect("type checking: break in a loop");
                b.ins().jump(brk, &[]);
                return true;
            }
            Inst::Continue => {
                let (cont, _) = *self
                    .loops
                    .last()
                    .expect("type checking: continue in a loop");
                b.ins().jump(cont, &[]);
                return true;
            }
        }
        false
    }
}

/// 程式中用到哪些執行期功能（用來決定要產生哪些輔助程式碼）。
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Uses {
    pub write_str: bool,
    pub newline: bool,
    pub write_i64: bool,
    pub div: bool,
    pub rem: bool,
    pub str_eq: bool,
    pub shell: bool,
    pub exit_on_failure: bool,
    /// Arrays: heap allocation and bounds checks.
    pub alloc: bool,
}

impl Uses {
    fn scan(ir: &IrModule) -> Uses {
        let mut u = Uses::default();
        for inst in ir.all_insts() {
            match inst {
                Inst::WriteStr { newline, .. } => {
                    u.write_str = true;
                    u.newline |= *newline;
                }
                Inst::WriteI64 { .. } => u.write_i64 = true,
                Inst::Bin {
                    op: IrBinOp::Div, ..
                } => u.div = true,
                Inst::Bin {
                    op: IrBinOp::Rem, ..
                } => u.rem = true,
                Inst::StrEq { .. } => u.str_eq = true,
                Inst::Shell { .. } => u.shell = true,
                Inst::ExitOnFailure { .. } => u.exit_on_failure = true,
                Inst::StructNew { .. }
                | Inst::StrConcat { .. }
                | Inst::StrByte { .. }
                | Inst::StrSlice { .. }
                | Inst::IntToStr { .. }
                | Inst::ArrayNew { .. }
                | Inst::ArrayFill { .. }
                | Inst::ArrayGet { .. }
                | Inst::ArraySet { .. }
                | Inst::ArrayPush { .. } => u.alloc = true,
                _ => {}
            }
        }
        u
    }

    pub fn write_all(&self) -> bool {
        self.write_str || self.write_i64 || self.div || self.rem || self.shell || self.alloc
    }

    pub fn exit(&self) -> bool {
        self.div || self.rem || self.exit_on_failure || self.alloc
    }
}

impl Gen {
    /// A writable global variable with its compile-time initial value.
    fn global_var(
        &mut self,
        g: &IrGlobal,
        strings: &[DataId],
        ir: &IrModule,
    ) -> Result<DataId, String> {
        let id = self
            .module
            .declare_anonymous_data(true, false)
            .map_err(err("failed to declare data"))?;
        let mut d = DataDescription::new();
        // x86_64 and ARM64 are both little-endian on every supported OS.
        match g.init {
            GlobalInit::I64(v) => d.define(Box::new(v.to_le_bytes())),
            GlobalInit::Bool(v) => d.define(Box::new([v as u8])),
            GlobalInit::Str(s) => {
                let mut bytes = [0u8; 16];
                bytes[8..].copy_from_slice(&(ir.strings[s].len() as i64).to_le_bytes());
                d.define(Box::new(bytes));
                let gv = self.module.declare_data_in_data(strings[s], &mut d);
                d.write_data_addr(0, gv, 0);
            }
        }
        d.set_align(8);
        self.module
            .define_data(id, &d)
            .map_err(err("failed to define data"))?;
        Ok(id)
    }
}

/// 將 IR 編譯成指定目標的目的檔位元組。
pub fn compile_object(ir: &IrModule, target: Target, opt: OptLevel) -> Result<Vec<u8>, String> {
    compile_object_with(ir, target, opt, None)
}

/// Like [`compile_object`]; with `debug`, every local lives in a stack slot, frame
/// pointers are kept, and DWARF (ELF / Mach-O) or CodeView (COFF) debug information
/// describing `debug`'s source file is added to the object file.
pub fn compile_object_with(
    ir: &IrModule,
    target: Target,
    opt: OptLevel,
    debug: Option<&debuginfo::DebugSource>,
) -> Result<Vec<u8>, String> {
    let triple = Triple::from_str(target.triple()).map_err(err("invalid target triple"))?;
    let mut flags = settings::builder();
    flags
        .set("opt_level", opt.cranelift_name())
        .map_err(err("invalid Cranelift setting"))?;
    if debug.is_some() {
        // A debugger walks the stack through the frame-pointer chain and finds
        // locals relative to the frame pointer.
        flags
            .set("preserve_frame_pointers", "true")
            .map_err(err("invalid Cranelift setting"))?;
    }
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
        .map_err(err("invalid Cranelift setting"))?;
    let isa = isa::lookup(triple)
        .map_err(err("target not supported by Cranelift"))?
        .finish(settings::Flags::new(flags))
        .map_err(err("failed to create the target ISA"))?;
    let builder = ObjectBuilder::new(isa, "runx", default_libcall_names())
        .map_err(err("failed to create the object file"))?;
    let mut g = Gen {
        module: ObjectModule::new(builder),
        ctx: Context::new(),
        fctx: FunctionBuilderContext::new(),
        target,
        imports: HashMap::new(),
        debug: false,
    };
    let want_debug = debug.is_some();
    let mut fdebug: Vec<debuginfo::FuncDebug> = Vec::new();

    let uses = Uses::scan(ir);
    let rt = runtime::build(&mut g, uses)?;

    let strings: Vec<DataId> = ir
        .strings
        .iter()
        .map(|s| g.data(s))
        .collect::<Result<_, _>>()?;
    // 全域變數：可寫入的原生資料區，初始值在編譯期就已寫好。
    let globals: Vec<DataId> = ir
        .globals
        .iter()
        .map(|gl| g.global_var(gl, &strings, ir))
        .collect::<Result<_, _>>()?;

    // 先宣告所有自訂函數（支援前向引用、互相呼叫與遞迴），再逐一定義。
    let mut funcs = Vec::new();
    let mut sigs = Vec::new();
    for (i, f) in ir.functions.iter().enumerate() {
        if let Some(x) = &f.external {
            // C ABI: int = int64_t, bool = 8-bit bool, string = const char* (runX
            // strings always end with NUL, so only the pointer is passed).
            let params: Vec<types::Type> = f
                .params
                .iter()
                .map(|t| {
                    if *t == IrType::Bool {
                        types::I8
                    } else {
                        types::I64
                    }
                })
                .collect();
            let rets: Vec<types::Type> = f.ret.map(flat).unwrap_or(&[]).to_vec();
            let sig = g.sig(&params, &rets);
            funcs.push(g.declare(&x.symbol, Linkage::Import, &sig)?);
            sigs.push(sig);
            continue;
        }
        let params: Vec<types::Type> = f.params.iter().flat_map(|t| flat(*t)).copied().collect();
        let rets: Vec<types::Type> = f.ret.map(flat).unwrap_or(&[]).to_vec();
        let sig = g.sig(&params, &rets);
        funcs.push(g.declare(&mangle(i, &f.name), Linkage::Local, &sig)?);
        sigs.push(sig);
    }
    let cx = BodyCx {
        rt,
        funcs: &funcs,
        strings: &strings,
        globals: &globals,
        ir,
    };
    g.debug = want_debug;
    for (i, f) in ir.functions.iter().enumerate() {
        if f.external.is_some() {
            continue;
        }
        let mut slots = Vec::new();
        let info = g.define(funcs[i], sigs[i].clone(), |b, m| {
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            if want_debug {
                b.set_srcloc(srcloc(debuginfo::PROLOGUE_FILE, f.line));
            }
            let params = b.block_params(entry).to_vec();
            let (left, s) = cx.lower(
                b,
                m,
                &f.locals,
                f.params.len(),
                &params,
                &f.body,
                want_debug,
            );
            slots = s;
            if !left {
                if f.ret.is_none() {
                    b.ins().return_(&[]);
                } else {
                    // The type checker guarantees every path of a non-void function
                    // returns, so this point is unreachable.
                    b.ins().trap(TrapCode::unwrap_user(2));
                }
            }
        })?;
        if let Some(info) = info {
            fdebug.push(debuginfo::FuncDebug::new(
                funcs[i],
                f.name.clone(),
                f.line,
                f.params.len(),
                f.ret,
                &f.locals,
                &f.local_names,
                &slots,
                info,
            ));
        }
    }

    // runx_main(arg) -> i32：依序執行所有 --run 與 --main。
    // arg：Linux 為進入時的堆疊指標（用來找環境變數）、macOS 為 envp、Windows 為 0。
    let main_sig = g.sig(&[types::I64], &[types::I32]);
    let main = g.declare("runx_main", Linkage::Export, &main_sig)?;
    let os = target.os;
    let main_line = first_line(&ir.body);
    let mut main_slots = Vec::new();
    let main_info = g.define(main, main_sig, |b, m| {
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        if want_debug {
            b.set_srcloc(srcloc(debuginfo::PROLOGUE_FILE, main_line));
        }
        let arg = b.block_params(entry)[0];
        if let Some(envp) = rt.envp {
            let envp_val = match os {
                Os::Linux => {
                    // 堆疊：argc, argv[0..argc], NULL, envp[0], …
                    let argc = b.ins().load(types::I64, runtime::flags(), arg, 0);
                    let off = b.ins().imul_imm_s(argc, 8);
                    let p = b.ins().iadd(arg, off);
                    b.ins().iadd_imm_s(p, 16)
                }
                _ => arg,
            };
            let gv = m.declare_data_in_func(envp, b.func);
            let addr = b.ins().symbol_value(types::I64, gv);
            b.ins().store(runtime::flags(), envp_val, addr, 0);
        }
        let (left, s) = cx.lower(b, m, &ir.locals, 0, &[], &ir.body, want_debug);
        main_slots = s;
        if !left {
            let zero = b.ins().iconst(types::I32, 0);
            b.ins().return_(&[zero]);
        }
    })?;
    if let Some(info) = main_info {
        fdebug.push(debuginfo::FuncDebug::new(
            main,
            "runx_main".to_string(),
            main_line,
            0,
            None,
            &ir.locals,
            &ir.local_names,
            &main_slots,
            info,
        ));
    }
    g.debug = false;

    runtime::entry(&mut g, rt, main)?;

    let mut product = g.module.finish();
    if target.os == Os::Linux {
        runtime::patch_linux_stubs(&mut product, target.arch, rt, main)?;
    }
    if let Some(src) = debug {
        let gdebug: Vec<debuginfo::GlobalDebug> = ir
            .globals
            .iter()
            .zip(&globals)
            .map(|(gl, id)| debuginfo::GlobalDebug {
                name: gl.name.clone(),
                ty: gl.ty,
                symbol: product.data_symbol(*id),
            })
            .collect();
        debuginfo::emit(&mut product, target, src, &fdebug, &gdebug, &ir.structs)?;
    }
    product
        .emit()
        .map_err(err("failed to write the object file"))
}

/// The line of the first statement (for the prologue of the entry point).
fn first_line(body: &[Inst]) -> u32 {
    let mut line = 1;
    let mut found = false;
    crate::ir::walk(body, &mut |i| {
        if let (false, Inst::Line { line: l, .. }) = (found, i) {
            line = *l;
            found = true;
        }
    });
    line
}

/// 呼叫後不會返回的函式（exit）之後，用 trap 結束目前的區塊。
fn unreachable_after_call(b: &mut FunctionBuilder) {
    b.ins().trap(TrapCode::unwrap_user(1));
}

/// Human-readable summary of which runtime pieces a module needs (for `--debug`).
pub fn describe_runtime(ir: &IrModule) -> String {
    let u = Uses::scan(ir);
    let mut parts = Vec::new();
    if u.write_all() {
        parts.push("write");
    }
    if u.write_i64 {
        parts.push("print_i64");
    }
    if u.div {
        parts.push("div-by-zero check");
    }
    if u.rem {
        parts.push("rem-by-zero check");
    }
    if u.str_eq {
        parts.push("str_eq");
    }
    if u.shell {
        parts.push("shell");
    }
    if u.exit() {
        parts.push("exit");
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join(", ")
    }
}
