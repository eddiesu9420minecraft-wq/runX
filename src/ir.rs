//! runX IR：與 CPU 架構無關的中間表示。
//!
//! 每個值都存放在虛擬暫存器（`VReg`）中，只會被指定一次；
//! 原始碼的變數則對應到可重複寫入的區域槽（local）或全域變數（global）。
//! 控制流程以結構化指令表示（`If`、`While`、`For`、`Break`、`Continue`），
//! 後端再把它們轉成 Cranelift 的基本區塊與條件分支（控制流程圖）。
//!
//! 一個模組包含：
//! - 進入點（`locals` / `vregs` / `body`）：依原始碼順序排列的 `--run` 指令與 `--main` 區塊；
//! - 自訂函數（`functions`）：只保留從進入點可以呼叫到的函數；
//! - 全域變數（`globals`）：只保留真的被讀取的全域變數，存放在原生資料區。
//!
//! 降轉時順便做幾個保留語意的最佳化：常數摺疊（只摺疊沒有副作用的運算式；
//! 除以 0 保留到執行期回報）、常數條件消除（`if true`、`while false`）、
//! 無法到達的指令移除、未使用的函數與全域變數移除。

use std::fmt;

use crate::ast::BinOp;
use crate::stdlib::Builtin;
use crate::typeck::{
    Const, ExternSym, Place, TExpr, TExprKind, TFunction, TStmt, TypedProgram, const_eval,
};
use crate::types::{Elem, Type};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrType {
    I64,
    /// `bool`：0 或 1（後端使用 8 位元整數）
    Bool,
    /// 字串：(指標, 位元組長度)。字串內容一律以 NUL 結尾（長度不含 NUL）。
    Str,
    /// An array: a pointer to its header `{ len, cap, data }` on the heap.
    Arr(Elem),
    /// A struct: a pointer to its fields on the heap (index into `IrModule::structs`).
    Struct(u32),
}

/// Layout of a struct: fields in order, each 8 bytes (a string 16).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrStruct {
    pub name: String,
    pub fields: Vec<(String, IrType)>,
}

impl IrStruct {
    /// Byte offset of each field, and the total size.
    pub fn layout(&self) -> (Vec<i32>, i64) {
        let mut offs = Vec::new();
        let mut at = 0i32;
        for (_, t) in &self.fields {
            offs.push(at);
            at += if *t == IrType::Str { 16 } else { 8 };
        }
        (offs, at as i64)
    }
}

impl IrType {
    /// The IR type of an array element.
    pub fn of_elem(e: Elem) -> IrType {
        match e {
            Elem::Int => IrType::I64,
            Elem::Bool => IrType::Bool,
            Elem::Str => IrType::Str,
        }
    }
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
    /// 有號餘數（符號與被除數相同）；除以 0 時在執行期回報錯誤並結束程式
    Rem,
}

