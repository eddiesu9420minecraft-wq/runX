//! 基礎標準函式庫的宣告（型別簽章）。
//! 實作位於後端（codegen），以原生機器碼直接產生，不依賴 C 執行期。

use crate::types::Type;

/// 可以用 `--init using <名稱>` 載入的函式庫。
pub const LIBRARIES: &[&str] = &["io", "string", "shell", "array"];

/// 保留給未來的函式庫名稱（目前不能載入）。
/// `ui`：Rust 原生 UI Runtime（跨平台原生 GUI），介面草案見 `docs/ui-runtime.md`。
pub const RESERVED_LIBRARIES: &[(&str, &str)] = &[(
    "ui",
    "reserved for the native UI runtime (planned; see docs/ui-runtime.md) and not available in this version",
)];

/// 保留函式庫的說明；不是保留名稱時回傳 `None`。
pub fn reserved_library(name: &str) -> Option<&'static str> {
    RESERVED_LIBRARIES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, why)| *why)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    /// `io.print(x)`：輸出 x 並換行。
    IoPrint,
    /// `io.write(x)`：輸出 x，不換行。
    IoWrite,
    /// `string.len(s)`：字串的位元組長度（UTF-8）。
    StringLen,
    /// `shell(cmd)`：在執行期以系統命令處理器執行指令，等待結束並回傳結束碼。
    Shell,
    /// `string.concat(a, b)`: a new string.
    StringConcat,
    /// `string.byte(s, i)`: the byte at index `i` (0–255), bounds-checked.
    StringByte,
    /// `string.slice(s, start, end)`: bytes `start..end` (bounds-checked).
    StringSlice,
    /// `string.from_int(n)`: decimal text.
    StringFromInt,
    /// `array.new(count, value)`: `count` copies of `value`.
    ArrayNew,
    /// `array.len(a)`: number of elements.
    ArrayLen,
    /// `array.push(a, value)`: append (the array grows).
    ArrayPush,
}

/// 參數規格。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Param {
    /// int、bool 或 string 皆可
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
        ("string", "concat") => Signature {
            builtin: Builtin::StringConcat,
            params: &[Param::Exact(Type::Str), Param::Exact(Type::Str)],
            ret: Type::Str,
        },
        ("string", "byte") => Signature {
            builtin: Builtin::StringByte,
            params: &[Param::Exact(Type::Str), Param::Exact(Type::Int)],
            ret: Type::Int,
        },
        ("string", "slice") => Signature {
            builtin: Builtin::StringSlice,
            params: &[
                Param::Exact(Type::Str),
                Param::Exact(Type::Int),
                Param::Exact(Type::Int),
            ],
            ret: Type::Str,
        },
        ("string", "from_int") => Signature {
            builtin: Builtin::StringFromInt,
            params: &[Param::Exact(Type::Int)],
            ret: Type::Str,
        },
        _ => return None,
    };
    Some(sig)
}

/// 函式庫所提供的函式名稱（錯誤提示用）。
pub fn functions_of(library: &str) -> &'static [&'static str] {
    match library {
        "io" => &["print", "write"],
        "string" => &["len", "concat", "byte", "slice", "from_int"],
        "array" => &["new", "len", "push"],
        "shell" => &["shell"],
        _ => &[],
    }
}

/// 不需要 `<函式庫>.` 前綴、直接以名稱呼叫的函式庫函式（例如 `shell("…")`）。
/// 回傳 (所屬函式庫, 簽章)。
pub fn lookup_global(function: &str) -> Option<(&'static str, Signature)> {
    match function {
        "shell" => Some((
            "shell",
            Signature {
                builtin: Builtin::Shell,
                params: &[Param::Exact(Type::Str)],
                ret: Type::Int,
            },
        )),
        _ => None,
    }
}
