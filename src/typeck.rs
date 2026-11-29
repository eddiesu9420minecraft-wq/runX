//! 語意分析與靜態型別檢查：AST → 已標註型別的程式（typed AST）。
//!
//! 檢查分三階段：
//! 1. 收集所有函數簽章（因此函數可以前向引用、互相呼叫與遞迴）。
//! 2. 檢查全域變數：初始值必須是編譯期常數，並在此求值（不執行任何使用者函數或 Shell）。
//! 3. 逐一檢查函數本體、`--run` 指令與 `--main` 區塊。每個函數與 `--main` 都有獨立的作用域，
//!    每個 `{ … }` 區塊再各自開一層作用域；全域變數在所有函數與 `--main` 中都看得到。
//!
//! 同時進行控制流程分析：非 void 函數的每條路徑都必須 `return`，`break` / `continue`
//! 只能出現在迴圈內，無法到達的程式碼會產生警告。

use std::collections::HashMap;

use crate::ast::{
    BinOp, EntryItem, Expr, ExprKind, ExternDecl, FunctionDecl, GlobalDecl, Ident, Program, Stmt,
    StructDecl,
};
use crate::diagnostic::{Diagnostic, Span};
use crate::stdlib::{self, Builtin, Param};
use crate::types::{Elem, Type};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local {
    pub name: String,
    pub ty: Type,
}

/// A value known at compile time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Const {
    Int(i64),
    Bool(bool),
    Str(String),
}

/// A module-level variable and its compile-time initial value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TGlobal {
    pub name: String,
    pub ty: Type,
    pub init: Const,
}

/// A struct type: its fields in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TStruct {
    pub name: String,
    pub fields: Vec<(String, Type)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedProgram {
    /// Struct types (index = `Type::Struct`).
    pub structs: Vec<TStruct>,
    /// 自訂函數（索引即 `TExprKind::FnCall::func`）
    pub functions: Vec<TFunction>,
    /// 全域變數（索引即 `TExprKind::Global` / `Place::Global`）
    pub globals: Vec<TGlobal>,
    /// 進入點（`--main` 區塊）的區域變數
    pub locals: Vec<Local>,
    /// 進入點依序執行的陳述句：`--run` 指令與 `--main` 區塊的內容
    pub body: Vec<TStmt>,
    pub warnings: Vec<Diagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TFunction {
    pub name: String,
    /// 參數型別；參數同時也是 `locals` 的前幾個元素
    pub params: Vec<Type>,
    pub ret: Type,
    pub locals: Vec<Local>,
    pub body: Vec<TStmt>,
    /// Source line of the declaration (for debug information).
    pub line: u32,
    /// `extern`: implemented outside runX (no body).
    pub external: Option<ExternSym>,
}

/// A C function declared with `extern`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternSym {
    /// The symbol to link against.
    pub symbol: String,
    /// `"kernel32"`, `"m"`, or an object / archive path relative to `file`.
    pub library: String,
    /// The source file of the declaration (`Span::file`).
    pub file: u16,
}

/// Where an assignment stores its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Local(usize),
    Global(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TStmt {
    /// 宣告並初始化區域變數
    Let {
        local: usize,
        value: TExpr,
    },
    Assign {
        place: Place,
        value: TExpr,
    },
    /// `object.field = value` / `op=` (the object is evaluated once)
    FieldStore {
        object: TExpr,
        field: usize,
        op: Option<BinOp>,
        value: TExpr,
    },
    /// `array[index] = value`, or `array[index] op= value` (index evaluated once)
    IndexStore {
        array: TExpr,
        index: TExpr,
        op: Option<BinOp>,
        value: TExpr,
    },
    Expr(TExpr),
    Return(Option<TExpr>),
    /// `--run shell(…)`：執行 Shell 指令，結束碼非 0 時以該結束碼結束整個程式
    RunShell(TExpr),
    If {
        cond: TExpr,
        then_body: Vec<TStmt>,
        else_body: Vec<TStmt>,
    },
    While {
        cond: TExpr,
        body: Vec<TStmt>,
    },
    /// `for var in start..end` (`inclusive`: `..=`); `start` and `end` are evaluated once.
    For {
        var: usize,
        start: TExpr,
        end: TExpr,
        inclusive: bool,
        body: Vec<TStmt>,
    },
    Break,
    Continue,
    /// Source position of the next statement (only produced with
    /// [`CheckOptions::lines`], for debug information).
    Line {
        line: u32,
        col: u32,
        file: u16,
    },
}

/// One source file of a program: the file being compiled (unit 0) or a module
/// loaded with `--init using "<file>.rux"`.
#[derive(Clone, Debug)]
pub struct Unit {
    /// Module name (the file stem); "" for unit 0.
    pub name: String,
    pub program: Program,
    /// `--init using "x.rux"` aliases of this unit → unit index.
    pub imports: HashMap<String, usize>,
}

/// What kind of thing a name refers to (for editors: hover, go to definition, …).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymKind {
    Function,
    Global,
    /// A `const` (global or local).
    Constant,
    /// A `struct` type.
    Struct,
    Param,
    Local,
    /// A `for` loop variable (read-only).
    LoopVar,
    /// A standard library (`io`, `string`, `shell`).
    Library,
    /// A standard library function (`io.print`, `shell`).
    Builtin,
}

/// A definition: user code (`span` is the name) or the standard library (`span` None).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymDef {
    pub name: String,
    pub kind: SymKind,
    pub span: Option<Span>,
    /// Type (`int`) or signature (`add(int a, int b) -> int`).
    pub detail: String,
    /// Enclosing function name, `--main`, or "" for top-level definitions.
    pub container: String,
}

/// Every definition and every resolved use of a name, recorded during type checking.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SymbolIndex {
    pub defs: Vec<SymDef>,
    /// (span of a use, index into `defs`)
    pub refs: Vec<(Span, usize)>,
}

impl SymbolIndex {
    /// Positions are in the file being analyzed (file 0).
    fn contains(span: Span, line: u32, col: u32) -> bool {
        span.file == 0 && span.line == line && col >= span.col && col < span.col + span.len
    }

    /// The definition referred to (or defined) at a 1-based line / character column.
    pub fn at(&self, line: u32, col: u32) -> Option<usize> {
        if let Some((_, d)) = self
            .refs
            .iter()
            .find(|(s, _)| Self::contains(*s, line, col))
        {
            return Some(*d);
        }
        self.defs
            .iter()
            .position(|d| d.span.is_some_and(|s| Self::contains(s, line, col)))
    }

    /// The span at a position (a use or a definition name).
    pub fn span_at(&self, line: u32, col: u32) -> Option<Span> {
        self.refs
            .iter()
            .map(|(s, _)| *s)
            .chain(self.defs.iter().filter_map(|d| d.span))
            .find(|s| Self::contains(*s, line, col))
    }

    /// All uses of definition `def` (not including the definition itself).
    pub fn uses(&self, def: usize) -> Vec<Span> {
        self.refs
            .iter()
            .filter(|(_, d)| *d == def)
            .map(|(s, _)| *s)
            .collect()
    }
}

/// Description of a standard library function for hover / completion.
pub fn builtin_detail(library: &str, function: &str) -> Option<&'static str> {
    Some(match (library, function) {
        ("io", "print") => "io.print(x: int | bool | string)  — print x and a newline",
        ("io", "write") => "io.write(x: int | bool | string)  — print x without a newline",
        ("string", "len") => "string.len(s: string) -> int  — length in UTF-8 bytes",
        ("string", "concat") => "string.concat(a: string, b: string) -> string  — a followed by b",
        ("string", "byte") => {
            "string.byte(s: string, i: int) -> int  — the byte at index i (0–255)"
        }
        ("string", "slice") => {
            "string.slice(s: string, start: int, end: int) -> string  — bytes start..end"
        }
        ("string", "from_int") => "string.from_int(n: int) -> string  — decimal text of n",
        ("shell", "shell") | ("", "shell") => {
            "shell(command: string) -> int  — run a shell command at run time, return its exit code"
        }
        _ => return None,
    })
}

/// Options of [`check_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckOptions {
    /// Emit [`TStmt::Line`] markers before every statement.
    pub lines: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TExpr {
    pub kind: TExprKind,
    pub ty: Type,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TExprKind {
    Int(i64),
    Bool(bool),
    Str(String),
    Local(usize),
    Global(usize),
    Neg(Box<TExpr>),
    Not(Box<TExpr>),
    /// Arithmetic (`int`), comparison (`bool`) or short-circuit logic (`bool`).
    Binary {
        op: BinOp,
        lhs: Box<TExpr>,
        rhs: Box<TExpr>,
    },
    Call {
        builtin: Builtin,
        args: Vec<TExpr>,
    },
    /// `[a, b, c]`
    ArrayLit {
        elem: Elem,
        items: Vec<TExpr>,
    },
    /// `Name(a, b)`: a new struct value.
    StructNew {
        id: u32,
        fields: Vec<TExpr>,
    },
    /// `value.field` (field by index)
    Field {
        base: Box<TExpr>,
        field: usize,
    },
    /// `array[index]` (bounds-checked at run time)
    Index {
        base: Box<TExpr>,
        index: Box<TExpr>,
    },
    /// 呼叫自訂函數
    FnCall {
        func: usize,
        args: Vec<TExpr>,
    },
}

/// Why an expression could not be evaluated at compile time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstError {
    /// It reads a variable or calls a function.
    NotConstant,
    /// `/` or `%` by zero.
    DivisionByZero,
}

/// Evaluate an expression at compile time.
///
/// Only literals, operators and (for global initializers) earlier globals are
/// constant; variables, function calls and `shell` never are, so nothing with a
/// side effect is ever executed by the compiler. Arithmetic wraps exactly like the
/// generated machine code (`i64::MIN / -1 == i64::MIN`, `i64::MIN % -1 == 0`), and
/// `&&` / `||` short-circuit: `false && f()` is the constant `false` because `f()`
/// would never run.
pub fn const_eval(e: &TExpr, globals: &[Const]) -> Result<Const, ConstError> {
    use ConstError::*;
    let int = |e: &TExpr| match const_eval(e, globals)? {
        Const::Int(v) => Ok(v),
        _ => Err(NotConstant),
    };
    let boolean = |e: &TExpr| match const_eval(e, globals)? {
        Const::Bool(v) => Ok(v),
        _ => Err(NotConstant),
    };
    Ok(match &e.kind {
        TExprKind::Int(v) => Const::Int(*v),
        TExprKind::Bool(v) => Const::Bool(*v),
        TExprKind::Str(s) => Const::Str(s.clone()),
        TExprKind::Global(id) => globals.get(*id).cloned().ok_or(NotConstant)?,
        TExprKind::Local(_)
        | TExprKind::Call { .. }
        | TExprKind::FnCall { .. }
        | TExprKind::ArrayLit { .. }
        | TExprKind::StructNew { .. }
        | TExprKind::Field { .. }
        | TExprKind::Index { .. } => {
            return Err(NotConstant);
        }
        TExprKind::Neg(inner) => Const::Int(int(inner)?.wrapping_neg()),
        TExprKind::Not(inner) => Const::Bool(!boolean(inner)?),
        TExprKind::Binary { op, lhs, rhs } => match op {
            BinOp::And => Const::Bool(boolean(lhs)? && boolean(rhs)?),
            BinOp::Or => Const::Bool(boolean(lhs)? || boolean(rhs)?),
            BinOp::Eq | BinOp::Ne => {
                let (l, r) = (const_eval(lhs, globals)?, const_eval(rhs, globals)?);
                Const::Bool((l == r) == (*op == BinOp::Eq))
            }
            _ => {
                let (l, r) = (int(lhs)?, int(rhs)?);
                match op {
                    BinOp::Add => Const::Int(l.wrapping_add(r)),
                    BinOp::Sub => Const::Int(l.wrapping_sub(r)),
                    BinOp::Mul => Const::Int(l.wrapping_mul(r)),
                    BinOp::Div if r == 0 => return Err(DivisionByZero),
                    BinOp::Div => Const::Int(l.wrapping_div(r)),
                    BinOp::Rem if r == 0 => return Err(DivisionByZero),
                    BinOp::Rem => Const::Int(l.wrapping_rem(r)),
                    BinOp::Lt => Const::Bool(l < r),
                    BinOp::Le => Const::Bool(l <= r),
                    BinOp::Gt => Const::Bool(l > r),
                    BinOp::Ge => Const::Bool(l >= r),
                    BinOp::And | BinOp::Or | BinOp::Eq | BinOp::Ne => unreachable!(),
                }
            }
        },
    })
}

