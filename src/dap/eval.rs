//! Watch and Debug Console expressions: a runX expression evaluated against the
//! variables of a stopped frame.
//!
//! The expression is parsed by the real runX lexer and parser. Variables, literals,
//! unary and binary operators and `string.len(s)` are evaluated with exactly the
//! program's semantics (wrapping `+ - *`, truncating `/`, `%` with the dividend's
//! sign, content equality for strings). Function calls and `shell` are refused: the
//! debugger never runs program code as a side effect of looking at it.

use crate::ast::{BinOp, Expr, ExprKind, Stmt};

/// A runX value read from the debuggee.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Val {
    Int(i64),
    Bool(bool),
    Str(String),
    /// An array: element type name and the elements that were read.
    Array(&'static str, Vec<Val>),
    /// A struct: type name and fields.
    Struct(String, Vec<(String, Val)>),
}

impl Val {
    pub fn type_name(&self) -> &str {
        match self {
            Val::Struct(n, _) => n,
            Val::Int(_) => "int",
            Val::Bool(_) => "bool",
            Val::Str(_) => "string",
            Val::Array(t, _) => t,
        }
    }

    /// How the debugger shows the value (strings quoted and escaped).
    pub fn display(&self) -> String {
        match self {
            Val::Int(v) => v.to_string(),
            Val::Bool(v) => v.to_string(),
            Val::Str(s) => quote(s),
            Val::Struct(name, fields) => {
                let f: Vec<String> = fields
                    .iter()
                    .map(|(n, v)| format!("{n}: {}", v.display()))
                    .collect();
                format!("{name} {{ {} }}", f.join(", "))
            }
            Val::Array(_, items) => {
                let shown: Vec<String> = items.iter().take(100).map(|v| v.display()).collect();
                let more = if items.len() > 100 { ", …" } else { "" };
                format!("[{}{more}] (len {})", shown.join(", "), items.len())
            }
        }
    }
}

/// A string as a runX literal: `"a\nb"`.
pub fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Parse `text` as one runX expression.
pub fn parse_expr(text: &str) -> Result<Expr, String> {
    if text.contains('\n') {
        return Err("an expression must be on one line".into());
    }
    let src = format!("--main\n{text}\n--end\n");
    let tokens = crate::lexer::lex(&src).map_err(|d| d[0].message.clone())?;
    let program = crate::parser::parse(tokens).map_err(|d| d[0].message.clone())?;
    match program.body.as_slice() {
        [Stmt::Expr(e)] => Ok(e.clone()),
        _ => Err("expected an expression".into()),
    }
}

/// Evaluate `text`; `lookup` resolves variable names (locals first, then globals).
pub fn eval(text: &str, lookup: &dyn Fn(&str) -> Option<Val>) -> Result<Val, String> {
    let e = parse_expr(text.trim())?;
    eval_expr(&e, lookup)
}

fn int(v: Val, what: &str) -> Result<i64, String> {
    match v {
        Val::Int(i) => Ok(i),
        other => Err(format!("{what} needs `int`, found `{}`", other.type_name())),
    }
}

fn boolean(v: Val, what: &str) -> Result<bool, String> {
    match v {
        Val::Bool(b) => Ok(b),
        other => Err(format!(
            "{what} needs `bool`, found `{}`",
            other.type_name()
        )),
    }
}

