//! runX IR：與 CPU 架構無關的三位址中間表示。
//!
//! 每個值都存放在虛擬暫存器（`VReg`）中，只會被指定一次；
//! 原始碼的變數則對應到可重複寫入的區域槽（local）。
//! 一個模組包含：
//! - 進入點（`locals` / `vregs` / `body`）：依原始碼順序排列的 `--run` 指令與 `--main` 區塊；
//! - 自訂函數（`functions`）：只保留從進入點可以呼叫到的函數。
//!
//! 後端負責把 IR 降轉為各架構的機器碼。

use std::fmt;

use crate::ast::BinOp;
use crate::stdlib::Builtin;
use crate::typeck::{TExpr, TExprKind, TFunction, TStmt, TypedProgram};
use crate::types::Type;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrType {
    I64,
    /// 字串：(指標, 位元組長度)。字串內容一律以 NUL 結尾（長度不含 NUL）。
    Str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VReg(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrBinOp {
    Add,
    Sub,
    Mul,
    /// 有號除法；除以 0 時在執行期回報錯誤並結束程式
    Div,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inst {
    ConstI64 {
        dst: VReg,
        value: i64,
    },
    /// 參照字串常數表中的第 `id` 個字串
    ConstStr {
        dst: VReg,
        id: usize,
    },
    LoadLocal {
        dst: VReg,
        local: usize,
    },
    StoreLocal {
        local: usize,
        src: VReg,
    },
    Bin {
        dst: VReg,
        op: IrBinOp,
        lhs: VReg,
        rhs: VReg,
    },
    Neg {
        dst: VReg,
        src: VReg,
    },
    /// 將字串輸出到標準輸出
    WriteStr {
        src: VReg,
        newline: bool,
    },
    /// 將整數以十進位輸出到標準輸出
    WriteI64 {
        src: VReg,
        newline: bool,
    },
    StrLen {
        dst: VReg,
        src: VReg,
    },
    /// 呼叫第 `func` 個自訂函數
    Call {
        dst: Option<VReg>,
        func: usize,
        args: Vec<VReg>,
    },
    /// 從函數返回
    Ret {
        src: Option<VReg>,
    },
    /// 執行 Shell 指令並等待結束；`dst` 為結束碼（啟動失敗為 -1）
    Shell {
        dst: VReg,
        cmd: VReg,
    },
    /// `--run shell(…)` 失敗時以該結束碼結束程式（啟動失敗為 127）
    ExitOnFailure {
        status: VReg,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrFunction {
    pub name: String,
    pub params: Vec<IrType>,
    /// None 表示 void
    pub ret: Option<IrType>,
    /// 區域槽型別；前 `params.len()` 個是參數
    pub locals: Vec<IrType>,
    pub vregs: Vec<IrType>,
    pub body: Vec<Inst>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrModule {
    /// 字串常數表（UTF-8 位元組）
    pub strings: Vec<Vec<u8>>,
    /// 自訂函數（已移除未被使用的函數）
    pub functions: Vec<IrFunction>,
    /// 進入點的區域槽型別
    pub locals: Vec<IrType>,
    /// 進入點的虛擬暫存器型別
    pub vregs: Vec<IrType>,
    /// 進入點的指令序列
    pub body: Vec<Inst>,
}

impl IrModule {
    /// 走訪模組中所有指令（進入點與函數）。
    pub fn all_insts(&self) -> impl Iterator<Item = &Inst> {
        self.body
            .iter()
            .chain(self.functions.iter().flat_map(|f| f.body.iter()))
    }
}

fn ir_type(t: Type) -> Option<IrType> {
    match t {
        Type::Int => Some(IrType::I64),
        Type::Str => Some(IrType::Str),
        Type::Void => None,
    }
}

/// 單一函數（或進入點）的降轉狀態。
struct FnLowerer<'a> {
    strings: &'a mut Vec<Vec<u8>>,
    locals: Vec<IrType>,
    vregs: Vec<IrType>,
    body: Vec<Inst>,
    /// 各自訂函數的回傳型別
    fn_rets: &'a [Option<IrType>],
}

impl FnLowerer<'_> {
    fn vreg(&mut self, ty: IrType) -> VReg {
        self.vregs.push(ty);
        VReg(self.vregs.len() as u32 - 1)
    }

    fn intern(&mut self, s: &str) -> usize {
        let bytes = s.as_bytes();
        if let Some(i) = self.strings.iter().position(|b| b == bytes) {
            return i;
        }
        self.strings.push(bytes.to_vec());
        self.strings.len() - 1
    }

    fn emit(&mut self, i: Inst) {
        self.body.push(i);
    }

    /// 降轉運算式；void 呼叫回傳 None。
    fn expr(&mut self, e: &TExpr) -> Option<VReg> {
        match &e.kind {
            TExprKind::Int(v) => {
                let dst = self.vreg(IrType::I64);
                self.emit(Inst::ConstI64 { dst, value: *v });
                Some(dst)
            }
            TExprKind::Str(s) => {
                let id = self.intern(s);
                let dst = self.vreg(IrType::Str);
                self.emit(Inst::ConstStr { dst, id });
                Some(dst)
            }
            TExprKind::Local(local) => {
                let dst = self.vreg(self.locals[*local]);
                self.emit(Inst::LoadLocal { dst, local: *local });
                Some(dst)
            }
            TExprKind::Neg(inner) => {
                let src = self.expr(inner)?;
                let dst = self.vreg(IrType::I64);
                self.emit(Inst::Neg { dst, src });
                Some(dst)
            }
            TExprKind::Binary { op, lhs, rhs } => {
                let lhs = self.expr(lhs)?;
                let rhs = self.expr(rhs)?;
                let op = match op {
                    BinOp::Add => IrBinOp::Add,
                    BinOp::Sub => IrBinOp::Sub,
                    BinOp::Mul => IrBinOp::Mul,
                    BinOp::Div => IrBinOp::Div,
                };
                let dst = self.vreg(IrType::I64);
                self.emit(Inst::Bin { dst, op, lhs, rhs });
                Some(dst)
            }
            TExprKind::FnCall { func, args } => {
                let args: Vec<VReg> = args
                    .iter()
                    .map(|a| {
                        self.expr(a)
                            .expect("type checking guarantees argument values")
                    })
                    .collect();
                let dst = self.fn_rets[*func].map(|t| self.vreg(t));
                self.emit(Inst::Call {
                    dst,
                    func: *func,
                    args,
                });
                dst
            }
            TExprKind::Call { builtin, args } => {
                let arg = self.expr(&args[0])?;
                match builtin {
                    Builtin::IoPrint | Builtin::IoWrite => {
                        let newline = *builtin == Builtin::IoPrint;
                        match args[0].ty {
                            Type::Str => self.emit(Inst::WriteStr { src: arg, newline }),
                            _ => self.emit(Inst::WriteI64 { src: arg, newline }),
                        }
                        None
                    }
                    Builtin::StringLen => {
                        let dst = self.vreg(IrType::I64);
                        self.emit(Inst::StrLen { dst, src: arg });
                        Some(dst)
                    }
                    Builtin::Shell => {
                        let dst = self.vreg(IrType::I64);
                        self.emit(Inst::Shell { dst, cmd: arg });
                        Some(dst)
                    }
                }
            }
        }
    }

    fn stmts(&mut self, body: &[TStmt]) {
        for s in body {
            match s {
                TStmt::Let { local, value } | TStmt::Assign { local, value } => {
                    let src = self.expr(value).expect("type checking guarantees a value");
                    self.emit(Inst::StoreLocal { local: *local, src });
                }
                TStmt::Expr(e) => {
                    self.expr(e);
                }
                TStmt::Return(value) => {
                    let src = value.as_ref().and_then(|v| self.expr(v));
                    self.emit(Inst::Ret { src });
                }
                TStmt::RunShell(cmd) => {
                    let cmd = self.expr(cmd).expect("string value");
                    let dst = self.vreg(IrType::I64);
                    self.emit(Inst::Shell { dst, cmd });
                    self.emit(Inst::ExitOnFailure { status: dst });
                }
            }
        }
    }
}

fn lower_function(
    f: &TFunction,
    strings: &mut Vec<Vec<u8>>,
    fn_rets: &[Option<IrType>],
) -> IrFunction {
    let mut l = FnLowerer {
        strings,
        locals: f
            .locals
            .iter()
            .map(|l| ir_type(l.ty).expect("variables are never void"))
            .collect(),
        vregs: Vec::new(),
        body: Vec::new(),
        fn_rets,
    };
    l.stmts(&f.body);
    // void 函數結尾補上隱含的 return（有回傳值的函數已由型別檢查保證有 return）。
    if !matches!(l.body.last(), Some(Inst::Ret { .. })) {
        l.emit(Inst::Ret { src: None });
    }
    IrFunction {
        name: f.name.clone(),
        params: f
            .params
            .iter()
            .map(|t| ir_type(*t).expect("parameters are never void"))
            .collect(),
        ret: ir_type(f.ret),
        locals: l.locals,
        vregs: l.vregs,
        body: l.body,
    }
}

fn calls(body: &[Inst]) -> impl Iterator<Item = usize> + '_ {
    body.iter().filter_map(|i| match i {
        Inst::Call { func, .. } => Some(*func),
        _ => None,
    })
}

/// 將型別檢查後的程式降轉為 IR，並移除從進入點無法到達的函數。
pub fn lower(p: &TypedProgram) -> IrModule {
    let fn_rets: Vec<Option<IrType>> = p.functions.iter().map(|f| ir_type(f.ret)).collect();
    let mut strings = Vec::new();

    let mut entry = FnLowerer {
        strings: &mut strings,
        locals: p
            .locals
            .iter()
            .map(|l| ir_type(l.ty).expect("variables are never void"))
            .collect(),
        vregs: Vec::new(),
        body: Vec::new(),
        fn_rets: &fn_rets,
    };
    entry.stmts(&p.body);
    let (locals, vregs, body) = (entry.locals, entry.vregs, entry.body);

    // 從進入點出發，找出所有可到達的函數。
    let mut reachable = vec![false; p.functions.len()];
    let mut work: Vec<usize> = calls(&body).collect();
    let mut lowered: Vec<Option<IrFunction>> = vec![None; p.functions.len()];
    while let Some(id) = work.pop() {
        if reachable[id] {
            continue;
        }
        reachable[id] = true;
        let f = lower_function(&p.functions[id], &mut strings, &fn_rets);
        work.extend(calls(&f.body));
        lowered[id] = Some(f);
    }

    // 重新編號：只保留可到達的函數。
    let mut remap = vec![usize::MAX; p.functions.len()];
    let mut functions = Vec::new();
    for (id, f) in lowered.into_iter().enumerate() {
        if let Some(f) = f {
            remap[id] = functions.len();
            functions.push(f);
        }
    }
    let fix = |insts: &mut Vec<Inst>| {
        for i in insts {
            if let Inst::Call { func, .. } = i {
                *func = remap[*func];
            }
        }
    };
    let mut body = body;
    fix(&mut body);
    for f in &mut functions {
        fix(&mut f.body);
    }

    IrModule {
        strings,
        functions,
        locals,
        vregs,
        body,
    }
}

impl fmt::Display for VReg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "%{}", self.0)
    }
}