/// 函數簽章（第一階段收集）。
struct FnSig {
    name: String,
    params: Vec<Type>,
    ret: Type,
}

/// 目前正在檢查的程式碼位置。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    /// `--main` 區塊
    Main,
    /// `--run` 指令的參數（沒有任何區域變數）
    Run,
    /// 全域變數的初始值
    GlobalInit,
    /// 第 n 個函數
    Function(usize),
}

/// How control leaves a statement (list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    /// Execution may continue with the next statement.
    Continues,
    /// Every path returns from the function.
    Returns,
    /// Every path leaves the block (`return`, `break` or `continue`), not all by `return`.
    Jumps,
}

impl Flow {
    /// Flow of an `if` with both branches.
    fn join(a: Flow, b: Flow) -> Flow {
        match (a, b) {
            (Flow::Returns, Flow::Returns) => Flow::Returns,
            (Flow::Continues, _) | (_, Flow::Continues) => Flow::Continues,
            _ => Flow::Jumps,
        }
    }
}

/// Per-function checking state (saved and restored around each function).
#[derive(Default)]
struct Frame {
    /// Innermost scope last.
    scopes: Vec<HashMap<String, usize>>,
    locals: Vec<Local>,
    /// Symbol index definition of each local (`usize::MAX`: none).
    defs: Vec<usize>,
    /// `for` loop variables (read-only).
    readonly: Vec<usize>,
    /// Local `const`s (read-only).
    consts: Vec<usize>,
    loop_depth: usize,
    saw_return: bool,
}

struct Checker {
    loaded: Vec<String>,
    sigs: Vec<FnSig>,
    fn_index: HashMap<String, usize>,
    globals: Vec<TGlobal>,
    global_index: HashMap<String, usize>,
    context: Context,
    frame: Frame,
    errors: Vec<Diagnostic>,
    warnings: Vec<Diagnostic>,
    opts: CheckOptions,
    index: SymbolIndex,
    /// Definition of each function signature (same order as `sigs`).
    fn_defs: Vec<usize>,
    /// Definition of each global (by `globals` index).
    global_defs: HashMap<usize, usize>,
    /// Definitions of standard library names (`io`, `io.print`).
    lib_defs: HashMap<String, usize>,
    /// Name of what is being checked (function name, `--main`, `--run`).
    container: String,
    /// Global `const`s: value (a literal expression) and symbol definition.
    consts: HashMap<String, (TExpr, usize)>,
    /// The unit (file) being checked.
    unit: usize,
    /// Per unit: module name and imports.
    unit_names: Vec<String>,
    unit_imports: Vec<HashMap<String, usize>>,
    /// Per unit: loaded standard libraries.
    unit_loaded: Vec<Vec<String>>,
    structs: Vec<TStruct>,
    /// Struct name key → index.
    struct_index: HashMap<String, u32>,
    struct_defs: Vec<usize>,
}

/// 不能拿來當函數名稱的保留字。
const RESERVED: &[&str] = &["int", "bool", "string", "void", "return", "using"];

const NO_INT_TO_BOOL: &str =
    "runX never converts `int` to `bool` implicitly; compare explicitly, e.g. `x != 0`";

impl Checker {
    fn err(&mut self, code: &'static str, msg: impl Into<String>, span: Span) {
        self.errors.push(Diagnostic::new(code, msg, span));
    }

    fn err_help(
        &mut self,
        code: &'static str,
        msg: impl Into<String>,
        span: Span,
        help: impl Into<String>,
    ) {
        self.errors
            .push(Diagnostic::new(code, msg, span).with_help(help));
    }

    /// Name of an item of `unit` in the shared function / global tables.
    fn key_in(unit: usize, name: &str) -> String {
        if unit == 0 {
            name.to_string()
        } else {
            format!("{unit}\u{1}{name}")
        }
    }

    fn key(&self, name: &str) -> String {
        Self::key_in(self.unit, name)
    }

    /// How an item of the current unit is shown (`util.add` for modules).
    fn shown_name(&self, name: &str) -> String {
        match self.unit_names.get(self.unit) {
            Some(m) if !m.is_empty() => format!("{m}.{name}"),
            _ => name.to_string(),
        }
    }

    /// The unit imported as `alias` by the current unit (a local variable of the
    /// same name hides it).
    fn module_alias(&self, alias: &str) -> Option<usize> {
        if self.frame.scopes.iter().any(|s| s.contains_key(alias)) {
            return None;
        }
        self.unit_imports.get(self.unit)?.get(alias).copied()
    }

    fn is_loaded(&self, lib: &str) -> bool {
        self.loaded.iter().any(|l| l == lib)
    }

    fn resolve_type(&mut self, name: &str, span: Span) -> Option<Type> {
        match name {
            "int" => Some(Type::Int),
            "bool" => Some(Type::Bool),
            n if self.struct_index.contains_key(&self.key(n)) => {
                Some(Type::Struct(self.struct_index[&self.key(n)]))
            }
            n if n.ends_with("[]") => {
                let elem = self.resolve_type(&n[..n.len() - 2], span)?;
                match Elem::of(elem) {
                    Some(e) => Some(Type::Array(e)),
                    None => {
                        self.err("E0209", format!("unknown type `{n}`"), span);
                        None
                    }
                }
            }
            "string" => {
                if !self.is_loaded("string") {
                    self.err_help(
                        "E0203",
                        "the `string` type requires the `string` library",
                        span,
                        "add `--init using string` at the top of the file",
                    );
                }
                Some(Type::Str)
            }
            other => {
                self.err_help(
                    "E0209",
                    format!("unknown type `{other}`"),
                    span,
                    "the available types are `int`, `bool`, `string` and arrays of them (`int[]`)",
                );
                None
            }
        }
    }

    /// 進入新的作用域（函數、`--main`、`--run` 或全域初始值），回傳舊的狀態供之後還原。
    fn enter(&mut self, context: Context) -> (Context, Frame) {
        let old = (self.context, std::mem::take(&mut self.frame));
        self.context = context;
        self.frame.scopes.push(HashMap::new());
        old
    }

    fn leave(&mut self, old: (Context, Frame)) -> Vec<Local> {
        self.context = old.0;
        std::mem::replace(&mut self.frame, old.1).locals
    }

    fn add_def(&mut self, name: &str, kind: SymKind, span: Option<Span>, detail: String) -> usize {
        let container = match kind {
            SymKind::Function | SymKind::Global | SymKind::Library | SymKind::Builtin => {
                String::new()
            }
            SymKind::Constant
                if self.context == Context::GlobalInit || self.frame.scopes.is_empty() =>
            {
                String::new()
            }
            _ => self.container.clone(),
        };
        self.index.defs.push(SymDef {
            name: name.to_string(),
            kind,
            span,
            detail,
            container,
        });
        self.index.defs.len() - 1
    }

    /// Record the definition of local `id` (a parameter, variable or loop variable).
    fn record_local(&mut self, id: usize, name: &Ident, kind: SymKind) {
        let ty = self.frame.locals[id].ty;
        let d = self.add_def(&name.name, kind, Some(name.span), ty.to_string());
        self.frame.defs[id] = d;
    }

    fn add_ref(&mut self, span: Span, def: usize) {
        if def != usize::MAX {
            self.index.refs.push((span, def));
        }
    }

    fn ref_place(&mut self, place: Place, span: Span) {
        let d = match place {
            Place::Local(id) => self.frame.defs.get(id).copied(),
            Place::Global(id) => self.global_defs.get(&id).copied(),
        };
        if let Some(d) = d {
            self.add_ref(span, d);
        }
    }

    /// Definition of a standard library name (`io`, or `io.print` with `function`).
    fn lib_def(&mut self, library: &str, function: Option<&str>) -> usize {
        let key = match function {
            Some(f) => format!("{library}.{f}"),
            None => library.to_string(),
        };
        if let Some(d) = self.lib_defs.get(&key) {
            return *d;
        }
        let (kind, detail) = match function {
            Some(f) => (
                SymKind::Builtin,
                builtin_detail(library, f).unwrap_or("").to_string(),
            ),
            None => (
                SymKind::Library,
                format!(
                    "library `{library}`: {}",
                    stdlib::functions_of(library).join(", ")
                ),
            ),
        };
        let name = if library.is_empty() {
            function.unwrap_or("").to_string()
        } else {
            key.clone()
        };
        let d = self.add_def(&name, kind, None, detail);
        self.lib_defs.insert(key, d);
        d
    }

    fn declare_local(&mut self, name: &str, ty: Type) -> usize {
        let id = self.frame.locals.len();
        self.frame.locals.push(Local {
            name: name.to_string(),
            ty,
        });
        self.frame.defs.push(usize::MAX);
        self.frame
            .scopes
            .last_mut()
            .expect("a scope is always open")
            .insert(name.to_string(), id);
        id
    }

    fn declared_in_current_scope(&self, name: &str) -> bool {
        self.frame
            .scopes
            .last()
            .is_some_and(|s| s.contains_key(name))
    }

    /// Resolve a variable: innermost local scope first, then globals.
    fn lookup(&self, name: &str) -> Option<Place> {
        for scope in self.frame.scopes.iter().rev() {
            if let Some(&id) = scope.get(name) {
                return Some(Place::Local(id));
            }
        }
        self.global_index
            .get(&self.key(name))
            .map(|&id| Place::Global(id))
    }

    fn place_type(&self, place: Place) -> Type {
        match place {
            Place::Local(id) => self.frame.locals[id].ty,
            Place::Global(id) => self.globals[id].ty,
        }
    }

    fn place_expr(&self, place: Place) -> TExpr {
        TExpr {
            kind: match place {
                Place::Local(id) => TExprKind::Local(id),
                Place::Global(id) => TExprKind::Global(id),
            },
            ty: self.place_type(place),
        }
    }

    fn unknown_variable(&mut self, name: &str, span: Span) {
        let msg = format!("cannot find variable `{name}` in this scope");
        if self.fn_index.contains_key(&self.key(name)) {
            self.err_help(
                "E0207",
                msg,
                span,
                format!("`{name}` is a function; call it with parentheses: `{name}()`"),
            );
        } else {
            self.err("E0207", msg, span);
        }
    }

    /// 檢查運算式並確保它有值（不是 void）。
    fn value(&mut self, e: &Expr) -> Option<TExpr> {
        let t = self.expr(e)?;
        if t.ty == Type::Void {
            self.err(
                "E0210",
                "this expression has no value (it returns `void`)",
                e.span,
            );
            return None;
        }
        Some(t)
    }

    /// A condition of `if` / `while`: must be `bool`.
    fn condition(&mut self, e: &Expr, keyword: &str) -> Option<TExpr> {
        let t = self.value(e)?;
        if t.ty != Type::Bool {
            let help = if t.ty == Type::Int {
                NO_INT_TO_BOOL.to_string()
            } else {
                format!("the condition of `{keyword}` must be a `bool` expression")
            };
            self.err_help(
                "E0222",
                format!("mismatched types: expected `bool`, found `{}`", t.ty),
                e.span,
                help,
            );
            return None;
        }
        Some(t)
    }