pub fn eval_expr(e: &Expr, lookup: &dyn Fn(&str) -> Option<Val>) -> Result<Val, String> {
    Ok(match &e.kind {
        ExprKind::Int(v) => Val::Int(*v),
        ExprKind::Bool(v) => Val::Bool(*v),
        ExprKind::Str(s) => Val::Str(s.clone()),
        ExprKind::Field { base, field } => match eval_expr(base, lookup)? {
            Val::Struct(name, fields) => fields
                .into_iter()
                .find(|(n, _)| *n == field.name)
                .map(|(_, v)| v)
                .ok_or_else(|| format!("struct `{name}` has no field `{}`", field.name))?,
            other => {
                return Err(format!(
                    "a value of type `{}` has no fields",
                    other.type_name()
                ));
            }
        },
        ExprKind::ArrayLit(_) => {
            return Err("array literals are not evaluated in the debugger".into());
        }
        ExprKind::Index { base, index } => {
            let i = int(eval_expr(index, lookup)?, "an index")?;
            match eval_expr(base, lookup)? {
                Val::Array(_, items) => items
                    .get(usize::try_from(i).map_err(|_| format!("index {i} is out of bounds"))?)
                    .cloned()
                    .ok_or_else(|| format!("index {i} is out of bounds (len {})", items.len()))?,
                other => {
                    return Err(format!(
                        "cannot index a value of type `{}`",
                        other.type_name()
                    ));
                }
            }
        }
        ExprKind::Member { base, member }
            if matches!(lookup(&base.name), Some(Val::Struct(..))) =>
        {
            let Some(Val::Struct(name, fields)) = lookup(&base.name) else {
                unreachable!()
            };
            fields
                .into_iter()
                .find(|(n, _)| *n == member.name)
                .map(|(_, v)| v)
                .ok_or_else(|| format!("struct `{name}` has no field `{}`", member.name))?
        }
        ExprKind::Member { base, member } => {
            let name = format!("{}.{}", base.name, member.name);
            lookup(&name).ok_or_else(|| format!("cannot find `{name}` in this program"))?
        }
        ExprKind::Var(name) => {
            lookup(name).ok_or_else(|| format!("cannot find variable `{name}` in this frame"))?
        }
        ExprKind::Neg(x) => Val::Int(int(eval_expr(x, lookup)?, "`-`")?.wrapping_neg()),
        ExprKind::Not(x) => Val::Bool(!boolean(eval_expr(x, lookup)?, "`!`")?),
        ExprKind::Binary { op, lhs, rhs } => {
            let sym = op.symbol();
            match op {
                BinOp::And => {
                    let l = boolean(eval_expr(lhs, lookup)?, "`&&`")?;
                    Val::Bool(l && boolean(eval_expr(rhs, lookup)?, "`&&`")?)
                }
                BinOp::Or => {
                    let l = boolean(eval_expr(lhs, lookup)?, "`||`")?;
                    Val::Bool(l || boolean(eval_expr(rhs, lookup)?, "`||`")?)
                }
                BinOp::Eq | BinOp::Ne => {
                    let (l, r) = (eval_expr(lhs, lookup)?, eval_expr(rhs, lookup)?);
                    if l.type_name() != r.type_name() {
                        return Err(format!(
                            "cannot compare `{}` with `{}`",
                            l.type_name(),
                            r.type_name()
                        ));
                    }
                    Val::Bool((l == r) == (*op == BinOp::Eq))
                }
                _ => {
                    let what = format!("`{sym}`");
                    let l = int(eval_expr(lhs, lookup)?, &what)?;
                    let r = int(eval_expr(rhs, lookup)?, &what)?;
                    match op {
                        BinOp::Add => Val::Int(l.wrapping_add(r)),
                        BinOp::Sub => Val::Int(l.wrapping_sub(r)),
                        BinOp::Mul => Val::Int(l.wrapping_mul(r)),
                        BinOp::Div if r == 0 => return Err("division by zero".into()),
                        BinOp::Rem if r == 0 => return Err("remainder by zero".into()),
                        BinOp::Div => Val::Int(l.wrapping_div(r)),
                        BinOp::Rem => Val::Int(l.wrapping_rem(r)),
                        BinOp::Lt => Val::Bool(l < r),
                        BinOp::Le => Val::Bool(l <= r),
                        BinOp::Gt => Val::Bool(l > r),
                        BinOp::Ge => Val::Bool(l >= r),
                        _ => unreachable!(),
                    }
                }
            }
        }
        ExprKind::Call {
            library,
            function,
            args,
        } if library.name == "string" && function.name == "len" && args.len() == 1 => {
            match eval_expr(&args[0], lookup)? {
                Val::Str(s) => Val::Int(s.len() as i64),
                other => {
                    return Err(format!(
                        "`string.len` needs `string`, found `{}`",
                        other.type_name()
                    ));
                }
            }
        }
        ExprKind::Call { .. } | ExprKind::FnCall { .. } => {
            return Err(
                "function calls are not evaluated in the debugger (they could have side effects)"
                    .into(),
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(name: &str) -> Option<Val> {
        match name {
            "n" => Some(Val::Int(5)),
            "big" => Some(Val::Int(i64::MAX)),
            "s" => Some(Val::Str("héllo".into())),
            "ok" => Some(Val::Bool(true)),
            _ => None,
        }
    }

    #[test]
    fn evaluates_like_the_program() {
        assert_eq!(eval("n * 2 + 1", &vars).unwrap(), Val::Int(11));
        assert_eq!(eval("big + 1", &vars).unwrap(), Val::Int(i64::MIN));
        assert_eq!(eval("-7 % 3", &vars).unwrap(), Val::Int(-1));
        assert_eq!(eval("n > 3 && ok", &vars).unwrap(), Val::Bool(true));
        assert_eq!(eval("string.len(s)", &vars).unwrap(), Val::Int(6));
        assert_eq!(eval("s == \"héllo\"", &vars).unwrap(), Val::Bool(true));
        assert_eq!(eval("s", &vars).unwrap().display(), "\"héllo\"");
    }

    #[test]
    fn errors() {
        assert!(eval("x", &vars).unwrap_err().contains("`x`"));
        assert!(
            eval("n / 0", &vars)
                .unwrap_err()
                .contains("division by zero")
        );
        assert!(eval("fib(3)", &vars).unwrap_err().contains("not evaluated"));
        assert!(
            eval("shell(\"rm -rf /\")", &vars)
                .unwrap_err()
                .contains("not evaluated")
        );
        assert!(eval("n == ok", &vars).unwrap_err().contains("compare"));
        assert!(eval("n +", &vars).is_err());
    }
}
