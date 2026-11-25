//! 原生程式碼產生：runX IR → Cranelift IR → 目的檔（COFF / ELF / Mach-O）。
//!
//! - 每個自訂函數都編譯成一個真正的原生函數（遵守目標平台預設的呼叫慣例）。
//! - 所有 `--run` 指令與 `--main` 區塊依原始碼順序整合在 `runx_main` 中，
//!   由各平台唯一的作業系統進入點呼叫。
//! - 執行期（輸出、結束、Shell）只產生程式實際用到的部分，見 [`runtime`]。

mod runtime;

use std::collections::HashMap;
use std::str::FromStr;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AbiParam, Function, GlobalValueData, InstBuilder, Signature, TrapCode, UserFuncName, Value,
    types,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, isa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use target_lexicon::Triple;

use crate::ir::{Inst, IrBinOp, IrModule, IrType, VReg};
use crate::target::{Arch, Os, Target};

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

pub(crate) struct Gen {
    module: ObjectModule,
    ctx: Context,
    fctx: FunctionBuilderContext,
    target: Target,
    imports: HashMap<&'static str, FuncId>,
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
            .map_err(err("failed to generate machine code"))?;
        self.module.clear_context(&mut self.ctx);
        Ok(())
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

/// 把 runX 型別攤平成 Cranelift 型別（string = 指標 + 長度）。
fn flat(t: IrType) -> &'static [types::Type] {
    match t {
        IrType::I64 => &[types::I64],
        IrType::Str => &[types::I64, types::I64],
    }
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
    ir: &'a IrModule,
}