impl fmt::Display for IrType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            IrType::I64 => "i64",
            IrType::Str => "str",
        })
    }
}

fn fmt_body(
    f: &mut fmt::Formatter<'_>,
    m: &IrModule,
    vregs: &[IrType],
    body: &[Inst],
) -> fmt::Result {
    let t = |v: &VReg| vregs[v.0 as usize];
    for inst in body {
        match inst {
            Inst::ConstI64 { dst, value } => writeln!(f, "  {dst}: i64 = const {value}")?,
            Inst::ConstStr { dst, id } => writeln!(f, "  {dst}: str = const str.{id}")?,
            Inst::LoadLocal { dst, local } => {
                writeln!(f, "  {dst}: {} = load local.{local}", t(dst))?
            }
            Inst::StoreLocal { local, src } => writeln!(f, "  store local.{local}, {src}")?,
            Inst::Bin { dst, op, lhs, rhs } => {
                let name = format!("{op:?}").to_lowercase();
                writeln!(f, "  {dst}: i64 = {name} {lhs}, {rhs}")?
            }
            Inst::Neg { dst, src } => writeln!(f, "  {dst}: i64 = neg {src}")?,
            Inst::WriteStr { src, newline } => {
                writeln!(f, "  write.str {src}{}", if *newline { ", nl" } else { "" })?
            }
            Inst::WriteI64 { src, newline } => {
                writeln!(f, "  write.i64 {src}{}", if *newline { ", nl" } else { "" })?
            }
            Inst::StrLen { dst, src } => writeln!(f, "  {dst}: i64 = str.len {src}")?,
            Inst::Call { dst, func, args } => {
                let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                let callee = &m.functions[*func].name;
                match dst {
                    Some(d) => writeln!(f, "  {d}: {} = call {callee}({})", t(d), args.join(", "))?,
                    None => writeln!(f, "  call {callee}({})", args.join(", "))?,
                }
            }
            Inst::Ret { src: Some(s) } => writeln!(f, "  ret {s}")?,
            Inst::Ret { src: None } => writeln!(f, "  ret")?,
            Inst::Shell { dst, cmd } => writeln!(f, "  {dst}: i64 = shell {cmd}")?,
            Inst::ExitOnFailure { status } => writeln!(f, "  exit.on_failure {status}")?,
        }
    }
    Ok(())
}