    /// 檢查呼叫參數的數量與型別。
    fn check_args(
        &mut self,
        what: &str,
        params: &[Param],
        args: &[Expr],
        span: Span,
    ) -> Option<Vec<TExpr>> {
        if args.len() != params.len() {
            self.err(
                "E0205",
                format!(
                    "{what} takes {} but {} supplied",
                    count(params.len(), "argument"),
                    supplied(args.len())
                ),
                span,
            );
            return None;
        }
        let mut targs = Vec::new();
        let mut ok = true;
        for (arg, param) in args.iter().zip(params) {
            let Some(t) = self.value(arg) else {
                ok = false;
                continue;
            };
            match param {
                Param::Printable if t.ty.is_basic() => {}
                Param::Printable => {
                    self.err_help(
                        "E0206",
                        format!("mismatched types: expected `int`, `bool` or `string`, found `{}`", t.ty),
                        arg.span,
                        "print the elements one by one, e.g. `for i in 0..array.len(xs) { io.print(xs[i]) }`",
                    );
                    ok = false;
                }
                Param::Exact(want) if *want == t.ty => {}
                Param::Exact(want) => {
                    self.err(
                        "E0206",
                        format!("mismatched types: expected `{want}`, found `{}`", t.ty),
                        arg.span,
                    );
                    ok = false;
                }
            }
            targs.push(t);
        }
        ok.then_some(targs)
    }

    /// `name(args)`：自訂函數，或不需前綴的函式庫函式（`shell`）。
    /// Call user function `id` (signature checks).
    fn user_call(
        &mut self,
        id: usize,
        function: &Ident,
        args: &[Expr],
        span: Span,
    ) -> Option<TExpr> {
        let params: Vec<Param> = self.sigs[id]
            .params
            .iter()
            .map(|t| Param::Exact(*t))
            .collect();
        let ret = self.sigs[id].ret;
        let what = format!("function `{}`", self.sigs[id].name);
        let targs = self.check_args(&what, &params, args, span)?;
        let _ = function;
        Some(TExpr {
            kind: TExprKind::FnCall {
                func: id,
                args: targs,
            },
            ty: ret,
        })
    }

    fn fn_call(&mut self, function: &Ident, args: &[Expr], span: Span) -> Option<TExpr> {
        if !self.fn_index.contains_key(&self.key(&function.name))
            && let Some(&sid) = self.struct_index.get(&self.key(&function.name))
        {
            // `Point(1, 2)`: construct a struct, fields in declaration order.
            let d = self.struct_defs[sid as usize];
            self.add_ref(function.span, d);
            let params: Vec<Param> = self.structs[sid as usize]
                .fields
                .iter()
                .map(|(_, t)| Param::Exact(*t))
                .collect();
            let what = format!("struct `{}`", function.name);
            let fields = self.check_args(&what, &params, args, span)?;
            return Some(TExpr {
                kind: TExprKind::StructNew { id: sid, fields },
                ty: Type::Struct(sid),
            });
        }
        if let Some(&id) = self.fn_index.get(&self.key(&function.name)) {
            let d = self.fn_defs[id];
            self.add_ref(function.span, d);
            let params: Vec<Param> = self.sigs[id]
                .params
                .iter()
                .map(|t| Param::Exact(*t))
                .collect();
            let ret = self.sigs[id].ret;
            let what = format!("function `{}`", function.name);
            let targs = self.check_args(&what, &params, args, span)?;
            return Some(TExpr {
                kind: TExprKind::FnCall {
                    func: id,
                    args: targs,
                },
                ty: ret,
            });
        }
        if let Some((lib, sig)) = stdlib::lookup_global(&function.name) {
            let d = self.lib_def("", Some(&function.name));
            self.add_ref(function.span, d);
            if !self.is_loaded(lib) {
                self.err_help(
                    "E0203",
                    format!("library `{lib}` is not loaded"),
                    function.span,
                    format!("add `--init using {lib}` at the top of the file"),
                );
                return None;
            }
            let what = format!("`{}`", function.name);
            let targs = self.check_args(&what, sig.params, args, span)?;
            return Some(TExpr {
                kind: TExprKind::Call {
                    builtin: sig.builtin,
                    args: targs,
                },
                ty: sig.ret,
            });
        }
        self.err(
            "E0221",
            format!("cannot find function `{}` in this program", function.name),
            function.span,
        );
        None
    }

    /// Type of a binary operation, or an error.
    fn binary_type(&mut self, op: BinOp, l: Type, r: Type, span: Span) -> Option<Type> {
        let msg = || format!("cannot apply operator `{}` to `{l}` and `{r}`", op.symbol());
        if op.is_arithmetic() {
            if l == Type::Int && r == Type::Int {
                return Some(Type::Int);
            }
            if l == Type::Str && r == Type::Str && op == BinOp::Add {
                self.err_help(
                    "E0211",
                    msg(),
                    span,
                    "string concatenation is not supported in runX v0.0.3",
                );
            } else {
                self.err("E0211", msg(), span);
            }
            return None;
        }
        match op {
            BinOp::Eq | BinOp::Ne => {
                if l == r && l.is_basic() {
                    return Some(Type::Bool);
                }
                if l == r {
                    self.err_help(
                        "E0211",
                        msg(),
                        span,
                        "arrays are compared element by element in a loop; `==` would only compare which array it is",
                    );
                    return None;
                }
                self.err_help(
                    "E0206",
                    format!("mismatched types: cannot compare `{l}` with `{r}`"),
                    span,
                    format!("both sides of `{}` must have the same type", op.symbol()),
                );
                None
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                if l == Type::Int && r == Type::Int {
                    return Some(Type::Bool);
                }
                self.err_help(
                    "E0211",
                    msg(),
                    span,
                    "only `int` values can be ordered; `bool` and `string` support `==` and `!=`",
                );
                None
            }
            _ => {
                // && / ||
                if l == Type::Bool && r == Type::Bool {
                    return Some(Type::Bool);
                }
                if l == Type::Int || r == Type::Int {
                    self.err_help("E0211", msg(), span, NO_INT_TO_BOOL);
                } else {
                    self.err_help(
                        "E0211",
                        msg(),
                        span,
                        format!("both operands of `{}` must be `bool`", op.symbol()),
                    );
                }
                None
            }
        }
    }

    fn expr(&mut self, e: &Expr) -> Option<TExpr> {
        match &e.kind {
            ExprKind::Int(v) => Some(TExpr {
                kind: TExprKind::Int(*v),
                ty: Type::Int,
            }),
            ExprKind::Bool(v) => Some(TExpr {
                kind: TExprKind::Bool(*v),
                ty: Type::Bool,
            }),
            ExprKind::Str(s) => Some(TExpr {
                kind: TExprKind::Str(s.clone()),
                ty: Type::Str,
            }),
            ExprKind::Var(name) => match self.lookup(name) {
                Some(place) => {
                    self.ref_place(place, e.span);
                    Some(self.place_expr(place))
                }
                None if self.consts.contains_key(&self.key(name)) => {
                    let (value, def) = self.consts[&self.key(name)].clone();
                    self.add_ref(e.span, def);
                    Some(value)
                }
                None => {
                    self.unknown_variable(name, e.span);
                    None
                }
            },
            ExprKind::Neg(inner) => {
                let inner_t = self.value(inner)?;
                if inner_t.ty != Type::Int {
                    self.err(
                        "E0211",
                        format!("cannot apply unary operator `-` to type `{}`", inner_t.ty),
                        e.span,
                    );
                    return None;
                }
                Some(TExpr {
                    kind: TExprKind::Neg(Box::new(inner_t)),
                    ty: Type::Int,
                })
            }
            ExprKind::Not(inner) => {
                let inner_t = self.value(inner)?;
                if inner_t.ty != Type::Bool {
                    let msg = format!("cannot apply unary operator `!` to type `{}`", inner_t.ty);
                    if inner_t.ty == Type::Int {
                        self.err_help("E0211", msg, e.span, NO_INT_TO_BOOL);
                    } else {
                        self.err("E0211", msg, e.span);
                    }
                    return None;
                }
                Some(TExpr {
                    kind: TExprKind::Not(Box::new(inner_t)),
                    ty: Type::Bool,
                })
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let (l, r) = (self.value(lhs), self.value(rhs));
                let (l, r) = (l?, r?);
                let ty = self.binary_type(*op, l.ty, r.ty, e.span)?;
                Some(TExpr {
                    kind: TExprKind::Binary {
                        op: *op,
                        lhs: Box::new(l),
                        rhs: Box::new(r),
                    },
                    ty,
                })
            }
            ExprKind::FnCall { function, args } => self.fn_call(function, args, e.span),
            ExprKind::ArrayLit(items) => {
                let mut titems = Vec::new();
                for it in items {
                    titems.push(self.value(it));
                }
                let Some(first) = titems.first().cloned().flatten() else {
                    if items.is_empty() {
                        self.err_help(
                            "E0237",
                            "cannot infer the element type of an empty array `[]`",
                            e.span,
                            "use `array.new(0, 0)` for an empty `int[]` (or `array.new(0, \"\")` for `string[]`)",
                        );
                    }
                    return None;
                };
                let Some(elem) = Elem::of(first.ty) else {
                    self.err(
                        "E0206",
                        format!("an array cannot hold `{}` values", first.ty),
                        items[0].span,
                    );
                    return None;
                };
                let mut out = Vec::new();
                for (it, t) in items.iter().zip(titems) {
                    let t = t?;
                    if t.ty != elem.ty() {
                        self.err(
                            "E0206",
                            format!(
                                "mismatched types: this array holds `{}`, found `{}`",
                                elem.ty(),
                                t.ty
                            ),
                            it.span,
                        );
                        return None;
                    }
                    out.push(t);
                }
                Some(TExpr {
                    kind: TExprKind::ArrayLit { elem, items: out },
                    ty: Type::Array(elem),
                })
            }
            ExprKind::Index { base, index } => {
                let (b, i) = (self.value(base), self.value(index));
                let (b, i) = (b?, i?);
                let Type::Array(elem) = b.ty else {
                    self.err(
                        "E0211",
                        format!("cannot index a value of type `{}`", b.ty),
                        base.span,
                    );
                    return None;
                };
                if i.ty != Type::Int {
                    self.err(
                        "E0206",
                        format!("mismatched types: an index must be `int`, found `{}`", i.ty),
                        index.span,
                    );
                    return None;
                }
                Some(TExpr {
                    kind: TExprKind::Index {
                        base: Box::new(b),
                        index: Box::new(i),
                    },
                    ty: elem.ty(),
                })
            }
            ExprKind::Call {
                library,
                function,
                args,
            } if library.name == "array" && self.module_alias("array").is_none() => {
                if !self.is_loaded("array") {
                    self.err_help(
                        "E0203",
                        "library `array` is not loaded",
                        library.span,
                        "add `--init using array` at the top of the file",
                    );
                    return None;
                }
                let d = self.lib_def("array", None);
                self.add_ref(library.span, d);
                let (builtin, n) = match function.name.as_str() {
                    "new" => (Builtin::ArrayNew, 2),
                    "len" => (Builtin::ArrayLen, 1),
                    "push" => (Builtin::ArrayPush, 2),
                    other => {
                        self.err_help(
                            "E0204",
                            format!("library `array` has no function named `{other}`"),
                            function.span,
                            "available functions in `array`: `new`, `len`, `push`",
                        );
                        return None;
                    }
                };
                let d = self.lib_def("array", Some(&function.name));
                self.add_ref(function.span, d);
                if args.len() != n {
                    self.err(
                        "E0205",
                        format!(
                            "`array.{}` takes {} but {} supplied",
                            function.name,
                            count(n, "argument"),
                            supplied(args.len())
                        ),
                        e.span,
                    );
                    return None;
                }
                let targs: Vec<Option<TExpr>> = args.iter().map(|a| self.value(a)).collect();
                let targs: Vec<TExpr> = targs.into_iter().collect::<Option<_>>()?;
                let ty = match builtin {
                    Builtin::ArrayNew => {
                        if targs[0].ty != Type::Int {
                            self.err(
                                "E0206",
                                format!(
                                    "mismatched types: the count must be `int`, found `{}`",
                                    targs[0].ty
                                ),
                                args[0].span,
                            );
                            return None;
                        }
                        let Some(elem) = Elem::of(targs[1].ty) else {
                            self.err(
                                "E0206",
                                format!("an array cannot hold `{}` values", targs[1].ty),
                                args[1].span,
                            );
                            return None;
                        };
                        Type::Array(elem)
                    }
                    _ => {
                        let Type::Array(elem) = targs[0].ty else {
                            self.err(
                                "E0206",
                                format!(
                                    "mismatched types: expected an array, found `{}`",
                                    targs[0].ty
                                ),
                                args[0].span,
                            );
                            return None;
                        };
                        if builtin == Builtin::ArrayPush {
                            if targs[1].ty != elem.ty() {
                                self.err(
                                    "E0206",
                                    format!(
                                        "mismatched types: this array holds `{}`, found `{}`",
                                        elem.ty(),
                                        targs[1].ty
                                    ),
                                    args[1].span,
                                );
                                return None;
                            }
                            Type::Void
                        } else {
                            Type::Int
                        }
                    }
                };
                Some(TExpr {
                    kind: TExprKind::Call {
                        builtin,
                        args: targs,
                    },
                    ty,
                })
            }
            ExprKind::Field { base, field } => {
                let object = self.value(base)?;
                self.field_of(object, field)
            }
            ExprKind::Member { base, member } if self.lookup(&base.name).is_some() => {
                let place = self.lookup(&base.name).unwrap();
                self.ref_place(place, base.span);
                let object = self.place_expr(place);
                self.field_of(object, member)
            }
            ExprKind::Member { base, member } => {
                let Some(m) = self.module_alias(&base.name) else {
                    self.err_help(
                        "E0215",
                        format!("`{}` is not a module, so `{}.{}` does not exist", base.name, base.name, member.name),
                        e.span,
                        "import a module with `--init using \"<name>.rux\"`; library functions are called with parentheses, e.g. `io.print(x)`",
                    );
                    return None;
                };
                let key = Self::key_in(m, &member.name);
                if let Some((value, def)) = self.consts.get(&key).cloned() {
                    self.add_ref(member.span, def);
                    return Some(value);
                }
                if let Some(&id) = self.global_index.get(&key) {
                    if let Some(d) = self.global_defs.get(&id).copied() {
                        self.add_ref(member.span, d);
                    }
                    return Some(self.place_expr(Place::Global(id)));
                }
                self.err(
                    "E0215",
                    format!(
                        "module `{}` has no constant or global variable named `{}`",
                        base.name, member.name
                    ),
                    member.span,
                );
                None
            }
            ExprKind::Call {
                library,
                function,
                args,
            } if self.module_alias(&library.name).is_some() => {
                let m = self.module_alias(&library.name).unwrap();
                let Some(&id) = self.fn_index.get(&Self::key_in(m, &function.name)) else {
                    self.err(
                        "E0221",
                        format!(
                            "module `{}` has no function named `{}`",
                            library.name, function.name
                        ),
                        function.span,
                    );
                    return None;
                };
                let d = self.fn_defs[id];
                self.add_ref(function.span, d);
                self.user_call(id, function, args, e.span)
            }
            ExprKind::Call {
                library,
                function,
                args,
            } => {
                let lib = library.name.as_str();
                if stdlib::LIBRARIES.contains(&lib) {
                    let d = self.lib_def(lib, None);
                    self.add_ref(library.span, d);
                    if stdlib::lookup(lib, &function.name).is_some() {
                        let d = self.lib_def(lib, Some(&function.name));
                        self.add_ref(function.span, d);
                    }
                }
                if let Some(why) = stdlib::reserved_library(lib) {
                    self.err("E0229", format!("library `{lib}` is {why}"), library.span);
                    return None;
                }
                if !stdlib::LIBRARIES.contains(&lib) {
                    self.err("E0201", format!("unknown library `{lib}`"), library.span);
                    return None;
                }
                if !self.is_loaded(lib) {
                    self.err_help(
                        "E0203",
                        format!("library `{lib}` is not loaded"),
                        library.span,
                        format!("add `--init using {lib}` at the top of the file"),
                    );
                    return None;
                }
                let Some(sig) = stdlib::lookup(lib, &function.name) else {
                    let avail = backticked(stdlib::functions_of(lib));
                    self.err_help(
                        "E0204",
                        format!("library `{lib}` has no function named `{}`", function.name),
                        function.span,
                        format!("available functions in `{lib}`: {avail}"),
                    );
                    return None;
                };
                let what = format!("`{lib}.{}`", function.name);
                let targs = self.check_args(&what, sig.params, args, e.span)?;
                Some(TExpr {
                    kind: TExprKind::Call {
                        builtin: sig.builtin,
                        args: targs,
                    },
                    ty: sig.ret,
                })
            }
        }
    }

