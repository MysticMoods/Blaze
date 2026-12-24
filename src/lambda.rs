//! `lambda`, by rewriting: each one becomes a nested `def` with a hidden name,
//! placed just before the statement that contains it, and the expression is
//! replaced by that name.
//!
//! ```text
//! rows.sort(key=lambda r: r.price)
//!   =>
//! def lambda#0(r) { return r.price }
//! rows.sort(key=lambda#0)
//! ```
//!
//! So the resolver, the checker, the compiler, and every editor feature see
//! only a nested function, which they all already handle -- closures, captured
//! cells, `nonlocal`, generators. The meaning cannot change by moving the
//! closure's creation a statement earlier, because a closure captures
//! variables by reference, not values: `[lambda: i for i in xs]` still binds
//! late, as Python's does. The hidden name holds a `#`, which starts a comment,
//! so no program can spell or shadow it.
//!
//! A lambda cannot be hoisted out of a position that has no statement around
//! it at run time -- a parameter default, a class field, a decorator -- and
//! those are refused with a location rather than half-supported.

use crate::ast::{BlazeType, CompKind, Expr, FunctionDef, Param, Program, Statement, StatementNode};
use std::ops::Range;

type Failure = (String, Option<Range<usize>>);

pub fn hoist(program: &mut Program) -> Result<(), Failure> {
    let mut next = 0usize;
    for function in &mut program.functions {
        refuse_in_signature(function)?;
        hoist_body(&mut function.body, &mut next)?;
    }
    for class in &mut program.classes {
        for field in &class.fields {
            refuse(&field.node, &field.span, "a class field's value")?;
        }
        for method in &mut class.methods {
            refuse_in_signature(method)?;
            hoist_body(&mut method.body, &mut next)?;
        }
    }
    hoist_body(&mut program.statements, &mut next)
}

fn hoist_body(statements: &mut Vec<Statement>, next: &mut usize) -> Result<(), Failure> {
    for mut statement in std::mem::take(statements) {
        // Nested bodies first: a lambda there belongs before *its* statement.
        for body in bodies_mut(&mut statement.node) {
            hoist_body(body, next)?;
        }
        if let StatementNode::NestedFunction(def) = &statement.node {
            refuse_in_signature(def)?;
        }
        let mut lifted = Vec::new();
        for expr in own_exprs_mut(&mut statement.node) {
            lift(expr, &statement.span, next, &mut lifted)?;
        }
        statements.extend(lifted);
        statements.push(statement);
    }
    Ok(())
}

/// Replace every lambda in `expr` by a hidden name, appending the `def` that
/// binds it to `out`.
fn lift(
    expr: &mut Expr,
    span: &Range<usize>,
    next: &mut usize,
    out: &mut Vec<Statement>,
) -> Result<(), Failure> {
    if matches!(expr, Expr::Comprehension { kind: CompKind::Generator, .. }) {
        return lift_generator(expr, span, next, out);
    }
    if let Expr::Lambda { params, body } = expr {
        let name = format!("lambda#{}", next);
        *next += 1;
        let mut function_body = vec![Statement {
            node: StatementNode::Return(Some((**body).clone())),
            span: span.clone(),
        }];
        // A lambda inside this one is hoisted into *its* body, so it closes
        // over this one's parameters.
        hoist_body(&mut function_body, next)?;
        out.push(Statement {
            node: StatementNode::NestedFunction(Box::new(FunctionDef {
                name: name.clone(),
                decorators: Vec::new(),
                params: params
                    .iter()
                    .map(|p| Param { name: p.clone(), ty: BlazeType::Any, default: None })
                    .collect(),
                kwonly: 0,
                vararg: None,
                kwarg: None,
                return_type: None,
                body: function_body,
                is_async: false,
                span: span.clone(),
            })),
            span: span.clone(),
        });
        *expr = Expr::Variable(name);
        return Ok(());
    }
    for child in children_mut(expr) {
        lift(child, span, next, out)?;
    }
    Ok(())
}