impl BodyCx<'_> {
    /// 產生一段指令序列。`params` 為函數參數（已攤平）；回傳是否已經以 return 結束。
    fn lower(
        &self,
        b: &mut FunctionBuilder,
        m: &mut ObjectModule,
        locals: &[IrType],
        n_params: usize,
        params: &[Value],
        insts: &[Inst],
    ) -> bool {
        let i64t = types::I64;
        // 每個 local 對應 1 個（int）或 2 個（string：指標、長度）Cranelift 變數。
        let mut param_vals = params.iter().copied();
        let vars: Vec<Vec<Variable>> = locals
            .iter()
            .enumerate()
            .map(|(i, t)| {
                flat(*t)
                    .iter()
                    .map(|_| {
                        let v = b.declare_var(i64t);
                        let init = if i < n_params {
                            param_vals.next().expect("parameter count matches")
                        } else {
                            b.ins().iconst(i64t, 0)
                        };
                        b.def_var(v, init);
                        v
                    })
                    .collect()
            })
            .collect();
        let mut regs: HashMap<VReg, Vec<Value>> = HashMap::new();
        let rt = self.rt;

        for inst in insts {
            match inst {
                Inst::ConstI64 { dst, value } => {
                    let v = b.ins().iconst(i64t, *value);
                    regs.insert(*dst, vec![v]);
                }
                Inst::ConstStr { dst, id } => {
                    let gv = m.declare_data_in_func(self.strings[*id], b.func);
                    let ptr = b.ins().symbol_value(i64t, gv);
                    let len = b.ins().iconst(i64t, self.ir.strings[*id].len() as i64);
                    regs.insert(*dst, vec![ptr, len]);
                }
                Inst::LoadLocal { dst, local } => {
                    let vals = vars[*local].iter().map(|v| b.use_var(*v)).collect();
                    regs.insert(*dst, vals);
                }
                Inst::StoreLocal { local, src } => {
                    for (var, val) in vars[*local].iter().zip(&regs[src]) {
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
                            let msg = rt
                                .div_msg
                                .expect("division message is emitted when division is used");
                            rt.write_data(b, m, STDERR, msg, DIV_ZERO_MSG.len());
                            let code = b.ins().iconst(types::I32, 1);
                            rt.exit(b, m, code);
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
                    let f = m.declare_func_in_func(rt.write_all.expect("write_all"), b.func);
                    b.ins().call(f, &[fd, ptr, len]);
                    if *newline {
                        rt.write_data(b, m, STDOUT, rt.newline.expect("newline"), 1);
                    }
                }
                Inst::WriteI64 { src, newline } => {
                    let nl = b.ins().iconst(i64t, *newline as i64);
                    let f = m.declare_func_in_func(rt.print_i64.expect("print_i64"), b.func);
                    b.ins().call(f, &[regs[src][0], nl]);
                }
                Inst::StrLen { dst, src } => {
                    regs.insert(*dst, vec![regs[src][1]]);
                }
                Inst::Call { dst, func, args } => {
                    let argv: Vec<Value> = args.iter().flat_map(|a| regs[a].clone()).collect();
                    let f = m.declare_func_in_func(self.funcs[*func], b.func);
                    let call = b.ins().call(f, &argv);
                    if let Some(d) = dst {
                        regs.insert(*d, b.inst_results(call).to_vec());
                    }
                }
                Inst::Ret { src } => {
                    let vals: Vec<Value> = src.map(|s| regs[&s].clone()).unwrap_or_default();
                    b.ins().return_(&vals);
                    return true;
                }
                Inst::Shell { dst, cmd } => {
                    let (ptr, len) = (regs[cmd][0], regs[cmd][1]);
                    let f = m.declare_func_in_func(rt.shell.expect("shell"), b.func);
                    let call = b.ins().call(f, &[ptr, len]);
                    regs.insert(*dst, vec![b.inst_results(call)[0]]);
                }
                Inst::ExitOnFailure { status } => {
                    let s = regs[status][0];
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
    pub shell: bool,
    pub exit_on_failure: bool,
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
                Inst::Shell { .. } => u.shell = true,
                Inst::ExitOnFailure { .. } => u.exit_on_failure = true,
                _ => {}
            }
        }
        u
    }

    pub fn write_all(&self) -> bool {
        self.write_str || self.write_i64 || self.div || self.shell
    }

    pub fn exit(&self) -> bool {
        self.div || self.exit_on_failure
    }
}

/// 將 IR 編譯成指定目標的目的檔位元組。
pub fn compile_object(ir: &IrModule, target: Target, opt: OptLevel) -> Result<Vec<u8>, String> {
    let triple = Triple::from_str(target.triple()).map_err(err("invalid target triple"))?;
    let mut flags = settings::builder();
    flags
        .set("opt_level", opt.cranelift_name())
        .map_err(err("invalid Cranelift setting"))?;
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
    };

    let uses = Uses::scan(ir);
    let rt = runtime::build(&mut g, uses)?;

    let strings: Vec<DataId> = ir
        .strings
        .iter()
        .map(|s| g.data(s))
        .collect::<Result<_, _>>()?;

    // 先宣告所有自訂函數（支援前向引用、互相呼叫與遞迴），再逐一定義。
    let mut funcs = Vec::new();
    let mut sigs = Vec::new();
    for (i, f) in ir.functions.iter().enumerate() {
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
        ir,
    };
    for (i, f) in ir.functions.iter().enumerate() {
        g.define(funcs[i], sigs[i].clone(), |b, m| {
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            let params = b.block_params(entry).to_vec();
            if !cx.lower(b, m, &f.locals, f.params.len(), &params, &f.body) {
                b.ins().return_(&[]);
            }
        })?;
    }

    // runx_main(arg) -> i32：依序執行所有 --run 與 --main。
    // arg：Linux 為進入時的堆疊指標（用來找環境變數）、macOS 為 envp、Windows 為 0。
    let main_sig = g.sig(&[types::I64], &[types::I32]);
    let main = g.declare("runx_main", Linkage::Export, &main_sig)?;
    let os = target.os;
    g.define(main, main_sig, |b, m| {
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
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
        cx.lower(b, m, &ir.locals, 0, &[], &ir.body);
        let zero = b.ins().iconst(types::I32, 0);
        b.ins().return_(&[zero]);
    })?;

    runtime::entry(&mut g, rt, main)?;

    let mut product = g.module.finish();
    if target.os == Os::Linux {
        runtime::patch_linux_stubs(&mut product, target.arch, rt, main)?;
    }
    product
        .emit()
        .map_err(err("failed to write the object file"))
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
