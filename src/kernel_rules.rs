//! Rules the C backend shares between its emitter, its module linker and its
//! checks: which names a function owns, and what can be computed while compiling.

use std::collections::HashSet;
use std::ops::Range;

use crate::ast::{Expr, Operator, Statement, StatementNode};

/// Names that belong to the function itself even when a global has the same name:
/// `name: type = ...`, loop variables, caught errors and pattern bindings.
///
/// A plain `name = ...` is not listed. In kernel code it writes the global.
pub fn own_names(body: &[Statement]) -> HashSet<String> {
    let mut own = HashSet::new();
    let mut global = HashSet::new();
    collect(body, &mut own, &mut global);
    &own - &global
}

fn collect(body: &[Statement], own: &mut HashSet<String>, global: &mut HashSet<String>) {
    for stmt in body {
        match &stmt.node {
            StatementNode::Global(names) => global.extend(names.iter().cloned()),
            StatementNode::Assignment { names, types, .. } => {
                for (name, ty) in names.iter().zip(types) {
                    if ty.is_some() {
                        own.insert(name.clone());
                    }
                }
            }
            StatementNode::ForBlock { loop_variable, .. } => {
                own.insert(loop_variable.clone());
            }
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    own.extend(crate::resolver::pattern_bindings(&arm.pattern));
                }
            }
            StatementNode::TryCatch { catches, .. } => {
                own.extend(catches.iter().map(|c| c.name.clone()));
            }
            _ => {}
        }
        for nested in nested_bodies(stmt) {
            collect(nested, own, global);
        }
    }
}

fn nested_bodies(stmt: &Statement) -> Vec<&[Statement]> {
    match &stmt.node {
        StatementNode::IfBlock { body, else_body, .. } => {
            let mut out = vec![body.as_slice()];
            out.extend(else_body.as_deref());
            out
        }
        StatementNode::WhileBlock { body, .. }
        | StatementNode::ForBlock { body, .. }
        | StatementNode::Unsafe { body } => vec![body],
        StatementNode::Match { arms, .. } => arms.iter().map(|a| a.body.as_slice()).collect(),
        StatementNode::TryCatch { try_body, catches, finally_body } => {
            let mut out = vec![try_body.as_slice()];
            out.extend(catches.iter().map(|c| c.body.as_slice()));
            out.extend(finally_body.as_deref());
            out
        }
        _ => Vec::new(),
    }
}

/// Where `name` is used above the line that makes it a local, if anywhere.
///
/// A name means one thing in the whole function, so such a line would quietly
/// read or write the empty local instead of the global it seems to mean.
pub fn used_before_local(body: &[Statement], name: &str) -> Option<Range<usize>> {
    match scan(body, name) {
        Seen::Used(span) => Some(span),
        _ => None,
    }
}

enum Seen {
    Nothing,
    Declared,
    Used(Range<usize>),
}

fn scan(body: &[Statement], name: &str) -> Seen {
    for stmt in body {
        let mut used = false;
        crate::resolver::walk_statement_exprs(stmt, &mut |e| {
            let mut names = Vec::new();
            crate::resolver::collect_expr_names(e, &mut names);
            used |= names.iter().any(|n| n == name);
        });
        let mut declared = false;
        match &stmt.node {
            StatementNode::Assignment { names, types, .. } => {
                for (n, ty) in names.iter().zip(types) {
                    if n == name {
                        declared |= ty.is_some();
                        used |= ty.is_none();
                    }
                }
            }
            StatementNode::ForBlock { loop_variable, .. } => declared = loop_variable == name,
            StatementNode::Match { arms, .. } => {
                declared = arms
                    .iter()
                    .any(|a| crate::resolver::pattern_bindings(&a.pattern).iter().any(|n| n == name));
            }
            _ => {}
        }
        if used {
            return Seen::Used(stmt.span.clone());
        }
        if declared {
            return Seen::Declared;
        }
        // Branches are alternatives, so look at each before believing a declaration.
        let mut found = false;
        for nested in nested_bodies(stmt) {
            match scan(nested, name) {
                Seen::Used(span) => return Seen::Used(span),
                Seen::Declared => found = true,
                Seen::Nothing => {}
            }
        }
        if found {
            return Seen::Declared;
        }
    }
    Seen::Nothing
}

pub fn used_before_local_message(name: &str) -> String {
    format!("'{name}' before its own `{name}: type = ...` line; a global has that name too, so rename the local")
}