/// `(element for targets in iterable if condition)` becomes a hidden
/// generator function, called with the iterable:
///
/// ```text
/// def genexp#0(genexp#0#source) {
///     for targets in genexp#0#source { if condition { yield element } }
/// }
/// ... genexp#0(iterable) ...
/// ```
///
/// That is Python's own semantics exactly: lazy, the first iterable evaluated
/// at once (it is the call's argument, so it stays in the enclosing
/// statement), every other name bound late through the closure, and the loop
/// variable local to the generator rather than leaking.
fn lift_generator(
    expr: &mut Expr,
    span: &Range<usize>,
    next: &mut usize,
    out: &mut Vec<Statement>,
) -> Result<(), Failure> {
    let Expr::Comprehension { element, variable, unpack, iterable, condition, .. } =
        std::mem::replace(expr, Expr::Nil)
    else {
        unreachable!("checked by the caller");
    };
    // Evaluated where it was written, so anything in it that needs hoisting
    // belongs before *this* statement.
    let mut iterable = *iterable;
    lift(&mut iterable, span, next, out)?;

    let name = format!("genexp#{}", next);
    *next += 1;
    let source = format!("{}#source", name);
    let statement = |node| Statement { node, span: span.clone() };

    let produce = statement(StatementNode::ExprStatement(Expr::Yield(element)));
    let mut body = match condition {
        Some(condition) => vec![statement(StatementNode::IfBlock {
            condition: *condition,
            body: vec![produce],
            else_body: None,
        })],
        None => vec![produce],
    };
    let loop_variable = if unpack.is_empty() {
        variable
    } else {
        let item = format!("{}#item", name);
        let mut unpacked = crate::parser::destructure(unpack, item.clone(), span, &mut 0);
        unpacked.extend(body);
        body = unpacked;
        item
    };
    let mut function_body = vec![statement(StatementNode::ForBlock {
        loop_variable,
        iterable: Expr::Variable(source.clone()),
        body,
    })];
    // A lambda or another generator expression in the element or condition
    // belongs inside this generator.
    hoist_body(&mut function_body, next)?;
    out.push(statement(StatementNode::NestedFunction(Box::new(FunctionDef {
        name: name.clone(),
        decorators: Vec::new(),
        params: vec![Param { name: source, ty: BlazeType::Any, default: None }],
        kwonly: 0,
        vararg: None,
        kwarg: None,
        return_type: None,
        body: function_body,
        is_async: false,
        span: span.clone(),
    }))));
    *expr = Expr::Call {
        callee: Box::new(Expr::Variable(name)),
        arguments: vec![iterable],
        keywords: Vec::new(),
    };
    Ok(())
}

fn refuse_in_signature(function: &FunctionDef) -> Result<(), Failure> {
    for param in &function.params {
        if let Some(default) = &param.default {
            if contains_lambda(default) {
                return Err((
                    "a lambda or generator expression cannot be a parameter default (defaults are constants)".to_string(),
                    Some(function.span.clone()),
                ));
            }
        }
    }
    if function.decorators.iter().any(contains_lambda) {
        return Err((
            "a lambda cannot be used as a decorator; define the function with def".to_string(),
            Some(function.span.clone()),
        ));
    }
    Ok(())
}

fn refuse(node: &StatementNode, span: &Range<usize>, what: &str) -> Result<(), Failure> {
    let mut node = node.clone();
    if own_exprs_mut(&mut node).into_iter().any(|e| contains_lambda(e)) {
        return Err((format!("a lambda or generator expression cannot be {} (it must be a constant)", what), Some(span.clone())));
    }
    Ok(())
}

fn contains_lambda(expr: &Expr) -> bool {
    let mut expr = expr.clone();
    // A generator expression is hoisted the same way, so it is refused in
    // the same places.
    fn walk(e: &mut Expr) -> bool {
        matches!(e, Expr::Lambda { .. } | Expr::Comprehension { kind: CompKind::Generator, .. })
            || children_mut(e).into_iter().any(walk)
    }
    walk(&mut expr)
}

/// The statement lists nested inside a statement.
fn bodies_mut(node: &mut StatementNode) -> Vec<&mut Vec<Statement>> {
    match node {
        StatementNode::IfBlock { body, else_body, .. } => {
            let mut out = vec![body];
            out.extend(else_body.iter_mut());
            out
        }
        StatementNode::WhileBlock { body, .. }
        | StatementNode::ForBlock { body, .. }
        | StatementNode::WithBlock { body, .. }
        | StatementNode::Unsafe { body } => vec![body],
        StatementNode::Match { arms, .. } => arms.iter_mut().map(|arm| &mut arm.body).collect(),
        StatementNode::NestedFunction(def) => vec![&mut def.body],
        StatementNode::TryCatch { try_body, catches, finally_body } => {
            let mut out = vec![try_body];
            out.extend(catches.iter_mut().map(|c| &mut c.body));
            out.extend(finally_body.iter_mut());
            out
        }
        _ => Vec::new(),
    }
}

