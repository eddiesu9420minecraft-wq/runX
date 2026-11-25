//! 基礎標準函式庫的宣告（型別簽章）。
//! 實作位於後端（codegen），以原生機器碼直接產生，不依賴 C 執行期。

use crate::types::Type;

/// 可以用 `--init using <名稱>` 載入的函式庫。
pub const LIBRARIES: &[&str] = &["io", "string"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    /// `io.print(x)`：輸出 x 並換行。
    IoPrint,
    /// `io.write(x)`：輸出 x，不換行。
    IoWrite,
    /// `string.len(s)`：字串的位元組長度（UTF-8）。
    StringLen,
}

/// 參數規格。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Param {
    /// int 或 string 皆可
    Printable,
    Exact(Type),
}

pub struct Signature {
    pub builtin: Builtin,
    pub params: &'static [Param],
    pub ret: Type,
}

pub fn lookup(library: &str, function: &str) -> Option<Signature> {
    let sig = match (library, function) {
        ("io", "print") => Signature {
            builtin: Builtin::IoPrint,
            params: &[Param::Printable],
            ret: Type::Void,
        },
        ("io", "write") => Signature {
            builtin: Builtin::IoWrite,
            params: &[Param::Printable],
            ret: Type::Void,
        },
        ("string", "len") => Signature {
            builtin: Builtin::StringLen,
            params: &[Param::Exact(Type::Str)],
            ret: Type::Int,
        },
        _ => return None,
    };
    Some(sig)
}

/// 函式庫所提供的函式名稱（錯誤提示用）。
pub fn functions_of(library: &str) -> &'static [&'static str] {
    match library {
        "io" => &["print", "write"],
        "string" => &["len"],
        _ => &[],
    }
}
