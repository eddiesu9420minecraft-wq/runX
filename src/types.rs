//! runX 的型別。

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    /// 64 位元有號整數
    Int,
    /// `true` / `false`
    Bool,
    /// 不可變的 UTF-8 字串（需要 `--init using string`）
    Str,
    /// 無回傳值（只出現在函式回傳型別）
    Void,
    /// `int[]`, `bool[]`, `string[]`: a growable array (a reference: copies of an
    /// array value share the same elements).
    Array(Elem),
}

/// Element type of an array.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Elem {
    Int,
    Bool,
    Str,
}

impl Elem {
    pub fn of(t: Type) -> Option<Elem> {
        match t {
            Type::Int => Some(Elem::Int),
            Type::Bool => Some(Elem::Bool),
            Type::Str => Some(Elem::Str),
            _ => None,
        }
    }

    pub fn ty(self) -> Type {
        match self {
            Elem::Int => Type::Int,
            Elem::Bool => Type::Bool,
            Elem::Str => Type::Str,
        }
    }
}

impl Type {
    /// `int`, `bool` or `string` (what `io.print` accepts).
    pub fn is_basic(self) -> bool {
        matches!(self, Type::Int | Type::Bool | Type::Str)
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Type::Int => "int",
            Type::Bool => "bool",
            Type::Str => "string",
            Type::Void => "void",
            Type::Array(Elem::Int) => "int[]",
            Type::Array(Elem::Bool) => "bool[]",
            Type::Array(Elem::Str) => "string[]",
        })
    }
}
