//! runX IR：與 CPU 架構無關的三位址中間表示。
//!
//! 每個值都存放在虛擬暫存器（`VReg`）中，只會被指定一次；
//! 原始碼的變數則對應到可重複寫入的區域槽（local）。
//! 後端負責把 IR 降轉為各架構的機器碼。

use std::fmt;

use crate::ast::BinOp;
use crate::stdlib::Builtin;
use crate::typeck::{TExpr, TExprKind, TStmt, TypedProgram};
use crate::types::Type;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrType {
    I64,
    /// 字串：(指標, 位元組長度)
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrModule {
    /// 字串常數表（UTF-8 位元組）
    pub strings: Vec<Vec<u8>>,
    /// 區域槽的型別
    pub locals: Vec<IrType>,
    /// 虛擬暫存器的型別
    pub vregs: Vec<IrType>,
    /// 程式進入點 `main` 的指令序列
    pub body: Vec<Inst>,
}

fn ir_type(t: Type) -> IrType {
    match t {
        Type::Int => IrType::I64,
        Type::Str => IrType::Str,
        Type::Void => unreachable!("void 不會存放在暫存器或變數中"),
    }
}

struct Lowerer {
    m: IrModule,
}

impl Lowerer {
    fn vreg(&mut self, ty: IrType) -> VReg {
        self.m.vregs.push(ty);
        VReg(self.m.vregs.len() as u32 - 1)
    }

    fn intern(&mut self, s: &str) -> usize {
        let bytes = s.as_bytes();
        if let Some(i) = self.m.strings.iter().position(|b| b == bytes) {
            return i;
        }
        self.m.strings.push(bytes.to_vec());
        self.m.strings.len() - 1
    }

    fn emit(&mut self, i: Inst) {
        self.m.body.push(i);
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
                let dst = self.vreg(self.m.locals[*local]);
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
                }
            }
        }
    }
}

/// 將型別檢查後的程式降轉為 IR。
pub fn lower(p: &TypedProgram) -> IrModule {
    let locals = p.locals.iter().map(|l| ir_type(l.ty)).collect();
    let mut l = Lowerer {
        m: IrModule {
            strings: Vec::new(),
            locals,
            vregs: Vec::new(),
            body: Vec::new(),
        },
    };
    for s in &p.body {
        match s {
            TStmt::Let { local, value } | TStmt::Assign { local, value } => {
                let src = l.expr(value).expect("型別檢查已保證有值");
                l.emit(Inst::StoreLocal { local: *local, src });
            }
            TStmt::Expr(e) => {
                l.expr(e);
            }
        }
    }
    l.m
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

impl fmt::Display for IrModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, s) in self.strings.iter().enumerate() {
            writeln!(f, "str.{i} = {:?}", String::from_utf8_lossy(s))?;
        }
        for (i, t) in self.locals.iter().enumerate() {
            writeln!(f, "local.{i}: {t}")?;
        }
        writeln!(f, "fn main() {{")?;
        for inst in &self.body {
            let t = |v: &VReg| self.vregs[v.0 as usize];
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
            }
        }
        writeln!(f, "  ret 0\n}}")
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
}