    /// Check a `{ … }` body in a new scope.
    fn block(&mut self, body: &[Stmt]) -> (Vec<TStmt>, Flow) {
        self.frame.scopes.push(HashMap::new());
        let r = self.stmts(body);
        self.frame.scopes.pop();
        r
    }

    /// A loop body: new scope, `break` / `continue` allowed.
    fn loop_body(&mut self, body: &[Stmt]) -> Vec<TStmt> {
        self.frame.loop_depth += 1;
        let (b, _) = self.block(body);
        self.frame.loop_depth -= 1;
        b
    }

    fn mismatch_help(declared: Type, found: Type) -> Option<&'static str> {
        match (declared, found) {
            (Type::Bool, Type::Int) => Some(NO_INT_TO_BOOL),
            (Type::Int, Type::Bool) => Some("runX never converts `bool` to `int` implicitly"),
            _ => None,
        }
    }

    fn stmt(&mut self, s: &Stmt) -> (Option<TStmt>, Flow) {
        let flow = match s {
            Stmt::Return { .. } => Flow::Returns,
            Stmt::Break(_) | Stmt::Continue(_) => Flow::Jumps,
            _ => Flow::Continues,
        };
        match s {
            Stmt::If {
                cond,
                then_body,
                else_body,
                ..
            } => {
                let cond = self.condition(cond, "if");
                let (then_body, then_flow) = self.block(then_body);
                let (else_body, else_flow) = match else_body {
                    Some(b) => self.block(b),
                    None => (Vec::new(), Flow::Continues),
                };
                let stmt = cond.map(|cond| TStmt::If {
                    cond,
                    then_body,
                    else_body,
                });
                (stmt, Flow::join(then_flow, else_flow))
            }
            Stmt::While { cond, body, .. } => {
                let cond = self.condition(cond, "while");
                let body = self.loop_body(body);
                (
                    cond.map(|cond| TStmt::While { cond, body }),
                    Flow::Continues,
                )
            }
            Stmt::For {
                var,
                start,
                end,
                inclusive,
                body,
                ..
            } => {
                let bound = |c: &mut Self, e: &Expr| {
                    let t = c.value(e)?;
                    if t.ty != Type::Int {
                        c.err_help(
                            "E0224",
                            format!(
                                "mismatched types: range bounds must be `int`, found `{}`",
                                t.ty
                            ),
                            e.span,
                            "`for` loops over integer ranges, e.g. `for i in 0..10`",
                        );
                        return None;
                    }
                    Some(t)
                };
                // The bounds are evaluated outside the loop variable's scope.
                let start = bound(self, start);
                let end = bound(self, end);
                self.frame.scopes.push(HashMap::new());
                let id = self.declare_local(&var.name, Type::Int);
                self.record_local(id, var, SymKind::LoopVar);
                self.frame.readonly.push(id);
                self.frame.loop_depth += 1;
                let (body, _) = self.stmts(body);
                self.frame.loop_depth -= 1;
                self.frame.scopes.pop();
                let stmt = match (start, end) {
                    (Some(start), Some(end)) => Some(TStmt::For {
                        var: id,
                        start,
                        end,
                        inclusive: *inclusive,
                        body,
                    }),
                    _ => None,
                };
                (stmt, Flow::Continues)
            }
            Stmt::Break(span) | Stmt::Continue(span) => {
                let is_break = matches!(s, Stmt::Break(_));
                let word = if is_break { "break" } else { "continue" };
                if self.frame.loop_depth == 0 {
                    self.err_help(
                        "E0223",
                        format!("`{word}` outside of a loop"),
                        *span,
                        format!("`{word}` can only be used inside a `while` or `for` loop"),
                    );
                    return (None, flow);
                }
                let stmt = if is_break {
                    TStmt::Break
                } else {
                    TStmt::Continue
                };
                (Some(stmt), flow)
            }
            _ => (self.simple_stmt(s), flow),
        }
    }

    fn simple_stmt(&mut self, s: &Stmt) -> Option<TStmt> {
        match s {
            Stmt::VarDecl {
                ty,
                name,
                value,
                constant,
            } => {
                let declared = self.resolve_type(&ty.name, ty.span);
                let v = self.value(value);
                if self.declared_in_current_scope(&name.name) {
                    self.err(
                        "E0208",
                        format!("variable `{}` is already declared in this scope", name.name),
                        name.span,
                    );
                    return None;
                }
                let declared = declared?;
                // 即使初始值有錯也登記變數，避免後續產生連帶錯誤。
                let id = self.declare_local(&name.name, declared);
                if *constant {
                    self.frame.consts.push(id);
                    self.record_local(id, name, SymKind::Constant);
                } else {
                    self.record_local(id, name, SymKind::Local);
                }
                let v = v?;
                if v.ty != declared {
                    let msg = format!(
                        "mismatched types: `{}` is declared as `{declared}` but initialized with `{}`",
                        name.name, v.ty
                    );
                    match Self::mismatch_help(declared, v.ty) {
                        Some(h) => self.err_help("E0206", msg, value.span, h),
                        None => self.err("E0206", msg, value.span),
                    }
                    return None;
                }
                Some(TStmt::Let {
                    local: id,
                    value: v,
                })
            }
            Stmt::FieldAssign {
                object,
                field,
                op,
                value,
            } => {
                let v = self.value(value);
                let object = self.value(object)?;
                let Type::Struct(sid) = object.ty else {
                    self.err(
                        "E0215",
                        format!("a value of type `{}` has no fields", object.ty),
                        field.span,
                    );
                    return None;
                };
                let Some(fi) = self.structs[sid as usize]
                    .fields
                    .iter()
                    .position(|(n, _)| *n == field.name)
                else {
                    self.err(
                        "E0215",
                        format!("struct `{}` has no field `{}`", object.ty, field.name),
                        field.span,
                    );
                    return None;
                };
                let want = self.structs[sid as usize].fields[fi].1;
                let v = v?;
                match op {
                    None if v.ty != want => {
                        self.err(
                            "E0206",
                            format!(
                                "mismatched types: field `{}` is `{want}`, found `{}`",
                                field.name, v.ty
                            ),
                            value.span,
                        );
                        return None;
                    }
                    Some(op) if want != Type::Int || v.ty != Type::Int => {
                        self.err(
                            "E0211",
                            format!("`{}=` needs `int` on both sides", op.symbol()),
                            value.span,
                        );
                        return None;
                    }
                    _ => {}
                }
                Some(TStmt::FieldStore {
                    object,
                    field: fi,
                    op: *op,
                    value: v,
                })
            }
            Stmt::IndexAssign {
                target,
                index,
                op,
                value,
            } => {
                let (i, v) = (self.value(index), self.value(value));
                let Some(place) = self.lookup(&target.name) else {
                    self.unknown_variable(&target.name, target.span);
                    return None;
                };
                self.ref_place(place, target.span);
                let array = self.place_expr(place);
                let Type::Array(elem) = array.ty else {
                    self.err(
                        "E0211",
                        format!("cannot index a value of type `{}`", array.ty),
                        target.span,
                    );
                    return None;
                };
                let (i, v) = (i?, v?);
                if i.ty != Type::Int {
                    self.err(
                        "E0206",
                        format!("mismatched types: an index must be `int`, found `{}`", i.ty),
                        index.span,
                    );
                    return None;
                }
                match op {
                    None if v.ty != elem.ty() => {
                        self.err(
                            "E0206",
                            format!(
                                "mismatched types: this array holds `{}`, found `{}`",
                                elem.ty(),
                                v.ty
                            ),
                            value.span,
                        );
                        return None;
                    }
                    Some(op) if elem != Elem::Int || v.ty != Type::Int => {
                        self.err(
                            "E0211",
                            format!("`{}=` needs `int` on both sides", op.symbol()),
                            value.span,
                        );
                        return None;
                    }
                    _ => {}
                }
                Some(TStmt::IndexStore {
                    array,
                    index: i,
                    op: *op,
                    value: v,
                })
            }
            Stmt::Assign { name, op, value } => {
                let v = self.value(value);
                let Some(place) = self.lookup(&name.name) else {
                    if let Some((_, def)) = self.consts.get(&self.key(&name.name)).cloned() {
                        self.add_ref(name.span, def);
                        self.err_help(
                            "E0230",
                            format!("cannot assign to constant `{}`", name.name),
                            name.span,
                            "constants are read-only; declare a variable instead (`int x = …`)",
                        );
                    } else {
                        self.unknown_variable(&name.name, name.span);
                    }
                    return None;
                };
                self.ref_place(place, name.span);
                if let Place::Local(id) = place
                    && self.frame.consts.contains(&id)
                {
                    self.err_help(
                        "E0230",
                        format!("cannot assign to constant `{}`", name.name),
                        name.span,
                        "constants are read-only; declare a variable instead (`int x = …`)",
                    );
                    return None;
                }
                if let Place::Local(id) = place
                    && self.frame.readonly.contains(&id)
                {
                    self.err_help(
                        "E0225",
                        format!("cannot assign to loop variable `{}`", name.name),
                        name.span,
                        format!(
                            "`for` loop variables are read-only; copy it first: `int j = {}`",
                            name.name
                        ),
                    );
                    return None;
                }
                let v = v?;
                let want = self.place_type(place);
                let value_t = match op {
                    None => v,
                    Some(op) => {
                        if want != Type::Int || v.ty != Type::Int {
                            self.err_help(
                                "E0211",
                                format!(
                                    "cannot apply `{}=` to `{want}` and `{}`",
                                    op.symbol(),
                                    v.ty
                                ),
                                name.span.to(value.span),
                                "compound assignment (`+=`, `-=`, `*=`, `/=`, `%=`) only works on `int`",
                            );
                            return None;
                        }
                        TExpr {
                            kind: TExprKind::Binary {
                                op: *op,
                                lhs: Box::new(self.place_expr(place)),
                                rhs: Box::new(v),
                            },
                            ty: Type::Int,
                        }
                    }
                };
                if value_t.ty != want {
                    let msg = format!(
                        "mismatched types: `{}` has type `{want}` but the assigned value is `{}`",
                        name.name, value_t.ty
                    );
                    match Self::mismatch_help(want, value_t.ty) {
                        Some(h) => self.err_help("E0206", msg, value.span, h),
                        None => self.err("E0206", msg, value.span),
                    }
                    return None;
                }
                Some(TStmt::Assign {
                    place,
                    value: value_t,
                })
            }
            Stmt::Return { value, span } => {
                let Context::Function(id) = self.context else {
                    self.err("E0220", "`return` outside of a function", *span);
                    return None;
                };
                self.frame.saw_return = true;
                let want = self.sigs[id].ret;
                let fname = self.sigs[id].name.clone();
                match value {
                    None if want == Type::Void => Some(TStmt::Return(None)),
                    None => {
                        self.err(
                            "E0217",
                            format!("`return` without a value in function `{fname}`, which returns `{want}`"),
                            *span,
                        );
                        None
                    }
                    Some(v) if want == Type::Void => {
                        self.err_help(
                            "E0216",
                            format!(
                                "function `{fname}` has no return type and cannot return a value"
                            ),
                            v.span,
                            format!("declare a return type, e.g. `{fname}(…) -> int`"),
                        );
                        None
                    }
                    Some(v) => {
                        let t = self.value(v)?;
                        if t.ty != want {
                            self.err(
                                "E0218",
                                format!(
                                    "mismatched return type: function `{fname}` returns `{want}`, found `{}`",
                                    t.ty
                                ),
                                v.span,
                            );
                            return None;
                        }
                        Some(TStmt::Return(Some(t)))
                    }
                }
            }
            Stmt::Expr(e) => {
                if !matches!(e.kind, ExprKind::Call { .. } | ExprKind::FnCall { .. }) {
                    self.err_help(
                        "E0212",
                        "expression statement has no effect",
                        e.span,
                        "a statement must be a declaration, an assignment, a control-flow statement or a function call",
                    );
                    return None;
                }
                self.expr(e).map(TStmt::Expr)
            }
            Stmt::If { .. }
            | Stmt::While { .. }
            | Stmt::For { .. }
            | Stmt::Break(_)
            | Stmt::Continue(_) => unreachable!("handled by `stmt`"),
        }
    }

    /// 依序檢查陳述句；無法到達的陳述句（`return`、`break`、`continue` 之後）
    /// 會產生警告並被捨棄。
    fn stmts(&mut self, body: &[Stmt]) -> (Vec<TStmt>, Flow) {
        let mut out = Vec::new();
        let mut flow = Flow::Continues;
        let mut cause = "";
        for s in body {
            if flow != Flow::Continues {
                self.warnings.push(
                    Diagnostic::warning(
                        "W0002",
                        format!("unreachable code after {cause}"),
                        s.span(),
                    )
                    .with_help("this statement can never run; remove it"),
                );
                break;
            }
            let (t, f) = self.stmt(s);
            if self.opts.lines && t.is_some() {
                let sp = s.span();
                out.push(TStmt::Line {
                    line: sp.line,
                    col: sp.col,
                    file: sp.file,
                });
            }
            out.extend(t);
            flow = f;
            cause = match s {
                Stmt::Return { .. } => "`return`",
                Stmt::Break(_) => "`break`",
                Stmt::Continue(_) => "`continue`",
                _ => "an `if` whose every branch returns or jumps",
            };
        }
        (out, flow)
    }

    /// 第一階段：登記函數簽章。
    fn declare_function(&mut self, f: &FunctionDecl) {
        let name = &f.name.name;
        if RESERVED.contains(&name.as_str()) || stdlib::LIBRARIES.contains(&name.as_str()) {
            self.err(
                "E0214",
                format!("`{name}` is a reserved word or standard library name and cannot be used as a function name"),
                f.name.span,
            );
        } else if self.fn_index.contains_key(&self.key(name)) {
            self.err(
                "E0213",
                format!("function `{name}` is defined multiple times"),
                f.name.span,
            );
        }
        let mut params = Vec::new();
        let mut seen: Vec<&str> = Vec::new();
        for p in &f.params {
            if seen.contains(&p.name.name.as_str()) {
                self.err(
                    "E0208",
                    format!("parameter `{}` is declared more than once", p.name.name),
                    p.name.span,
                );
            }
            seen.push(&p.name.name);
            params.push(
                self.resolve_type(&p.ty.name, p.ty.span)
                    .unwrap_or(Type::Int),
            );
        }
        let ret = match &f.ret {
            None => Type::Void,
            Some(t) => self.resolve_type(&t.name, t.span).unwrap_or(Type::Int),
        };
        let id = self.sigs.len();
        let shown: Vec<String> = f
            .params
            .iter()
            .zip(&params)
            .map(|(p, t)| format!("{t} {}", p.name.name))
            .collect();
        let detail = format!(
            "{name}({}){}",
            shown.join(", "),
            if ret == Type::Void {
                String::new()
            } else {
                format!(" -> {ret}")
            }
        );
        let d = self.add_def(name, SymKind::Function, Some(f.name.span), detail);
        self.fn_defs.push(d);
        let shown = self.shown_name(name);
        self.sigs.push(FnSig {
            name: shown,
            params,
            ret,
        });
        let key = self.key(name);
        self.fn_index.entry(key).or_insert(id);
    }

    /// 第二階段：全域變數（初始值在編譯期求值）。
    fn declare_global(&mut self, g: &GlobalDecl) {
        let declared = self.resolve_type(&g.ty.name, g.ty.span);
        let def = self.add_def(
            &g.name.name,
            if g.constant {
                SymKind::Constant
            } else {
                SymKind::Global
            },
            Some(g.name.span),
            g.ty.name.clone(),
        );
        let old = self.enter(Context::GlobalInit);
        let v = self.value(&g.value);
        self.leave(old);
        if self.global_index.contains_key(&self.key(&g.name.name))
            || self.consts.contains_key(&self.key(&g.name.name))
        {
            self.err(
                "E0228",
                format!(
                    "global {} `{}` is defined multiple times",
                    if g.constant { "constant" } else { "variable" },
                    g.name.name
                ),
                g.name.span,
            );
            return;
        }
        let (Some(declared), Some(v)) = (declared, v) else {
            return;
        };
        if v.ty != declared {
            let msg = format!(
                "mismatched types: `{}` is declared as `{declared}` but initialized with `{}`",
                g.name.name, v.ty
            );
            match Self::mismatch_help(declared, v.ty) {
                Some(h) => self.err_help("E0206", msg, g.value.span, h),
                None => self.err("E0206", msg, g.value.span),
            }
            return;
        }
        let inits: Vec<Const> = self.globals.iter().map(|g| g.init.clone()).collect();
        match const_eval(&v, &inits) {
            Ok(init) if g.constant => {
                // A constant has no storage: every use becomes its value.
                let kind = match &init {
                    Const::Int(x) => TExprKind::Int(*x),
                    Const::Bool(x) => TExprKind::Bool(*x),
                    Const::Str(x) => TExprKind::Str(x.clone()),
                };
                let shown = match &init {
                    Const::Str(x) => crate::dap::eval::quote(x),
                    Const::Int(x) => x.to_string(),
                    Const::Bool(x) => x.to_string(),
                };
                self.index.defs[def].detail = format!("const {declared} {} = {shown}", g.name.name);
                self.consts.insert(
                    self.key(&g.name.name),
                    (
                        TExpr {
                            kind,
                            ty: declared,
                        },
                        def,
                    ),
                );
            }
            Ok(init) => {
                self.global_defs.insert(self.globals.len(), def);
                self.global_index
                    .insert(self.key(&g.name.name), self.globals.len());
                self.globals.push(TGlobal {
                    name: self.shown_name(&g.name.name),
                    ty: declared,
                    init,
                });
            }
            Err(ConstError::NotConstant) => self.err_help(
                "E0226",
                format!(
                    "the initial value of global {} `{}` must be a compile-time constant",
                    if g.constant { "constant" } else { "variable" },
                    g.name.name
                ),
                g.value.span,
                "use literals, operators and earlier globals (e.g. `int limit = 60 * 60`); \
                 function calls and `shell` run only at run time, so assign them inside a function or `--main`",
            ),
            Err(ConstError::DivisionByZero) => self.err(
                "E0227",
                format!(
                    "the initial value of global {} `{}` divides by zero",
                    if g.constant { "constant" } else { "variable" },
                    g.name.name
                ),
                g.value.span,
            ),
        }
    }

    /// 第三階段：檢查函數本體。
    fn define_function(&mut self, id: usize, f: &FunctionDecl) -> TFunction {
        let old = self.enter(Context::Function(id));
        self.container = self.sigs[id].name.clone();
        for (p, ty) in f.params.iter().zip(self.sigs[id].params.clone()) {
            if !self.declared_in_current_scope(&p.name.name) {
                let l = self.declare_local(&p.name.name, ty);
                self.record_local(l, &p.name, SymKind::Param);
            } else {
                // 重複的參數名稱已回報錯誤；仍保留位置讓參數數量一致。
                self.frame.locals.push(Local {
                    name: p.name.name.clone(),
                    ty,
                });
                self.frame.defs.push(usize::MAX);
            }
        }
        let (body, flow) = self.stmts(&f.body);
        let ret = self.sigs[id].ret;
        if ret != Type::Void && flow != Flow::Returns {
            if self.frame.saw_return {
                self.err_help(
                    "E0219",
                    format!(
                        "not all code paths in function `{}` return a value of type `{ret}`",
                        f.name.name
                    ),
                    f.name.span,
                    "add a `return` at the end of the function, or give every `if` an `else` that returns",
                );
            } else {
                self.err(
                    "E0219",
                    format!(
                        "function `{}` declares return type `{ret}` but has no `return` statement",
                        f.name.name
                    ),
                    f.name.span,
                );
            }
        }
        let locals = self.leave(old);
        TFunction {
            name: self.sigs[id].name.clone(),
            params: self.sigs[id].params.clone(),
            ret,
            locals,
            body,
            line: f.name.span.line,
            external: None,
        }
    }

    /// `object.field` for a struct-typed `object`.
    fn field_of(&mut self, object: TExpr, member: &Ident) -> Option<TExpr> {
        let Type::Struct(sid) = object.ty else {
            self.err(
                "E0215",
                format!("a value of type `{}` has no fields", object.ty),
                member.span,
            );
            return None;
        };
        let Some(field) = self.structs[sid as usize]
            .fields
            .iter()
            .position(|(n, _)| *n == member.name)
        else {
            let names: Vec<&str> = self.structs[sid as usize]
                .fields
                .iter()
                .map(|(n, _)| n.as_str())
                .collect();
            self.err_help(
                "E0215",
                format!("struct `{}` has no field `{}`", object.ty, member.name),
                member.span,
                format!("its fields are: {}", backticked(&names)),
            );
            return None;
        };
        let ty = self.structs[sid as usize].fields[field].1;
        Some(TExpr {
            kind: TExprKind::Field {
                base: Box::new(object),
                field,
            },
            ty,
        })
    }

    /// Register the name of a struct (fields are resolved by [`Self::define_struct`]).
    fn declare_struct(&mut self, s: &StructDecl) {
        let key = self.key(&s.name.name);
        if self.struct_index.contains_key(&key)
            || RESERVED.contains(&s.name.name.as_str())
            || stdlib::LIBRARIES.contains(&s.name.name.as_str())
        {
            self.err(
                "E0213",
                format!(
                    "`{}` is already defined (or reserved) and cannot name a struct",
                    s.name.name
                ),
                s.name.span,
            );
            return;
        }
        let id = self.structs.len() as u32;
        self.structs.push(TStruct {
            name: self.shown_name(&s.name.name),
            fields: Vec::new(),
        });
        self.struct_index.insert(key, id);
        let d = self.add_def(
            &s.name.name,
            SymKind::Struct,
            Some(s.name.span),
            String::new(),
        );
        self.struct_defs.push(d);
    }

    fn define_struct(&mut self, s: &StructDecl) {
        let Some(&id) = self.struct_index.get(&self.key(&s.name.name)) else {
            return;
        };
        if !self.structs[id as usize].fields.is_empty() {
            return; // a duplicate declaration (already reported)
        }
        let mut fields = Vec::new();
        for f in &s.fields {
            if fields
                .iter()
                .any(|(n, _): &(String, Type)| *n == f.name.name)
            {
                self.err(
                    "E0208",
                    format!("field `{}` is declared more than once", f.name.name),
                    f.name.span,
                );
                continue;
            }
            if let Some(t) = self.resolve_type(&f.ty.name, f.ty.span) {
                fields.push((f.name.name.clone(), t));
            }
        }
        if fields.is_empty() {
            self.err(
                "E0238",
                format!("struct `{}` has no fields", s.name.name),
                s.name.span,
            );
        }
        let shown: Vec<String> = fields.iter().map(|(n, t)| format!("{t} {n}")).collect();
        let d = self.struct_defs[id as usize];
        self.index.defs[d].detail = format!("struct {} {{ {} }}", s.name.name, shown.join(", "));
        self.structs[id as usize].fields = fields;
    }

    /// Declare a C function (`extern`): a signature, no body. Returns its TFunction.
    fn declare_extern(&mut self, e: &ExternDecl) -> TFunction {
        let name = &e.name.name;
        if !name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            self.err_help(
                "E0235",
                format!("`{name}` is not a valid C symbol name"),
                e.name.span,
                "C symbols use ASCII letters, digits and `_`",
            );
        }
        if e.library.trim().is_empty() {
            self.err(
                "E0235",
                "the library of an `extern` function must not be empty",
                e.library_span,
            );
        }
        let decl = FunctionDecl {
            name: e.name.clone(),
            params: e.params.clone(),
            ret: e.ret.clone(),
            body: Vec::new(),
            span: e.name.span,
        };
        let id = self.sigs.len();
        self.declare_function(&decl);
        if self.sigs[id].ret == Type::Str {
            self.err_help(
                "E0236",
                format!("extern function `{name}` cannot return `string`"),
                e.ret.as_ref().map(|r| r.span).unwrap_or(e.name.span),
                "runX cannot know who owns a C string; return an `int` length or a `bool` instead",
            );
        }
        if let Some(d) = self.index.defs.get_mut(self.fn_defs[id]) {
            d.detail = format!("extern \"{}\" {}", e.library, d.detail);
        }
        TFunction {
            name: self.sigs[id].name.clone(),
            params: self.sigs[id].params.clone(),
            ret: self.sigs[id].ret,
            locals: Vec::new(),
            body: Vec::new(),
            line: e.name.span.line,
            external: Some(ExternSym {
                symbol: name.clone(),
                library: e.library.clone(),
                file: e.name.span.file,
            }),
        }
    }

    /// `--run <目標>`
    fn run_directive(&mut self, target: &Expr) -> Option<TStmt> {
        let old = self.enter(Context::Run);
        self.container = "--run".into();
        if let ExprKind::Var(name) = &target.kind
            && let Some(&id) = self.fn_index.get(name)
        {
            let d = self.fn_defs[id];
            self.add_ref(target.span, d);
        }
        let result = match &target.kind {
            ExprKind::Var(name) => match self.fn_index.get(name) {
                Some(&id) if self.sigs[id].params.is_empty() => Some(TStmt::Expr(TExpr {
                    kind: TExprKind::FnCall {
                        func: id,
                        args: Vec::new(),
                    },
                    ty: self.sigs[id].ret,
                })),
                Some(&id) => {
                    let n = self.sigs[id].params.len();
                    self.err_help(
                        "E0205",
                        format!(
                            "function `{name}` takes {} but 0 arguments were supplied",
                            count(n, "argument")
                        ),
                        target.span,
                        format!("pass the arguments: `--run {name}(…)`"),
                    );
                    None
                }
                None => {
                    self.err(
                        "E0221",
                        format!("cannot find function `{name}` in this program"),
                        target.span,
                    );
                    None
                }
            },
            ExprKind::FnCall { function, args } => {
                self.fn_call(function, args, target.span)
                    .map(|call| match call.kind {
                        TExprKind::Call {
                            builtin: Builtin::Shell,
                            mut args,
                        } => TStmt::RunShell(args.remove(0)),
                        _ => TStmt::Expr(call),
                    })
            }
            _ => unreachable!("the parser only accepts function targets in `--run`"),
        };
        self.leave(old);
        result
    }
}

