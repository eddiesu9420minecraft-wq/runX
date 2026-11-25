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
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Type::Int => "int",
            Type::Bool => "bool",
            Type::Str => "string",
            Type::Void => "void",
        })
    }
}