/// Every word in the program's `asm(...)` strings.
pub fn asm_words<'a>(bodies: impl Iterator<Item = &'a [Statement]>) -> HashSet<String> {
    let mut words = HashSet::new();
    let mut todo: Vec<&[Statement]> = bodies.collect();
    while let Some(body) = todo.pop() {
        for stmt in body {
            if let StatementNode::ExprStatement(Expr::Call { callee, arguments, .. }) = &stmt.node {
                if let (Expr::Variable(f), Some(Expr::String(text))) = (&**callee, arguments.first()) {
                    if f == "asm" {
                        let split = text.split(|c: char| !c.is_alphanumeric() && c != '_');
                        words.extend(split.map(str::to_string));
                    }
                }
            }
            todo.extend(nested_bodies(stmt));
        }
    }
    words
}

/// The value of a whole-number expression made only of literals.
pub fn const_int(expr: &Expr) -> Option<i64> {
    match expr {
        Expr::Int(v) => Some(*v),
        Expr::UnaryOp { operator, operand } => {
            let v = const_int(operand)?;
            match operator {
                Operator::Neg => v.checked_neg(),
                Operator::BitNot => Some(!v),
                _ => None,
            }
        }
        Expr::BinaryOp { left, operator, right } => {
            let (a, b) = (const_int(left)?, const_int(right)?);
            match operator {
                Operator::Add => a.checked_add(b),
                Operator::Sub => a.checked_sub(b),
                Operator::Mul => a.checked_mul(b),
                Operator::FloorDiv => floor_div(a, b),
                Operator::Mod => a.checked_sub(floor_div(a, b)?.checked_mul(b)?),
                Operator::BitAnd => Some(a & b),
                Operator::BitOr => Some(a | b),
                Operator::BitXor => Some(a ^ b),
                Operator::Shl => u32::try_from(b).ok().filter(|b| *b < 63).and_then(|b| a.checked_mul(1 << b)),
                Operator::Shr => u32::try_from(b).ok().and_then(|b| a.checked_shr(b)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `[a, b; n]` and `[a, b] * n` with a literal count: the items, and how often.
pub fn repeated_list(expr: &Expr) -> Option<(&[Expr], usize)> {
    let Expr::BinaryOp { left, operator: Operator::Mul, right } = expr else {
        return None;
    };
    let (items, count) = match (&**left, &**right) {
        (Expr::List(items), count) | (count, Expr::List(items)) => (items, count),
        _ => return None,
    };
    Some((items, usize::try_from(const_int(count)?).ok()?))
}

fn floor_div(a: i64, b: i64) -> Option<i64> {
    let q = a.checked_div(b)?;
    Some(if a % b != 0 && (a < 0) != (b < 0) { q - 1 } else { q })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(src: &str) -> Vec<Statement> {
        let program = crate::parse_program(&format!("def f() {{\n{src}\n}}"), "t.bl").expect("parses");
        program.functions[0].body.clone()
    }

    #[test]
    fn typed_names_and_loop_variables_belong_to_the_function() {
        let own = own_names(&body("a: int = 1\nb = 2\nfor c in range(3) { if a { d: int = 4 } }"));
        assert_eq!(own, ["a", "c", "d"].iter().map(|s| s.to_string()).collect());
    }

    #[test]
    fn use_above_the_declaration_is_found() {
        assert!(used_before_local(&body("a = 1\na: int = 2"), "a").is_some());
        assert!(used_before_local(&body("b = a + 1\na: int = 2"), "a").is_some());
        assert!(used_before_local(&body("if b { c = a }\na: int = 2"), "a").is_some());
        assert!(used_before_local(&body("a: int = a + 1"), "a").is_some());
        assert!(used_before_local(&body("a: int = 2\nb = a + 1"), "a").is_none());
    }

    #[test]
    fn literal_arithmetic_matches_the_vm() {
        let value = |src: &str| match &body(src)[0].node {
            StatementNode::Assignment { values, .. } => const_int(&values[0]),
            _ => None,
        };
        assert_eq!(value("x = -7 // 2"), Some(-4));
        assert_eq!(value("x = -7 % 3"), Some(2));
        assert_eq!(value("x = 7 % -3"), Some(-2));
        assert_eq!(value("x = 1 // 0"), None);
        assert_eq!(value("x = (3 << 4) | 1"), Some(49));
    }
}