/// `1 argument` / `2 arguments`
fn count(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// `1 argument was` / `2 arguments were`
fn supplied(n: usize) -> String {
    if n == 1 {
        "1 argument was".to_string()
    } else {
        format!("{n} arguments were")
    }
}

/// `` `a`, `b`, `c` ``
fn backticked(items: &[&str]) -> String {
    items
        .iter()
        .map(|s| format!("`{s}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 對整個程式做語意分析與型別檢查。
pub fn check(program: &Program) -> Result<TypedProgram, Vec<Diagnostic>> {
    check_with(program, CheckOptions::default())
}

/// Like [`check`], with options (e.g. line markers for debug information).
pub fn check_with(program: &Program, opts: CheckOptions) -> Result<TypedProgram, Vec<Diagnostic>> {
    check_indexed(program, opts).0
}

/// Like [`check_with`], also returning the symbol index (even when there are errors).
pub fn check_indexed(
    program: &Program,
    opts: CheckOptions,
) -> (Result<TypedProgram, Vec<Diagnostic>>, SymbolIndex) {
    let unit = Unit {
        name: String::new(),
        program: program.clone(),
        imports: HashMap::new(),
    };
    check_units(std::slice::from_ref(&unit), opts)
}

/// Check a program made of several files: `units[0]` is the file being compiled,
/// the others are modules it (or another module) imports. Each module has its own
/// namespace; `<module>.<function>(…)` and `<module>.<name>` reach into it.
pub fn check_units(
    units: &[Unit],
    opts: CheckOptions,
) -> (Result<TypedProgram, Vec<Diagnostic>>, SymbolIndex) {
    let program = &units[0].program;
    let mut c = Checker {
        opts,
        index: SymbolIndex::default(),
        fn_defs: Vec::new(),
        global_defs: HashMap::new(),
        lib_defs: HashMap::new(),
        container: String::new(),
        consts: HashMap::new(),
        unit: 0,
        unit_names: units.iter().map(|u| u.name.clone()).collect(),
        unit_imports: units.iter().map(|u| u.imports.clone()).collect(),
        unit_loaded: vec![Vec::new(); units.len()],
        structs: Vec::new(),
        struct_index: HashMap::new(),
        struct_defs: Vec::new(),
        loaded: Vec::new(),
        sigs: Vec::new(),
        fn_index: HashMap::new(),
        globals: Vec::new(),
        global_index: HashMap::new(),
        context: Context::Main,
        frame: Frame::default(),
        errors: Vec::new(),
        warnings: units
            .iter()
            .flat_map(|u| u.program.warnings.clone())
            .collect(),
    };
    for (ui, u) in units.iter().enumerate() {
        c.loaded = Vec::new();
        for init in &u.program.inits {
            let lib = &init.library;
            if init.path.is_some() {
                continue; // modules are resolved by the loader
            }
            if stdlib::LIBRARIES.contains(&lib.name.as_str()) {
                let d = c.lib_def(&lib.name, None);
                c.add_ref(lib.span, d);
            }
            if let Some(why) = stdlib::reserved_library(&lib.name) {
                c.err_help(
                    "E0229",
                    format!("library `{}` is {why}", lib.name),
                    lib.span,
                    format!("available libraries: {}", backticked(stdlib::LIBRARIES)),
                );
            } else if !stdlib::LIBRARIES.contains(&lib.name.as_str()) {
                let avail = backticked(stdlib::LIBRARIES);
                c.err_help(
                    "E0201",
                    format!("unknown library `{}`", lib.name),
                    lib.span,
                    format!("available libraries: {avail}; a module file is written `--init using \"{}.rux\"`", lib.name),
                );
            } else if c.is_loaded(&lib.name) {
                c.err(
                    "E0202",
                    format!("library `{}` is loaded more than once", lib.name),
                    lib.span,
                );
            } else {
                c.loaded.push(lib.name.clone());
            }
        }
        c.unit_loaded[ui] = std::mem::take(&mut c.loaded);
    }

    // Struct types first (function signatures use them): names, then fields.
    for (ui, u) in units.iter().enumerate() {
        c.unit = ui;
        c.loaded = c.unit_loaded[ui].clone();
        for s in &u.program.structs {
            c.declare_struct(s);
        }
    }
    crate::types::set_struct_names(c.structs.iter().map(|s| s.name.clone()).collect());
    for (ui, u) in units.iter().enumerate() {
        c.unit = ui;
        c.loaded = c.unit_loaded[ui].clone();
        for s in &u.program.structs {
            c.define_struct(s);
        }
    }
    // Functions of every unit (forward references and calls between modules).
    let mut decls: Vec<(usize, &FunctionDecl)> = Vec::new();
    for (ui, u) in units.iter().enumerate() {
        c.unit = ui;
        c.loaded = c.unit_loaded[ui].clone();
        for f in &u.program.functions {
            c.declare_function(f);
            decls.push((ui, f));
        }
    }
    // Globals: imported modules first (the last loaded first), so a global's
    // initial value can use `<module>.<constant>`.
    for ui in (0..units.len()).rev() {
        c.unit = ui;
        c.loaded = c.unit_loaded[ui].clone();
        for g in &units[ui].program.globals {
            c.declare_global(g);
        }
    }
    // C functions: declared after every runX function, so they come last.
    let mut externs: Vec<TFunction> = Vec::new();
    for (ui, u) in units.iter().enumerate() {
        c.unit = ui;
        c.loaded = c.unit_loaded[ui].clone();
        for e in &u.program.externs {
            externs.push(c.declare_extern(e));
        }
    }
    let mut functions: Vec<TFunction> = decls
        .iter()
        .enumerate()
        .map(|(id, (ui, f))| {
            c.unit = *ui;
            c.loaded = c.unit_loaded[*ui].clone();
            c.define_function(id, f)
        })
        .collect();
    functions.extend(externs);

    // The entry point (`--main` locals) has its own frame.
    c.unit = 0;
    c.loaded = c.unit_loaded[0].clone();
    c.context = Context::Main;
    c.frame = Frame {
        scopes: vec![HashMap::new()],
        ..Frame::default()
    };
    let mut body = Vec::new();
    for item in &program.entry {
        match item {
            // `run_directive` saves and restores the `--main` frame itself.
            EntryItem::Run(r) => {
                let t = c.run_directive(&r.target);
                if c.opts.lines && t.is_some() {
                    body.push(TStmt::Line {
                        line: r.span.line,
                        col: r.span.col,
                        file: r.span.file,
                    });
                }
                body.extend(t);
            }
            EntryItem::Main(_) => {
                c.context = Context::Main;
                c.container = "--main".into();
                let (stmts, _) = c.stmts(&program.body);
                body.extend(stmts);
            }
        }
    }

    let index = std::mem::take(&mut c.index);
    let result = if c.errors.is_empty() {
        Ok(TypedProgram {
            structs: std::mem::take(&mut c.structs),
            functions,
            globals: c.globals,
            locals: c.frame.locals,
            body,
            warnings: c.warnings,
        })
    } else {
        Err(c.errors)
    };
    (result, index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lexer::lex, parser::parse};

    fn check_src(src: &str) -> Result<TypedProgram, Vec<Diagnostic>> {
        check(&parse(lex(src).unwrap()).unwrap())
    }

    fn first_error(src: &str) -> (&'static str, u32, u32) {
        let e = check_src(src).unwrap_err();
        (e[0].code, e[0].span.line, e[0].span.col)
    }

    #[test]
    fn hello_world_checks() {
        let p = check_src(
            "--init using string\n--init using io\n--run\nstring m = \"hi\"\nio.print(m)\n--end",
        )
        .unwrap();
        assert_eq!(
            p.locals,
            vec![Local {
                name: "m".into(),
                ty: Type::Str
            }]
        );
        assert_eq!(p.body.len(), 2);
    }

    #[test]
    fn arithmetic_is_int() {
        let p = check_src("--init using io\n--run\nint a = 1 + 2 * -3\nio.print(a / 2)\n--end")
            .unwrap();
        assert!(matches!(&p.body[0], TStmt::Let { value, .. } if value.ty == Type::Int));
    }

    #[test]
    fn library_errors() {
        assert_eq!(
            first_error("--init using net\n--run\n--end"),
            ("E0201", 1, 14)
        );
        assert_eq!(
            first_error("--init using io\n--init using io\n--run\n--end"),
            ("E0202", 2, 14)
        );
        assert_eq!(first_error("--run\n  io.print(1)\n--end"), ("E0203", 2, 3));
        // reserved for the future native UI runtime
        assert_eq!(
            first_error("--init using ui\n--run\n--end"),
            ("E0229", 1, 14)
        );
        assert_eq!(
            first_error("--init using io\n--run\nui.window(\"x\")\n--end"),
            ("E0229", 3, 1)
        );
        assert_eq!(
            first_error("--init using io\n--run\nio.show(1)\n--end"),
            ("E0204", 3, 4)
        );
        assert_eq!(
            first_error("--init using io\n--run\nio.print(1, 2)\n--end"),
            ("E0205", 3, 1)
        );
        assert_eq!(
            first_error("--run\nstring s = \"x\"\n--end"),
            ("E0203", 2, 1)
        );
    }

    #[test]
    fn type_errors() {
        assert_eq!(first_error("--run\nint a = \"x\"\n--end"), ("E0206", 2, 9));
        assert_eq!(
            first_error("--init using string\n--run\nstring s = 1 + 2\n--end"),
            ("E0206", 3, 12)
        );
        assert_eq!(
            first_error("--init using string\n--run\nint a = 1\nstring s = \"x\"\na = s\n--end"),
            ("E0206", 5, 5)
        );
        assert_eq!(
            first_error("--init using string\n--run\nint n = string.len(5)\n--end"),
            ("E0206", 3, 20)
        );
        assert_eq!(
            first_error("--init using string\n--run\nstring a = \"x\"\nint b = 1 + a\n--end"),
            ("E0211", 4, 9)
        );
        assert_eq!(first_error("--run\nint a = -\"x\"\n--end"), ("E0211", 2, 9));
        assert_eq!(first_error("--run\nfloat a = 1\n--end"), ("E0209", 2, 1));
        assert_eq!(
            first_error("--init using io\n--run\nint a = io.print(1)\n--end"),
            ("E0210", 3, 9)
        );
        assert_eq!(first_error("--run\n1 + 2\n--end"), ("E0212", 2, 1));
    }

    #[test]
    fn variable_errors() {
        assert_eq!(first_error("--run\nint a = b\n--end"), ("E0207", 2, 9));
        assert_eq!(first_error("--run\nint a = a\n--end"), ("E0207", 2, 9));
        assert_eq!(
            first_error("--run\nint a = 1\nint a = 2\n--end"),
            ("E0208", 3, 5)
        );
        assert_eq!(first_error("--run\nx = 2\n--end"), ("E0207", 2, 1));
    }

    #[test]
    fn collects_multiple_errors() {
        let e = check_src("--run\nint a = x\nint b = y\n--end").unwrap_err();
        assert_eq!(e.len(), 2);
    }

    // ───────────── v0.0.2：函數 ─────────────

    fn ok(src: &str) -> TypedProgram {
        check_src(src).unwrap_or_else(|e| panic!("{e:?}"))
    }

    #[test]
    fn functions_with_params_and_returns() {
        let p = ok("--init using io\n--init using string\n\
            add(int a, int b) -> int {\n  return a + b\n}\n\
            greet(string who) -> string {\n  return who\n}\n\
            hello {\n  io.print(greet(\"x\"))\n}\n\
            --main\n  io.print(add(1, 2))\n--end\n--run hello\n");
        assert_eq!(p.functions.len(), 3);
        assert_eq!(p.functions[0].params, vec![Type::Int, Type::Int]);
        assert_eq!(p.functions[0].ret, Type::Int);
        assert_eq!(p.functions[1].ret, Type::Str);
        assert_eq!(p.functions[2].ret, Type::Void);
        assert_eq!(p.body.len(), 2);
        assert!(matches!(
            &p.body[1],
            TStmt::Expr(TExpr {
                kind: TExprKind::FnCall { func: 2, .. },
                ..
            })
        ));
    }

    #[test]
    fn forward_reference_and_recursion() {
        ok("calculate(int x) -> int {\n  return multiply(x, 2)\n}\n\
            multiply(int a, int b) -> int {\n  return a * b\n}\n\
            forever(int n) -> int {\n  return forever(n + 1)\n}\n\
            --run calculate(1)\n");
    }

    #[test]
    fn scopes_are_isolated() {
        // 函數看不到 --main 的變數
        assert_eq!(
            first_error("f {\n  int y = x\n}\n--main\n  int x = 1\n  f()\n--end\n"),
            ("E0207", 2, 11)
        );
        // --main 看不到函數的區域變數與參數
        assert_eq!(
            first_error("f(int a) {\n  int b = a\n}\n--main\n  f(1)\n  int c = b\n--end\n"),
            ("E0207", 6, 11)
        );
        // 不同函數可以使用同名的區域變數
        ok(
            "f(int a) -> int {\n  int t = a\n  return t\n}\ng(int a) -> int {\n  int t = a * 2\n  return t\n}\n--run g(f(1))\n",
        );
        // --run 的參數看不到 --main 的變數
        assert_eq!(
            first_error("f(int a) {\n}\n--main\n  int x = 1\n--end\n--run f(x)\n"),
            ("E0207", 6, 9)
        );
    }

    #[test]
    fn call_errors() {
        let add = "add(int a, int b) -> int {\n  return a + b\n}\n";
        assert_eq!(
            first_error(&format!("{add}--run add(1)\n")),
            ("E0205", 4, 7)
        );
        assert_eq!(first_error(&format!("{add}--run add\n")), ("E0205", 4, 7));
        assert_eq!(
            first_error(&format!("{add}--run add(1, \"x\")\n")),
            ("E0206", 4, 14)
        );
        assert_eq!(first_error("--run nope\n"), ("E0221", 1, 7));
        assert_eq!(first_error("--main\n  nope(1)\n--end\n"), ("E0221", 2, 3));
        // 沒有括號就不是呼叫
        let e = check_src("f -> int {\n  return 1\n}\n--main\n  int a = f\n--end\n").unwrap_err();
        assert_eq!(e[0].code, "E0207");
        assert!(
            e[0].help.as_deref().is_some_and(|h| h.contains("f()")),
            "{:?}",
            e[0].help
        );
    }

    #[test]
    fn return_errors() {
        assert_eq!(
            first_error("f -> int {\n  return \"x\"\n}\n--run f\n"),
            ("E0218", 2, 10)
        );
        assert_eq!(
            first_error("f {\n  return 1\n}\n--run f\n"),
            ("E0216", 2, 10)
        );
        assert_eq!(
            first_error("f -> int {\n  return\n}\n--run f\n"),
            ("E0217", 2, 3)
        );
        assert_eq!(first_error("f -> int {\n}\n--run f\n"), ("E0219", 1, 1));
        assert_eq!(first_error("--main\n  return\n--end\n"), ("E0220", 2, 3));
        // 回傳值為 void 的函數不能當值
        assert_eq!(
            first_error("f {\n}\n--main\n  int a = f()\n--end\n"),
            ("E0210", 4, 11)
        );
    }

    #[test]
    fn declaration_errors() {
        assert_eq!(first_error("f {\n}\nf {\n}\n--run f\n"), ("E0213", 3, 1));
        assert_eq!(first_error("shell {\n}\n--run shell\n"), ("E0214", 1, 1));
        assert_eq!(first_error("io {\n}\n--run io\n"), ("E0214", 1, 1));
        assert_eq!(
            first_error("f(int a, int a) {\n}\n--run f(1, 2)\n"),
            ("E0208", 1, 14)
        );
        assert_eq!(
            first_error("f(float a) {\n}\n--run f(1)\n"),
            ("E0209", 1, 3)
        );
        assert_eq!(
            first_error("f(string s) {\n}\n--run f(\"x\")\n"),
            ("E0203", 1, 3)
        );
    }

    #[test]
    fn unreachable_code_warns() {
        let p = ok("--init using io\nf -> int {\n  return 1\n  io.print(2)\n}\n--run f\n");
        assert_eq!(p.warnings.len(), 1);
        assert_eq!((p.warnings[0].code, p.warnings[0].span.line), ("W0002", 4));
        assert!(p.functions[0].body.len() == 1);
    }

    #[test]
    fn shell_run_and_call() {
        let p = ok(
            "--init using shell\n--run shell(\"echo 5\")\n--main\n  int code = shell(\"exit 3\")\n--end\n",
        );
        assert!(matches!(
            &p.body[0],
            TStmt::RunShell(TExpr { ty: Type::Str, .. })
        ));
        assert!(matches!(
            &p.body[1],
            TStmt::Let {
                value: TExpr {
                    kind: TExprKind::Call {
                        builtin: Builtin::Shell,
                        ..
                    },
                    ..
                },
                ..
            }
        ));
        assert_eq!(first_error("--run shell(\"echo\")\n"), ("E0203", 1, 7));
        assert_eq!(
            first_error("--init using shell\n--run shell(5)\n"),
            ("E0206", 2, 13)
        );
    }

    // ───────────── v0.0.3 ─────────────

    fn main_src(src: &str) -> String {
        format!("--init using io\n--init using string\n--main\n{src}\n--end\n")
    }

    fn main_error(src: &str) -> Diagnostic {
        check_src(&main_src(src)).unwrap_err().remove(0)
    }

    #[test]
    fn bool_and_comparisons() {
        let p = ok(&main_src(
            "bool a = true\nbool b = !a || 1 < 2 && 3 >= 3\nbool c = \"x\" == \"y\"\nbool d = a != b\nio.print(a)",
        ));
        assert!(
            p.body
                .iter()
                .take(4)
                .all(|s| matches!(s, TStmt::Let { value, .. } if value.ty == Type::Bool))
        );
        // no implicit int <-> bool
        let e = main_error("bool a = 1");
        assert_eq!(e.code, "E0206");
        assert!(e.help.unwrap().contains("x != 0"));
        assert_eq!(main_error("int a = true").code, "E0206");
        let e = main_error("bool a = !1");
        assert_eq!(e.code, "E0211");
        assert!(e.help.unwrap().contains("x != 0"));
        assert_eq!(main_error("bool a = 1 && true").code, "E0211");
        // ordering is int-only; equality needs the same type
        let e = main_error("bool a = \"a\" < \"b\"");
        assert_eq!(e.code, "E0211");
        assert!(e.help.unwrap().contains("=="));
        assert_eq!(main_error("bool a = true > false").code, "E0211");
        assert_eq!(main_error("bool a = 1 == true").code, "E0206");
        assert_eq!(main_error("int a = 5 % true").code, "E0211");
    }

    #[test]
    fn conditions_must_be_bool() {
        let e = main_error("int x = 1\nif x {\n}");
        assert_eq!((e.code, e.span.line, e.span.col), ("E0222", 5, 4));
        assert!(e.help.unwrap().contains("x != 0"));
        assert_eq!(main_error("while \"s\" {\n}").code, "E0222");
        let e = main_error("for i in true..3 {\n}");
        assert_eq!(e.code, "E0224");
        assert_eq!(main_error("for i in 0..\"x\" {\n}").code, "E0224");
    }

    #[test]
    fn reassignment_and_compound_assignment() {
        let p = ok(&main_src(
            "int x = 10\nx = 20\nx += 5\nx -= 2\nx *= 3\nx /= 2\nx %= 5",
        ));
        assert!(
            matches!(&p.body[2], TStmt::Assign { place: Place::Local(0), value }
            if matches!(value.kind, TExprKind::Binary { op: BinOp::Add, .. }))
        );
        assert_eq!(main_error("string s = \"a\"\ns += \"b\"").code, "E0211");
        assert_eq!(main_error("bool b = true\nb += 1").code, "E0211");
        assert_eq!(main_error("int x = 1\nx = false").code, "E0206");
        assert_eq!(main_error("y += 1").code, "E0207");
    }

    #[test]
    fn block_scopes() {
        // a block sees and can modify outer variables
        ok(&main_src(
            "int x = 1\nif true {\n  x = 2\n  int y = x\n}\nwhile x < 5 {\n  x += 1\n}",
        ));
        // block variables end with the block
        let e = main_error("if true {\n  int y = 1\n}\nio.print(y)");
        assert_eq!((e.code, e.span.line), ("E0207", 7));
        let e = main_error("for i in 0..3 {\n}\nio.print(i)");
        assert_eq!(e.code, "E0207");
        // an inner block may shadow, the same block may not redeclare
        ok(&main_src(
            "int x = 1\nif true {\n  string x = \"s\"\n  io.print(x)\n}\nio.print(x)",
        ));
        assert_eq!(
            main_error("if true {\n  int y = 1\n  int y = 2\n}").code,
            "E0208"
        );
        // sibling blocks can reuse a name
        ok(&main_src(
            "if true {\n  int t = 1\n} else {\n  int t = 2\n}",
        ));
    }

    #[test]
    fn loop_variable_is_read_only() {
        let e = main_error("for i in 0..3 {\n  i = 5\n}");
        assert_eq!(e.code, "E0225");
        assert!(e.help.unwrap().contains("int j = i"));
        assert_eq!(main_error("for i in 0..3 {\n  i += 1\n}").code, "E0225");
        // the bounds cannot see the loop variable
        assert_eq!(main_error("for i in 0..i {\n}").code, "E0207");
    }

    #[test]
    fn break_and_continue_need_a_loop() {
        let e = main_error("break");
        assert_eq!((e.code, e.span.line), ("E0223", 4));
        assert!(e.help.unwrap().contains("while"));
        assert_eq!(main_error("if true {\n  continue\n}").code, "E0223");
        // a loop in the caller does not count
        assert_eq!(
            first_error("f {\n  break\n}\n--main\nwhile true {\n  f()\n}\n--end\n").0,
            "E0223"
        );
        ok(&main_src(
            "while true {\n  if true {\n    break\n  }\n  continue\n}",
        ));
    }

    #[test]
    fn return_paths() {
        // every branch returns
        ok(
            "--init using io\nsign(int n) -> int {\n  if n > 0 {\n    return 1\n  } else if n < 0 {\n    return -1\n  } else {\n    return 0\n  }\n}\n--run sign(1)\n",
        );
        ok(
            "fact(int n) -> int {\n  if n <= 1 {\n    return 1\n  }\n  return n * fact(n - 1)\n}\n--run fact(5)\n",
        );
        // a missing else
        let e = check_src("f(int n) -> int {\n  if n > 0 {\n    return 1\n  }\n}\n--run f(1)\n")
            .unwrap_err();
        assert_eq!((e[0].code, e[0].span.line), ("E0219", 1));
        assert!(
            e[0].message.contains("not all code paths"),
            "{}",
            e[0].message
        );
        assert!(e[0].help.as_deref().unwrap().contains("else"));
        // a loop may run zero times
        let e =
            check_src("f -> int {\n  while true {\n    return 1\n  }\n}\n--run f\n").unwrap_err();
        assert_eq!(e[0].code, "E0219");
        // void functions can return early from a branch
        ok(
            "--init using io\nf(int n) {\n  if n > 0 {\n    return\n  }\n  io.print(n)\n}\n--run f(1)\n",
        );
    }

    #[test]
    fn unreachable_code_after_jumps() {
        let p = ok(
            "--init using io\nf(int n) -> int {\n  if n > 0 {\n    return 1\n  } else {\n    return 2\n  }\n  io.print(3)\n}\n--run f(1)\n",
        );
        assert_eq!((p.warnings[0].code, p.warnings[0].span.line), ("W0002", 8));
        let p = ok(&main_src("while true {\n  break\n  io.print(1)\n}"));
        assert_eq!(p.warnings.len(), 1);
        assert!(p.warnings[0].message.contains("`break`"));
        let p = ok(&main_src("for i in 0..3 {\n  continue\n  io.print(i)\n}"));
        assert!(p.warnings[0].message.contains("`continue`"));
    }

    #[test]
    fn globals() {
        let p = ok(
            "--init using io\n--init using string\nint counter = 0\nint limit = 60 * 60 + counter\n\
            bool on = !false\nstring name = \"runX\"\nbump {\n  counter += 1\n}\n\
            --run bump\n--main\n  io.print(counter)\n  io.print(limit % 7)\n  int counter = 5\n  io.print(counter)\n--end\n",
        );
        assert_eq!(
            p.globals.iter().map(|g| g.init.clone()).collect::<Vec<_>>(),
            vec![
                Const::Int(0),
                Const::Int(3600),
                Const::Bool(true),
                Const::Str("runX".into())
            ]
        );
        assert!(matches!(
            &p.functions[0].body[0],
            TStmt::Assign {
                place: Place::Global(0),
                ..
            }
        ));
        // the local `counter` shadows the global in --main
        assert!(matches!(&p.body[3], TStmt::Let { local: 0, .. }));
        // initializers must be compile-time constants: no calls, no shell
        let e = check_src("f -> int {\n  return 1\n}\nint x = f()\n--run f\n").unwrap_err();
        assert_eq!((e[0].code, e[0].span.line), ("E0226", 4));
        assert!(e[0].help.as_deref().unwrap().contains("run time"));
        assert_eq!(
            first_error("--init using shell\nint x = shell(\"echo\")\n--main\n--end\n").0,
            "E0226"
        );
        assert_eq!(
            first_error("int x = 1 / 0\n--main\n--end\n"),
            ("E0227", 1, 9)
        );
        assert_eq!(
            first_error("int x = 1\nint x = 2\n--main\n--end\n"),
            ("E0228", 2, 5)
        );
        assert_eq!(
            first_error("int x = 1\nbool y = x\n--main\n--end\n").0,
            "E0206"
        );
        // only earlier globals are visible in an initializer
        assert_eq!(
            first_error("int a = b\nint b = 1\n--main\n--end\n"),
            ("E0207", 1, 9)
        );
    }

    #[test]
    fn const_eval_matches_machine_semantics() {
        let e = |src: &str| {
            let p = ok(&format!("int v = {src}\n--main\n--end\n"));
            p.globals[0].init.clone()
        };
        assert_eq!(e("-7 / 2"), Const::Int(-3));
        assert_eq!(e("-7 % 2"), Const::Int(-1));
        assert_eq!(e("7 % -2"), Const::Int(1));
        assert_eq!(e("(-9223372036854775807 - 1) / -1"), Const::Int(i64::MIN));
        assert_eq!(e("(-9223372036854775807 - 1) % -1"), Const::Int(0));
        assert_eq!(e("9223372036854775807 + 1"), Const::Int(i64::MIN));
        assert_eq!(first_error("int v = 5 % 0\n--main\n--end\n").0, "E0227");
    }

    #[test]
    fn main_function_is_not_special() {
        // 名為 main 的函數不會自動執行
        let p = ok("--init using io\nmain {\n  io.print(1)\n}\n--main\n--end\n");
        assert!(p.body.is_empty());
    }
}