/// The expressions a statement evaluates itself, not those in nested bodies.
fn own_exprs_mut(node: &mut StatementNode) -> Vec<&mut Expr> {
    match node {
        StatementNode::Assignment { values, .. } => values.iter_mut().collect(),
        StatementNode::SetProperty { obj, value, .. } => vec![obj, value],
        StatementNode::SetIndex { target, index, value } => vec![target, index, value],
        StatementNode::SetSlice { target, start, end, step, value } => {
            let mut out = vec![target, value];
            out.extend([start, end, step].into_iter().flatten().map(|b| &mut **b));
            out
        }
        StatementNode::CompoundAssign { target, value, .. } => vec![target, value],
        StatementNode::IfBlock { condition, .. } | StatementNode::WhileBlock { condition, .. } => {
            vec![condition]
        }
        StatementNode::ForBlock { iterable, .. } => vec![iterable],
        StatementNode::Return(value) => value.iter_mut().collect(),
        StatementNode::ExprStatement(e) | StatementNode::Throw(Some(e)) | StatementNode::Delete(e) => {
            vec![e]
        }
        StatementNode::Throw(None) => vec![],
        StatementNode::Assert(condition, message) => {
            let mut out = vec![condition];
            out.extend(message.iter_mut());
            out
        }
        StatementNode::WithBlock { value, .. } => vec![value],
        StatementNode::Match { subject, arms } => {
            let mut out = vec![subject];
            out.extend(arms.iter_mut().filter_map(|arm| arm.guard.as_mut()));
            out
        }
        StatementNode::Import { .. }
        | StatementNode::ImportFrom { .. }
        | StatementNode::Break
        | StatementNode::Continue
        | StatementNode::Global(_)
        | StatementNode::Nonlocal(_)
        | StatementNode::NestedFunction(_)
        | StatementNode::Unsafe { .. }
        | StatementNode::TryCatch { .. } => Vec::new(),
    }
}

/// Every expression directly inside `expr`. Exhaustive, so a new `Expr`
/// variant fails to compile here until someone decides where lambdas in it go.
fn children_mut(expr: &mut Expr) -> Vec<&mut Expr> {
    match expr {
        Expr::Int(_)
        | Expr::BigInt(_)
        | Expr::Float(_)
        | Expr::String(_)
        | Expr::Bytes(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Super
        | Expr::Variable(_) => Vec::new(),
        Expr::Lambda { body, .. } => vec![body],
        Expr::NilCheck { value, .. } | Expr::OptionalChain(value) => vec![value],
        Expr::Await(inner) | Expr::Yield(inner) | Expr::YieldFrom(inner) => vec![inner],
        Expr::Spread { value, .. } | Expr::Walrus { value, .. } => vec![value],
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => items.iter_mut().collect(),
        Expr::Dict(entries) => entries.iter_mut().flat_map(|(k, v)| [k, v]).collect(),
        Expr::Compare { first, rest } => {
            std::iter::once(&mut **first).chain(rest.iter_mut().map(|(_, e)| e)).collect()
        }
        Expr::Conditional { condition, then_val, else_val } => {
            vec![condition, then_val, else_val]
        }
        Expr::UnaryOp { operand, .. }
        | Expr::AddressOf { target: operand, .. }
        | Expr::Cast { value: operand, .. } => vec![operand],
        Expr::Index { array, index } => vec![array, index],
        Expr::Comprehension { element, value, iterable, condition, .. } => {
            let mut out: Vec<&mut Expr> = vec![iterable, element];
            out.extend(value.iter_mut().map(|v| &mut **v));
            out.extend(condition.iter_mut().map(|c| &mut **c));
            out
        }
        Expr::Slice { array, start, end, step } => {
            let mut out: Vec<&mut Expr> = vec![array];
            out.extend([start, end, step].into_iter().flatten().map(|b| &mut **b));
            out
        }
        Expr::BinaryOp { left, right, .. } => vec![left, right],
        Expr::Call { callee, arguments, keywords } => std::iter::once(&mut **callee)
            .chain(arguments.iter_mut())
            .chain(keywords.iter_mut().map(|(_, v)| v))
            .collect(),
        Expr::PropertyAccess { obj, .. } => vec![obj],
        Expr::Instantiate { arguments, keywords, .. } => arguments
            .iter_mut()
            .chain(keywords.iter_mut().map(|(_, v)| v))
            .collect(),
    }
}