impl fmt::Display for IrModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, s) in self.strings.iter().enumerate() {
            writeln!(f, "str.{i} = {:?}", String::from_utf8_lossy(s))?;
        }
        for func in &self.functions {
            let params: Vec<String> = func
                .params
                .iter()
                .enumerate()
                .map(|(i, t)| format!("local.{i}: {t}"))
                .collect();
            let ret = func.ret.map(|r| format!(" -> {r}")).unwrap_or_default();
            writeln!(f, "fn {}({}){ret} {{", func.name, params.join(", "))?;
            for (i, t) in func.locals.iter().enumerate().skip(func.params.len()) {
                writeln!(f, "  local.{i}: {t}")?;
            }
            fmt_body(f, self, &func.vregs, &func.body)?;
            writeln!(f, "}}")?;
        }
        writeln!(f, "entry {{")?;
        for (i, t) in self.locals.iter().enumerate() {
            writeln!(f, "  local.{i}: {t}")?;
        }
        fmt_body(f, self, &self.vregs, &self.body)?;
        writeln!(f, "  exit 0\n}}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lexer::lex, parser::parse, typeck::check};

    fn lower_src(src: &str) -> IrModule {
        lower(&check(&parse(lex(src).unwrap()).unwrap()).unwrap())
    }

    #[test]
    fn hello_world_ir() {
        let m = lower_src(
            "--init using string\n--init using io\n--run\nstring m = \"hi\"\nio.print(m)\n--end",
        );
        assert_eq!(m.strings, vec![b"hi".to_vec()]);
        assert_eq!(
            m.body,
            vec![
                Inst::ConstStr {
                    dst: VReg(0),
                    id: 0
                },
                Inst::StoreLocal {
                    local: 0,
                    src: VReg(0)
                },
                Inst::LoadLocal {
                    dst: VReg(1),
                    local: 0
                },
                Inst::WriteStr {
                    src: VReg(1),
                    newline: true
                },
            ]
        );
    }

    #[test]
    fn strings_are_interned() {
        let m = lower_src(
            "--init using io\n--run\nio.write(\"a\")\nio.write(\"a\")\nio.print(\"b\")\n--end",
        );
        assert_eq!(m.strings.len(), 2);
    }

    #[test]
    fn arithmetic_ir_and_display() {
        let m = lower_src("--init using io\n--run\nio.print(1 + 2 * 3)\n--end");
        let text = m.to_string();
        assert!(text.contains("%3: i64 = mul %1, %2"), "{text}");
        assert!(text.contains("%4: i64 = add %0, %3"), "{text}");
        assert!(text.contains("write.i64 %4, nl"), "{text}");
    }

    // ───────────── v0.0.2 ─────────────

    #[test]
    fn functions_calls_and_dead_code() {
        let m = lower_src(
            "--init using io\n\
             unused(int a) -> int {\n  return a\n}\n\
             add(int a, int b) -> int {\n  return a + b\n}\n\
             main {\n  io.print(add(1, 2))\n}\n\
             --run main\n",
        );
        // unused 從未被呼叫，應被移除
        assert_eq!(m.functions.len(), 2);
        assert!(m.functions.iter().all(|f| f.name != "unused"));
        let main = m.functions.iter().position(|f| f.name == "main").unwrap();
        assert_eq!(
            m.body,
            vec![Inst::Call {
                dst: None,
                func: main,
                args: vec![]
            }]
        );
        let add = &m.functions[m.functions.iter().position(|f| f.name == "add").unwrap()];
        assert_eq!(add.params, vec![IrType::I64, IrType::I64]);
        assert_eq!(add.ret, Some(IrType::I64));
        assert!(matches!(add.body.last(), Some(Inst::Ret { src: Some(_) })));
        let text = m.to_string();
        assert!(
            text.contains("fn add(local.0: i64, local.1: i64) -> i64 {"),
            "{text}"
        );
        assert!(text.contains("call add(%0, %1)"), "{text}");
    }

    #[test]
    fn void_function_gets_implicit_return() {
        let m = lower_src("f {\n}\n--run f\n");
        assert_eq!(m.functions[0].body, vec![Inst::Ret { src: None }]);
    }

    #[test]
    fn run_shell_exits_on_failure() {
        let m = lower_src("--init using shell\n--run shell(\"echo 5\")\n");
        assert!(matches!(m.body[1], Inst::Shell { .. }));
        assert!(matches!(m.body[2], Inst::ExitOnFailure { .. }));
    }

    #[test]
    fn run_order_is_source_order() {
        let m = lower_src(
            "--init using io\na {\n  io.print(1)\n}\nb {\n  io.print(2)\n}\n--run b\n--main\n  io.print(3)\n--end\n--run a\n",
        );
        let order: Vec<String> = m
            .body
            .iter()
            .filter_map(|i| match i {
                Inst::Call { func, .. } => Some(m.functions[*func].name.clone()),
                Inst::WriteI64 { .. } => Some("main-block".into()),
                _ => None,
            })
            .collect();
        assert_eq!(order, vec!["b", "main-block", "a"]);
    }
}