/// Comparison of two `int` or two `bool` values (strings use [`Inst::StrEq`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrCmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inst {
    ConstI64 {
        dst: VReg,
        value: i64,
    },
    ConstBool {
        dst: VReg,
        value: bool,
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
    LoadGlobal {
        dst: VReg,
        global: usize,
    },
    StoreGlobal {
        global: usize,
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
    /// Logical not of a `bool`.
    Not {
        dst: VReg,
        src: VReg,
    },
    Cmp {
        dst: VReg,
        op: IrCmp,
        lhs: VReg,
        rhs: VReg,
    },
    /// String content equality (length and bytes, never just the address).
    StrEq {
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    /// `dst = cond ? if_true : if_false` (both already evaluated, no side effects).
    Select {
        dst: VReg,
        cond: VReg,
        if_true: VReg,
        if_false: VReg,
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
    /// `a` followed by `b` (a new heap string).
    StrConcat {
        dst: VReg,
        a: VReg,
        b: VReg,
    },
    /// Byte `index` of `src` (bounds-checked).
    StrByte {
        dst: VReg,
        src: VReg,
        index: VReg,
    },
    /// Bytes `start..end` of `src` (bounds-checked, a new heap string).
    StrSlice {
        dst: VReg,
        src: VReg,
        start: VReg,
        end: VReg,
    },
    /// Decimal text of an int (a new heap string).
    IntToStr {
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
    If {
        cond: VReg,
        then_body: Vec<Inst>,
        else_body: Vec<Inst>,
    },
    /// Each iteration runs `cond_body` and then tests `cond` (`None`: no test, an
    /// infinite loop that only `break` / `return` can leave).
    While {
        cond_body: Vec<Inst>,
        cond: Option<VReg>,
        body: Vec<Inst>,
    },
    /// `for local.var in start..end` (`..=` when `inclusive`); `start` and `end`
    /// were evaluated once before the loop. The counter never overflows, even for
    /// `..=i64::MAX`.
    For {
        var: usize,
        start: VReg,
        end: VReg,
        inclusive: bool,
        body: Vec<Inst>,
    },
    /// A new struct `sid` with these field values.
    StructNew {
        dst: VReg,
        sid: u32,
        fields: Vec<VReg>,
    },
    FieldGet {
        dst: VReg,
        sid: u32,
        base: VReg,
        field: usize,
    },
    FieldSet {
        sid: u32,
        base: VReg,
        field: usize,
        value: VReg,
    },
    /// A new array holding `items`.
    ArrayNew {
        dst: VReg,
        elem: Elem,
        items: Vec<VReg>,
    },
    /// A new array of `count` copies of `value` (`count < 0` is a run-time error).
    ArrayFill {
        dst: VReg,
        elem: Elem,
        count: VReg,
        value: VReg,
    },
    /// `dst = arr[index]`, bounds-checked (run-time error when out of bounds).
    ArrayGet {
        dst: VReg,
        elem: Elem,
        arr: VReg,
        index: VReg,
    },
    /// `arr[index] = value`, bounds-checked.
    ArraySet {
        elem: Elem,
        arr: VReg,
        index: VReg,
        value: VReg,
    },
    ArrayLen {
        dst: VReg,
        arr: VReg,
    },
    /// Append `value` (the element storage grows by doubling).
    ArrayPush {
        elem: Elem,
        arr: VReg,
        value: VReg,
    },
    /// Leave the innermost loop.
    Break,
    /// Jump to the next iteration of the innermost loop.
    Continue,
    /// The following instructions belong to this source position (debug builds only).
    Line {
        line: u32,
        col: u32,
        file: u16,
    },
}

impl Inst {
    /// Control never reaches the instruction after this one.
    pub fn is_terminator(&self) -> bool {
        matches!(self, Inst::Ret { .. } | Inst::Break | Inst::Continue)
    }

    fn children(&self) -> impl Iterator<Item = &Vec<Inst>> {
        let lists: [Option<&Vec<Inst>>; 2] = match self {
            Inst::If {
                then_body,
                else_body,
                ..
            } => [Some(then_body), Some(else_body)],
            Inst::While {
                cond_body, body, ..
            } => [Some(cond_body), Some(body)],
            Inst::For { body, .. } => [Some(body), None],
            _ => [None, None],
        };
        lists.into_iter().flatten()
    }

    fn children_mut(&mut self) -> Vec<&mut Vec<Inst>> {
        match self {
            Inst::If {
                then_body,
                else_body,
                ..
            } => vec![then_body, else_body],
            Inst::While {
                cond_body, body, ..
            } => vec![cond_body, body],
            Inst::For { body, .. } => vec![body],
            _ => Vec::new(),
        }
    }
}

/// Visit every instruction, including the ones nested in control flow.
pub fn walk<'a>(insts: &'a [Inst], f: &mut impl FnMut(&'a Inst)) {
    for i in insts {
        f(i);
        for child in i.children() {
            walk(child, f);
        }
    }
}

fn walk_mut(insts: &mut [Inst], f: &mut impl FnMut(&mut Inst)) {
    for i in insts {
        f(i);
        for child in i.children_mut() {
            walk_mut(child, f);
        }
    }
}

fn retain_deep(insts: &mut Vec<Inst>, keep: &impl Fn(&Inst) -> bool) {
    insts.retain(keep);
    for i in insts {
        for child in i.children_mut() {
            retain_deep(child, keep);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalInit {
    I64(i64),
    Bool(bool),
    /// Index into the string table.
    Str(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrGlobal {
    pub name: String,
    pub ty: IrType,
    pub init: GlobalInit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrFunction {
    pub name: String,
    pub params: Vec<IrType>,
    /// None 表示 void
    pub ret: Option<IrType>,
    /// 區域槽型別；前 `params.len()` 個是參數
    pub locals: Vec<IrType>,
    /// Source names of the locals (empty for compiler temporaries).
    pub local_names: Vec<String>,
    pub vregs: Vec<IrType>,
    pub body: Vec<Inst>,
    /// Source line of the declaration.
    pub line: u32,
    /// `extern`: a C function linked from outside (no body).
    pub external: Option<ExternSym>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrModule {
    /// 字串常數表（UTF-8 位元組）
    pub strings: Vec<Vec<u8>>,
    /// Struct layouts (index = `IrType::Struct`).
    pub structs: Vec<IrStruct>,
    /// 全域變數（已移除從未被讀取的全域變數）
    pub globals: Vec<IrGlobal>,
    /// 自訂函數（已移除未被使用的函數）
    pub functions: Vec<IrFunction>,
    /// 進入點的區域槽型別
    pub locals: Vec<IrType>,
    /// Source names of the entry point's locals (empty for temporaries).
    pub local_names: Vec<String>,
    /// 進入點的虛擬暫存器型別
    pub vregs: Vec<IrType>,
    /// 進入點的指令序列
    pub body: Vec<Inst>,
}

impl IrModule {
    /// 走訪模組中所有指令（進入點與函數，含巢狀控制流程中的指令）。
    pub fn all_insts(&self) -> impl Iterator<Item = &Inst> {
        let mut out = Vec::new();
        walk(&self.body, &mut |i| out.push(i));
        for f in &self.functions {
            walk(&f.body, &mut |i| out.push(i));
        }
        out.into_iter()
    }
}

fn ir_type(t: Type) -> Option<IrType> {
    match t {
        Type::Int => Some(IrType::I64),
        Type::Bool => Some(IrType::Bool),
        Type::Str => Some(IrType::Str),
        Type::Void => None,
        Type::Array(e) => Some(IrType::Arr(e)),
        Type::Struct(id) => Some(IrType::Struct(id)),
    }
}

fn intern(strings: &mut Vec<Vec<u8>>, s: &str) -> usize {
    let bytes = s.as_bytes();
    if let Some(i) = strings.iter().position(|b| b == bytes) {
        return i;
    }
    strings.push(bytes.to_vec());
    strings.len() - 1
}

/// The constant value of a side-effect-free expression, if it has one.
/// Division by zero is not folded: it stays a run-time error.
fn fold(e: &TExpr) -> Option<Const> {
    match e.kind {
        TExprKind::Neg(_) | TExprKind::Not(_) | TExprKind::Binary { .. } => const_eval(e, &[]).ok(),
        _ => None,
    }
}

fn fold_bool(e: &TExpr) -> Option<bool> {
    match e.kind {
        TExprKind::Bool(v) => Some(v),
        _ => match fold(e) {
            Some(Const::Bool(v)) => Some(v),
            _ => None,
        },
    }
}

fn fold_int(e: &TExpr) -> Option<i64> {
    match e.kind {
        TExprKind::Int(v) => Some(v),
        _ => match fold(e) {
            Some(Const::Int(v)) => Some(v),
            _ => None,
        },
    }
}

/// 單一函數（或進入點）的降轉狀態。
struct FnLowerer<'a> {
    strings: &'a mut Vec<Vec<u8>>,
    /// Variables from the type checker, then hidden temporaries (`&&` / `||`).
    locals: Vec<IrType>,
    vregs: Vec<IrType>,
    body: Vec<Inst>,
    /// 各自訂函數的回傳型別
    fn_rets: &'a [Option<IrType>],
    global_types: &'a [IrType],
}

impl FnLowerer<'_> {
    fn vreg(&mut self, ty: IrType) -> VReg {
        self.vregs.push(ty);
        VReg(self.vregs.len() as u32 - 1)
    }

    fn emit(&mut self, i: Inst) {
        self.body.push(i);
    }

    /// Lower into a separate instruction list (a nested block).
    fn nested(&mut self, f: impl FnOnce(&mut Self)) -> Vec<Inst> {
        let outer = std::mem::take(&mut self.body);
        f(self);
        std::mem::replace(&mut self.body, outer)
    }

    fn constant(&mut self, c: &Const) -> VReg {
        match c {
            Const::Int(value) => {
                let dst = self.vreg(IrType::I64);
                self.emit(Inst::ConstI64 { dst, value: *value });
                dst
            }
            Const::Bool(value) => {
                let dst = self.vreg(IrType::Bool);
                self.emit(Inst::ConstBool { dst, value: *value });
                dst
            }
            Const::Str(s) => {
                let id = intern(self.strings, s);
                let dst = self.vreg(IrType::Str);
                self.emit(Inst::ConstStr { dst, id });
                dst
            }
        }
    }

    fn value(&mut self, e: &TExpr) -> VReg {
        self.expr(e).expect("type checking guarantees a value")
    }

    /// 降轉運算式；void 呼叫回傳 None。
    fn expr(&mut self, e: &TExpr) -> Option<VReg> {
        if let Some(c) = fold(e) {
            return Some(self.constant(&c));
        }
        match &e.kind {
            TExprKind::Int(v) => Some(self.constant(&Const::Int(*v))),
            TExprKind::Bool(v) => Some(self.constant(&Const::Bool(*v))),
            TExprKind::Str(s) => Some(self.constant(&Const::Str(s.clone()))),
            TExprKind::Local(local) => {
                let dst = self.vreg(self.locals[*local]);
                self.emit(Inst::LoadLocal { dst, local: *local });
                Some(dst)
            }
            TExprKind::Global(global) => {
                let dst = self.vreg(self.global_types[*global]);
                self.emit(Inst::LoadGlobal {
                    dst,
                    global: *global,
                });
                Some(dst)
            }
            TExprKind::Neg(inner) => {
                let src = self.value(inner);
                let dst = self.vreg(IrType::I64);
                self.emit(Inst::Neg { dst, src });
                Some(dst)
            }
            TExprKind::Not(inner) => {
                let src = self.value(inner);
                let dst = self.vreg(IrType::Bool);
                self.emit(Inst::Not { dst, src });
                Some(dst)
            }
            TExprKind::Binary { op, lhs, rhs } => Some(self.binary(*op, lhs, rhs)),
            TExprKind::FnCall { func, args } => {
                let args: Vec<VReg> = args.iter().map(|a| self.value(a)).collect();
                let dst = self.fn_rets[*func].map(|t| self.vreg(t));
                self.emit(Inst::Call {
                    dst,
                    func: *func,
                    args,
                });
                dst
            }
            TExprKind::StructNew { id, fields } => {
                let fields: Vec<VReg> = fields.iter().map(|f| self.value(f)).collect();
                let dst = self.vreg(IrType::Struct(*id));
                self.emit(Inst::StructNew {
                    dst,
                    sid: *id,
                    fields,
                });
                Some(dst)
            }
            TExprKind::Field { base, field } => {
                let Type::Struct(sid) = base.ty else {
                    unreachable!()
                };
                let b = self.value(base);
                let dst = self.vreg(ir_type(e.ty).expect("fields have values"));
                self.emit(Inst::FieldGet {
                    dst,
                    sid,
                    base: b,
                    field: *field,
                });
                Some(dst)
            }
            TExprKind::ArrayLit { elem, items } => {
                let items: Vec<VReg> = items.iter().map(|i| self.value(i)).collect();
                let dst = self.vreg(IrType::Arr(*elem));
                self.emit(Inst::ArrayNew {
                    dst,
                    elem: *elem,
                    items,
                });
                Some(dst)
            }
            TExprKind::Index { base, index } => {
                let Type::Array(elem) = base.ty else {
                    unreachable!("type checking: only arrays are indexed")
                };
                let arr = self.value(base);
                let index = self.value(index);
                let dst = self.vreg(IrType::of_elem(elem));
                self.emit(Inst::ArrayGet {
                    dst,
                    elem,
                    arr,
                    index,
                });
                Some(dst)
            }
            TExprKind::Call {
                builtin: b @ (Builtin::ArrayNew | Builtin::ArrayLen | Builtin::ArrayPush),
                args,
            } => {
                let a0 = self.value(&args[0]);
                match b {
                    Builtin::ArrayNew => {
                        let Type::Array(elem) = e.ty else {
                            unreachable!()
                        };
                        let value = self.value(&args[1]);
                        let dst = self.vreg(IrType::Arr(elem));
                        self.emit(Inst::ArrayFill {
                            dst,
                            elem,
                            count: a0,
                            value,
                        });
                        Some(dst)
                    }
                    Builtin::ArrayLen => {
                        let dst = self.vreg(IrType::I64);
                        self.emit(Inst::ArrayLen { dst, arr: a0 });
                        Some(dst)
                    }
                    _ => {
                        let Type::Array(elem) = args[0].ty else {
                            unreachable!()
                        };
                        let value = self.value(&args[1]);
                        self.emit(Inst::ArrayPush {
                            elem,
                            arr: a0,
                            value,
                        });
                        None
                    }
                }
            }
            TExprKind::Call { builtin, args } => {
                let arg = self.value(&args[0]);
                match builtin {
                    Builtin::IoPrint | Builtin::IoWrite => {
                        let newline = *builtin == Builtin::IoPrint;
                        match args[0].ty {
                            Type::Str => self.emit(Inst::WriteStr { src: arg, newline }),
                            Type::Bool => {
                                // `true` / `false`: pick one of two constant strings.
                                let t = self.constant(&Const::Str("true".into()));
                                let f = self.constant(&Const::Str("false".into()));
                                let dst = self.vreg(IrType::Str);
                                self.emit(Inst::Select {
                                    dst,
                                    cond: arg,
                                    if_true: t,
                                    if_false: f,
                                });
                                self.emit(Inst::WriteStr { src: dst, newline });
                            }
                            _ => self.emit(Inst::WriteI64 { src: arg, newline }),
                        }
                        None
                    }
                    Builtin::StringLen => {
                        let dst = self.vreg(IrType::I64);
                        self.emit(Inst::StrLen { dst, src: arg });
                        Some(dst)
                    }
                    Builtin::StringConcat => {
                        let b = self.value(&args[1]);
                        let dst = self.vreg(IrType::Str);
                        self.emit(Inst::StrConcat { dst, a: arg, b });
                        Some(dst)
                    }
                    Builtin::StringByte => {
                        let index = self.value(&args[1]);
                        let dst = self.vreg(IrType::I64);
                        self.emit(Inst::StrByte {
                            dst,
                            src: arg,
                            index,
                        });
                        Some(dst)
                    }
                    Builtin::StringSlice => {
                        let start = self.value(&args[1]);
                        let end = self.value(&args[2]);
                        let dst = self.vreg(IrType::Str);
                        self.emit(Inst::StrSlice {
                            dst,
                            src: arg,
                            start,
                            end,
                        });
                        Some(dst)
                    }
                    Builtin::StringFromInt => {
                        let dst = self.vreg(IrType::Str);
                        self.emit(Inst::IntToStr { dst, src: arg });
                        Some(dst)
                    }
                    Builtin::Shell => {
                        let dst = self.vreg(IrType::I64);
                        self.emit(Inst::Shell { dst, cmd: arg });
                        Some(dst)
                    }
                    Builtin::ArrayNew | Builtin::ArrayLen | Builtin::ArrayPush => {
                        unreachable!("array builtins are lowered above")
                    }
                }
            }
        }
    }

    fn binary(&mut self, op: BinOp, lhs: &TExpr, rhs: &TExpr) -> VReg {
        if op.is_logical() {
            // Short-circuit: the right operand only runs when it decides the result.
            let tmp = self.locals.len();
            self.locals.push(IrType::Bool);
            let l = self.value(lhs);
            self.emit(Inst::StoreLocal { local: tmp, src: l });
            let eval_rhs = self.nested(|s| {
                let r = s.value(rhs);
                s.emit(Inst::StoreLocal { local: tmp, src: r });
            });
            let (then_body, else_body) = if op == BinOp::And {
                (eval_rhs, Vec::new())
            } else {
                (Vec::new(), eval_rhs)
            };
            self.emit(Inst::If {
                cond: l,
                then_body,
                else_body,
            });
            let dst = self.vreg(IrType::Bool);
            self.emit(Inst::LoadLocal { dst, local: tmp });
            return dst;
        }
        let l = self.value(lhs);
        let r = self.value(rhs);
        let cmp = |op| match op {
            BinOp::Eq => Some(IrCmp::Eq),
            BinOp::Ne => Some(IrCmp::Ne),
            BinOp::Lt => Some(IrCmp::Lt),
            BinOp::Le => Some(IrCmp::Le),
            BinOp::Gt => Some(IrCmp::Gt),
            BinOp::Ge => Some(IrCmp::Ge),
            _ => None,
        };
        if let Some(c) = cmp(op) {
            let dst = self.vreg(IrType::Bool);
            if lhs.ty == Type::Str {
                self.emit(Inst::StrEq {
                    dst,
                    lhs: l,
                    rhs: r,
                });
                if c == IrCmp::Ne {
                    let not = self.vreg(IrType::Bool);
                    self.emit(Inst::Not { dst: not, src: dst });
                    return not;
                }
            } else {
                self.emit(Inst::Cmp {
                    dst,
                    op: c,
                    lhs: l,
                    rhs: r,
                });
            }
            return dst;
        }
        let op = match op {
            BinOp::Add => IrBinOp::Add,
            BinOp::Sub => IrBinOp::Sub,
            BinOp::Mul => IrBinOp::Mul,
            BinOp::Div => IrBinOp::Div,
            BinOp::Rem => IrBinOp::Rem,
            _ => unreachable!("comparisons and logic are handled above"),
        };
        let dst = self.vreg(IrType::I64);
        self.emit(Inst::Bin {
            dst,
            op,
            lhs: l,
            rhs: r,
        });
        dst
    }

    fn stmts(&mut self, body: &[TStmt]) {
        for s in body {
            if self.body.last().is_some_and(Inst::is_terminator) {
                // Unreachable (e.g. after a branch removed by a constant condition).
                return;
            }
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &TStmt) {
        match s {
            TStmt::Let { local, value }
            | TStmt::Assign {
                place: Place::Local(local),
                value,
            } => {
                let src = self.value(value);
                self.emit(Inst::StoreLocal { local: *local, src });
            }
            TStmt::Assign {
                place: Place::Global(global),
                value,
            } => {
                let src = self.value(value);
                self.emit(Inst::StoreGlobal {
                    global: *global,
                    src,
                });
            }
            TStmt::Expr(e) => {
                self.expr(e);
            }
            TStmt::FieldStore {
                object,
                field,
                op,
                value,
            } => {
                let Type::Struct(sid) = object.ty else {
                    unreachable!()
                };
                let base = self.value(object);
                let v = self.value(value);
                let value = match op {
                    None => v,
                    Some(op) => {
                        let old = self.vreg(IrType::I64);
                        self.emit(Inst::FieldGet {
                            dst: old,
                            sid,
                            base,
                            field: *field,
                        });
                        let dst = self.vreg(IrType::I64);
                        let op = match op {
                            BinOp::Add => IrBinOp::Add,
                            BinOp::Sub => IrBinOp::Sub,
                            BinOp::Mul => IrBinOp::Mul,
                            BinOp::Div => IrBinOp::Div,
                            _ => IrBinOp::Rem,
                        };
                        self.emit(Inst::Bin {
                            dst,
                            op,
                            lhs: old,
                            rhs: v,
                        });
                        dst
                    }
                };
                self.emit(Inst::FieldSet {
                    sid,
                    base,
                    field: *field,
                    value,
                });
            }
            TStmt::IndexStore {
                array,
                index,
                op,
                value,
            } => {
                let Type::Array(elem) = array.ty else {
                    unreachable!()
                };
                let arr = self.value(array);
                let idx = self.value(index);
                let v = self.value(value);
                let value = match op {
                    None => v,
                    Some(op) => {
                        // xs[i] op= v: the index is evaluated once.
                        let old = self.vreg(IrType::I64);
                        self.emit(Inst::ArrayGet {
                            dst: old,
                            elem,
                            arr,
                            index: idx,
                        });
                        let dst = self.vreg(IrType::I64);
                        let op = match op {
                            BinOp::Add => IrBinOp::Add,
                            BinOp::Sub => IrBinOp::Sub,
                            BinOp::Mul => IrBinOp::Mul,
                            BinOp::Div => IrBinOp::Div,
                            _ => IrBinOp::Rem,
                        };
                        self.emit(Inst::Bin {
                            dst,
                            op,
                            lhs: old,
                            rhs: v,
                        });
                        dst
                    }
                };
                self.emit(Inst::ArraySet {
                    elem,
                    arr,
                    index: idx,
                    value,
                });
            }
            TStmt::Return(value) => {
                let src = value.as_ref().and_then(|v| self.expr(v));
                self.emit(Inst::Ret { src });
            }
            TStmt::RunShell(cmd) => {
                let cmd = self.value(cmd);
                let dst = self.vreg(IrType::I64);
                self.emit(Inst::Shell { dst, cmd });
                self.emit(Inst::ExitOnFailure { status: dst });
            }
            TStmt::If {
                cond,
                then_body,
                else_body,
            } => match fold_bool(cond) {
                // Constant condition: only the branch that can run is compiled.
                Some(true) => self.stmts(then_body),
                Some(false) => self.stmts(else_body),
                None => {
                    let cond = self.value(cond);
                    let then_body = self.nested(|s| s.stmts(then_body));
                    let else_body = self.nested(|s| s.stmts(else_body));
                    self.emit(Inst::If {
                        cond,
                        then_body,
                        else_body,
                    });
                }
            },
            TStmt::While { cond, body } => {
                let (cond_body, cond) = match fold_bool(cond) {
                    Some(false) => return,
                    Some(true) => (Vec::new(), None),
                    None => {
                        let mut v = None;
                        let cond_body = self.nested(|s| v = Some(s.value(cond)));
                        (cond_body, v)
                    }
                };
                let body = self.nested(|s| s.stmts(body));
                self.emit(Inst::While {
                    cond_body,
                    cond,
                    body,
                });
            }
            TStmt::For {
                var,
                start,
                end,
                inclusive,
                body,
            } => {
                if let (Some(a), Some(b)) = (fold_int(start), fold_int(end))
                    && (a > b || (a == b && !inclusive))
                {
                    return; // empty constant range
                }
                let start = self.value(start);
                let end = self.value(end);
                let body = self.nested(|s| s.stmts(body));
                self.emit(Inst::For {
                    var: *var,
                    start,
                    end,
                    inclusive: *inclusive,
                    body,
                });
            }
            TStmt::Break => self.emit(Inst::Break),
            TStmt::Continue => self.emit(Inst::Continue),
            TStmt::Line { line, col, file } => self.emit(Inst::Line {
                line: *line,
                col: *col,
                file: *file,
            }),
        }
    }
}

/// Source names of the locals, padded with "" for compiler temporaries.
fn names_of(locals: &[crate::typeck::Local], total: usize) -> Vec<String> {
    let mut names: Vec<String> = locals.iter().map(|l| l.name.clone()).collect();
    names.resize(total, String::new());
    names
}

fn locals_of(locals: &[crate::typeck::Local]) -> Vec<IrType> {
    locals
        .iter()
        .map(|l| ir_type(l.ty).expect("variables are never void"))
        .collect()
}

fn lower_function(
    f: &TFunction,
    strings: &mut Vec<Vec<u8>>,
    fn_rets: &[Option<IrType>],
    global_types: &[IrType],
) -> IrFunction {
    let mut l = FnLowerer {
        strings,
        locals: locals_of(&f.locals),
        vregs: Vec::new(),
        body: Vec::new(),
        fn_rets,
        global_types,
    };
    l.stmts(&f.body);
    // void 函數結尾補上隱含的 return（有回傳值的函數已由型別檢查保證每條路徑都有 return）。
    if f.external.is_none()
        && f.ret == Type::Void
        && !matches!(l.body.last(), Some(Inst::Ret { .. }))
    {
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
        local_names: names_of(&f.locals, l.locals.len()),
        locals: l.locals,
        vregs: l.vregs,
        body: l.body,
        line: f.line,
        external: f.external.clone(),
    }
}

fn calls(body: &[Inst]) -> Vec<usize> {
    let mut out = Vec::new();
    walk(body, &mut |i| {
        if let Inst::Call { func, .. } = i {
            out.push(*func);
        }
    });
    out
}

/// 將型別檢查後的程式降轉為 IR，並移除從進入點無法到達的函數與從未被讀取的全域變數。
pub fn lower(p: &TypedProgram) -> IrModule {
    let fn_rets: Vec<Option<IrType>> = p.functions.iter().map(|f| ir_type(f.ret)).collect();
    let global_types: Vec<IrType> = p
        .globals
        .iter()
        .map(|g| ir_type(g.ty).expect("globals are never void"))
        .collect();
    let mut strings = Vec::new();

    let mut entry = FnLowerer {
        strings: &mut strings,
        locals: locals_of(&p.locals),
        vregs: Vec::new(),
        body: Vec::new(),
        fn_rets: &fn_rets,
        global_types: &global_types,
    };
    entry.stmts(&p.body);
    let (locals, vregs, mut body) = (entry.locals, entry.vregs, entry.body);

    // 從進入點出發，找出所有可到達的函數。
    let mut reachable = vec![false; p.functions.len()];
    let mut work: Vec<usize> = calls(&body);
    let mut lowered: Vec<Option<IrFunction>> = vec![None; p.functions.len()];
    while let Some(id) = work.pop() {
        if reachable[id] {
            continue;
        }
        reachable[id] = true;
        let f = lower_function(&p.functions[id], &mut strings, &fn_rets, &global_types);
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

    // 全域變數：從未被讀取的全域變數不需要儲存空間，寫入它的指令也一併移除
    // （被寫入的值本身仍會求值，因此函數呼叫等副作用都會保留）。
    let mut read = vec![false; p.globals.len()];
    for insts in std::iter::once(&body).chain(functions.iter().map(|f| &f.body)) {
        walk(insts, &mut |i| {
            if let Inst::LoadGlobal { global, .. } = i {
                read[*global] = true;
            }
        });
    }
    let keep = |i: &Inst| !matches!(i, Inst::StoreGlobal { global, .. } if !read[*global]);
    let mut gremap = vec![usize::MAX; p.globals.len()];
    let mut globals = Vec::new();
    for (id, g) in p.globals.iter().enumerate() {
        if !read[id] {
            continue;
        }
        gremap[id] = globals.len();
        let init = match &g.init {
            Const::Int(v) => GlobalInit::I64(*v),
            Const::Bool(v) => GlobalInit::Bool(*v),
            Const::Str(s) => GlobalInit::Str(intern(&mut strings, s)),
        };
        globals.push(IrGlobal {
            name: g.name.clone(),
            ty: global_types[id],
            init,
        });
    }

    let fix = |insts: &mut Vec<Inst>| {
        retain_deep(insts, &keep);
        walk_mut(insts, &mut |i| match i {
            Inst::Call { func, .. } => *func = remap[*func],
            Inst::LoadGlobal { global, .. } | Inst::StoreGlobal { global, .. } => {
                *global = gremap[*global]
            }
            _ => {}
        });
    };
    fix(&mut body);
    for f in &mut functions {
        fix(&mut f.body);
    }

    IrModule {
        structs: p
            .structs
            .iter()
            .map(|s| IrStruct {
                name: s.name.clone(),
                fields: s
                    .fields
                    .iter()
                    .map(|(n, t)| (n.clone(), ir_type(*t).expect("fields have values")))
                    .collect(),
            })
            .collect(),
        strings,
        globals,
        functions,
        local_names: names_of(&p.locals, locals.len()),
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
            IrType::Bool => "bool",
            IrType::Str => "str",
            IrType::Arr(Elem::Int) => "i64[]",
            IrType::Arr(Elem::Bool) => "bool[]",
            IrType::Arr(Elem::Str) => "str[]",
            IrType::Struct(_) => "struct",
        })
    }
}

fn fmt_body(
    f: &mut fmt::Formatter<'_>,
    m: &IrModule,
    vregs: &[IrType],
    body: &[Inst],
    depth: usize,
) -> fmt::Result {
    let t = |v: &VReg| vregs[v.0 as usize];
    let pad = "  ".repeat(depth);
    for inst in body {
        write!(f, "{pad}")?;
        match inst {
            Inst::ConstI64 { dst, value } => writeln!(f, "{dst}: i64 = const {value}")?,
            Inst::ConstBool { dst, value } => writeln!(f, "{dst}: bool = const {value}")?,
            Inst::ConstStr { dst, id } => writeln!(f, "{dst}: str = const str.{id}")?,
            Inst::LoadLocal { dst, local } => {
                writeln!(f, "{dst}: {} = load local.{local}", t(dst))?
            }
            Inst::StoreLocal { local, src } => writeln!(f, "store local.{local}, {src}")?,
            Inst::LoadGlobal { dst, global } => {
                writeln!(f, "{dst}: {} = load global.{global}", t(dst))?
            }
            Inst::StoreGlobal { global, src } => writeln!(f, "store global.{global}, {src}")?,
            Inst::Bin { dst, op, lhs, rhs } => {
                let name = format!("{op:?}").to_lowercase();
                writeln!(f, "{dst}: i64 = {name} {lhs}, {rhs}")?
            }
            Inst::Neg { dst, src } => writeln!(f, "{dst}: i64 = neg {src}")?,
            Inst::Not { dst, src } => writeln!(f, "{dst}: bool = not {src}")?,
            Inst::Cmp { dst, op, lhs, rhs } => {
                let name = format!("{op:?}").to_lowercase();
                writeln!(f, "{dst}: bool = cmp.{name} {lhs}, {rhs}")?
            }
            Inst::StrEq { dst, lhs, rhs } => writeln!(f, "{dst}: bool = str.eq {lhs}, {rhs}")?,
            Inst::Select {
                dst,
                cond,
                if_true,
                if_false,
            } => writeln!(
                f,
                "{dst}: {} = select {cond}, {if_true}, {if_false}",
                t(dst)
            )?,
            Inst::WriteStr { src, newline } => {
                writeln!(f, "write.str {src}{}", if *newline { ", nl" } else { "" })?
            }
            Inst::WriteI64 { src, newline } => {
                writeln!(f, "write.i64 {src}{}", if *newline { ", nl" } else { "" })?
            }
            Inst::StrLen { dst, src } => writeln!(f, "{dst}: i64 = str.len {src}")?,
            Inst::StrConcat { dst, a, b } => writeln!(f, "{dst}: str = str.concat {a}, {b}")?,
            Inst::StrByte { dst, src, index } => {
                writeln!(f, "{dst}: i64 = str.byte {src}[{index}]")?
            }
            Inst::StrSlice {
                dst,
                src,
                start,
                end,
            } => writeln!(f, "{dst}: str = str.slice {src}[{start}..{end}]")?,
            Inst::IntToStr { dst, src } => writeln!(f, "{dst}: str = str.from_int {src}")?,
            Inst::Call { dst, func, args } => {
                let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                let callee = &m.functions[*func].name;
                match dst {
                    Some(d) => writeln!(f, "{d}: {} = call {callee}({})", t(d), args.join(", "))?,
                    None => writeln!(f, "call {callee}({})", args.join(", "))?,
                }
            }
            Inst::Ret { src: Some(s) } => writeln!(f, "ret {s}")?,
            Inst::Ret { src: None } => writeln!(f, "ret")?,
            Inst::Shell { dst, cmd } => writeln!(f, "{dst}: i64 = shell {cmd}")?,
            Inst::ExitOnFailure { status } => writeln!(f, "exit.on_failure {status}")?,
            Inst::If {
                cond,
                then_body,
                else_body,
            } => {
                writeln!(f, "if {cond} {{")?;
                fmt_body(f, m, vregs, then_body, depth + 1)?;
                if !else_body.is_empty() {
                    writeln!(f, "{pad}}} else {{")?;
                    fmt_body(f, m, vregs, else_body, depth + 1)?;
                }
                writeln!(f, "{pad}}}")?;
            }
            Inst::While {
                cond_body,
                cond,
                body,
            } => {
                match cond {
                    Some(c) => {
                        writeln!(f, "while {{")?;
                        fmt_body(f, m, vregs, cond_body, depth + 1)?;
                        writeln!(f, "{pad}}} test {c} {{")?;
                    }
                    None => writeln!(f, "loop {{")?,
                }
                fmt_body(f, m, vregs, body, depth + 1)?;
                writeln!(f, "{pad}}}")?;
            }
            Inst::For {
                var,
                start,
                end,
                inclusive,
                body,
            } => {
                let range = if *inclusive { "..=" } else { ".." };
                writeln!(f, "for local.{var} in {start}{range}{end} {{")?;
                fmt_body(f, m, vregs, body, depth + 1)?;
                writeln!(f, "{pad}}}")?;
            }
            Inst::StructNew { dst, sid, fields } => {
                let fs: Vec<String> = fields.iter().map(|v| v.to_string()).collect();
                writeln!(
                    f,
                    "{dst}: {} = new {}({})",
                    m.structs[*sid as usize].name,
                    m.structs[*sid as usize].name,
                    fs.join(", ")
                )?
            }
            Inst::FieldGet {
                dst,
                sid,
                base,
                field,
            } => writeln!(
                f,
                "{dst}: {} = {base}.{}",
                t(dst),
                m.structs[*sid as usize].fields[*field].0
            )?,
            Inst::FieldSet {
                sid,
                base,
                field,
                value,
            } => writeln!(
                f,
                "{base}.{} = {value}",
                m.structs[*sid as usize].fields[*field].0
            )?,
            Inst::ArrayNew { dst, items, .. } => {
                let items: Vec<String> = items.iter().map(|i| i.to_string()).collect();
                writeln!(f, "{dst}: {} = array.new [{}]", t(dst), items.join(", "))?
            }
            Inst::ArrayFill {
                dst, count, value, ..
            } => writeln!(f, "{dst}: {} = array.fill {count}, {value}", t(dst))?,
            Inst::ArrayGet {
                dst, arr, index, ..
            } => writeln!(f, "{dst}: {} = array.get {arr}[{index}]", t(dst))?,
            Inst::ArraySet {
                arr, index, value, ..
            } => writeln!(f, "array.set {arr}[{index}], {value}")?,
            Inst::ArrayLen { dst, arr } => writeln!(f, "{dst}: i64 = array.len {arr}")?,
            Inst::ArrayPush { arr, value, .. } => writeln!(f, "array.push {arr}, {value}")?,
            Inst::Break => writeln!(f, "break")?,
            Inst::Continue => writeln!(f, "continue")?,
            Inst::Line { line, col, file } => writeln!(f, "; line {line}:{col} (file {file})")?,
        }
    }
    Ok(())
}

impl fmt::Display for IrModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, s) in self.strings.iter().enumerate() {
            writeln!(f, "str.{i} = {:?}", String::from_utf8_lossy(s))?;
        }
        for (i, g) in self.globals.iter().enumerate() {
            let init = match g.init {
                GlobalInit::I64(v) => v.to_string(),
                GlobalInit::Bool(v) => v.to_string(),
                GlobalInit::Str(id) => format!("str.{id}"),
            };
            writeln!(f, "global.{i}: {} = {init}  // {}", g.ty, g.name)?;
        }
        for func in &self.functions {
            let params: Vec<String> = func
                .params
                .iter()
                .enumerate()
                .map(|(i, t)| format!("local.{i}: {t}"))
                .collect();
            let ret = func.ret.map(|r| format!(" -> {r}")).unwrap_or_default();
            if let Some(x) = &func.external {
                writeln!(
                    f,
                    "extern \"{}\" fn {}({}){ret}  // symbol {}",
                    x.library,
                    func.name,
                    params.join(", "),
                    x.symbol
                )?;
                continue;
            }
            writeln!(f, "fn {}({}){ret} {{", func.name, params.join(", "))?;
            for (i, t) in func.locals.iter().enumerate().skip(func.params.len()) {
                writeln!(f, "  local.{i}: {t}")?;
            }
            fmt_body(f, self, &func.vregs, &func.body, 1)?;
            writeln!(f, "}}")?;
        }
        writeln!(f, "entry {{")?;
        for (i, t) in self.locals.iter().enumerate() {
            writeln!(f, "  local.{i}: {t}")?;
        }
        fmt_body(f, self, &self.vregs, &self.body, 1)?;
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
        let m = lower_src(
            "--init using io\n--run\nint a = 1\nint b = 2\nint c = 3\nio.print(a + b * c)\n--end",
        );
        let text = m.to_string();
        assert!(text.contains("%6: i64 = mul %4, %5"), "{text}");
        assert!(text.contains("%7: i64 = add %3, %6"), "{text}");
        assert!(text.contains("write.i64 %7, nl"), "{text}");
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

    // ───────────── v0.0.3 ─────────────

    fn count(m: &IrModule, pred: impl Fn(&Inst) -> bool) -> usize {
        m.all_insts().filter(|i| pred(i)).count()
    }

    #[test]
    fn constant_folding_keeps_runtime_errors() {
        let m = lower_src(
            "--init using io\n--main\nio.print(1 + 2 * 3)\nio.print(7 % 4 == 3)\n--end\n",
        );
        assert_eq!(
            count(&m, |i| matches!(i, Inst::Bin { .. } | Inst::Cmp { .. })),
            0
        );
        assert!(
            m.all_insts()
                .any(|i| matches!(i, Inst::ConstI64 { value: 7, .. }))
        );
        // `1 / 0` is not folded: it must still fail at run time
        let m = lower_src("--init using io\n--main\nio.print(1 / 0)\n--end\n");
        assert_eq!(
            count(&m, |i| matches!(
                i,
                Inst::Bin {
                    op: IrBinOp::Div,
                    ..
                }
            )),
            1
        );
        // wrapping like the machine code
        let m = lower_src(
            "--init using io\n--main\nio.print((-9223372036854775807 - 1) / -1)\n--end\n",
        );
        assert!(m.all_insts().any(|i| matches!(
            i,
            Inst::ConstI64 {
                value: i64::MIN,
                ..
            }
        )));
    }

    #[test]
    fn short_circuit_is_control_flow() {
        let m = lower_src(
            "--init using io\nside -> bool {\n  io.print(1)\n  return true\n}\n\
             --main\nbool a = true\nbool x = a && side()\nbool y = a || side()\n--end\n",
        );
        // the call to `side` sits inside the conditional branch, not before it
        let ifs: Vec<&Inst> = m
            .body
            .iter()
            .filter(|i| matches!(i, Inst::If { .. }))
            .collect();
        assert_eq!(ifs.len(), 2);
        assert!(matches!(ifs[0], Inst::If { then_body, else_body, .. }
            if then_body.iter().any(|i| matches!(i, Inst::Call { .. })) && else_body.is_empty()));
        assert!(matches!(ifs[1], Inst::If { then_body, else_body, .. }
            if then_body.is_empty() && else_body.iter().any(|i| matches!(i, Inst::Call { .. }))));
        assert!(!m.body.iter().any(|i| matches!(i, Inst::Call { .. })));
        // `false && side()` folds to `false` without ever calling `side`
        let m = lower_src(
            "--init using io\nside -> bool {\n  return true\n}\n--main\nio.print(false && side())\n--end\n",
        );
        assert!(m.functions.is_empty());
    }

    #[test]
    fn constant_conditions_remove_branches_and_functions() {
        let m = lower_src(
            "--init using io\nonly_else {\n  io.print(2)\n}\nonly_then {\n  io.print(1)\n}\n\
             --main\nif 1 > 2 {\n  only_then()\n} else {\n  only_else()\n}\n\
             while false {\n  only_then()\n}\nfor i in 5..5 {\n  only_then()\n}\n--end\n",
        );
        assert_eq!(m.functions.len(), 1);
        assert_eq!(m.functions[0].name, "only_else");
        assert_eq!(
            count(&m, |i| matches!(
                i,
                Inst::If { .. } | Inst::While { .. } | Inst::For { .. }
            )),
            0
        );
        // `while true` keeps the loop but drops the test
        let m = lower_src("--main\nwhile true {\n  break\n}\n--end\n");
        assert!(
            matches!(&m.body[0], Inst::While { cond: None, body, .. } if body == &vec![Inst::Break])
        );
    }

    #[test]
    fn loops_and_control_flow_ir() {
        let m = lower_src(
            "--init using io\n--main\nint n = 3\nfor i in 0..=n {\n  if i == 1 {\n    continue\n  }\n  io.print(i)\n}\n\
             int x = 0\nwhile x < n {\n  x += 1\n  if x == 2 {\n    break\n  }\n}\n--end\n",
        );
        assert!(m.body.iter().any(|i| matches!(
            i,
            Inst::For {
                inclusive: true,
                ..
            }
        )));
        assert!(m.body.iter().any(
            |i| matches!(i, Inst::While { cond: Some(_), cond_body, .. } if !cond_body.is_empty())
        ));
        assert_eq!(count(&m, |i| *i == Inst::Continue), 1);
        assert_eq!(count(&m, |i| *i == Inst::Break), 1);
        let text = m.to_string();
        assert!(text.contains("for local.1 in %"), "{text}");
        assert!(text.contains("continue"), "{text}");
    }

    #[test]
    fn globals_are_data_and_unread_ones_are_removed() {
        let m = lower_src(
            "--init using io\n--init using string\nint counter = 0\nint unused = 5\nstring name = \"rx\"\n\
             bool on = true\nbump {\n  counter += 1\n  unused = 7\n}\n--run bump\n--main\nio.print(counter)\n\
             io.print(name)\nio.print(on)\n--end\n",
        );
        let names: Vec<&str> = m.globals.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, vec!["counter", "name", "on"]);
        assert_eq!(m.globals[0].init, GlobalInit::I64(0));
        assert_eq!(m.globals[2].init, GlobalInit::Bool(true));
        let GlobalInit::Str(id) = m.globals[1].init else {
            panic!()
        };
        assert_eq!(m.strings[id], b"rx");
        // the store to the never-read global is gone, the one to `counter` stays
        assert_eq!(count(&m, |i| matches!(i, Inst::StoreGlobal { .. })), 1);
        let text = m.to_string();
        assert!(text.contains("global.0: i64 = 0  // counter"), "{text}");
    }

    #[test]
    fn bool_printing_and_string_equality() {
        let m = lower_src(
            "--init using io\n--init using string\n--main\nstring a = \"x\"\nbool b = a != \"y\"\nio.print(b)\n--end\n",
        );
        assert_eq!(count(&m, |i| matches!(i, Inst::StrEq { .. })), 1);
        assert_eq!(count(&m, |i| matches!(i, Inst::Not { .. })), 1);
        assert_eq!(count(&m, |i| matches!(i, Inst::Select { .. })), 1);
        assert!(m.strings.contains(&b"true".to_vec()) && m.strings.contains(&b"false".to_vec()));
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
