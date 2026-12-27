//! Compile-time name resolution.
//!
//! Every function gets a slot table mapping its local names to indices into a
//! flat `Vec<Value>`, so the VM can index locals directly instead of hashing a
//! string on every access.
//!
//! The rule matches Python: a name assigned anywhere in a function body is local
//! to that function, unless it appears in a `global` declaration. Names that are
//! neither assigned nor parameters resolve to the global scope.
//!
//! Module level is deliberately *not* slot-resolved. Top-level bindings stay in a
//! name-keyed map because `import` needs to enumerate a module's globals by name,
//! and the REPL adds bindings one statement at a time.

use std::collections::{HashMap, HashSet};

use crate::ast::{Expr, Param, Statement, StatementNode};

/// Slot assignments for one function body.
#[derive(Debug, Default, Clone)]
pub struct FnScope {
    slots: HashMap<String, u16>,
    next_slot: u16,
    /// Locals read by a nested function. These are stored in cells so the inner
    /// function shares the variable rather than a snapshot of its value —
    /// matching Python and JavaScript, where mutation is visible both ways.
    celled: HashSet<String>,
    /// Free variables this function captures from its enclosing scope, in the
    /// order the closure's capture vector is built.
    captured: Vec<String>,
}

impl FnScope {
    /// Slot for a named local, or `None` if the name is not local to this
    /// function (in which case it is captured or global).
    pub fn lookup(&self, name: &str) -> Option<u16> {
        self.slots.get(name).copied()
    }

    /// Whether a local lives in a cell because some nested function reads it.
    pub fn is_celled(&self, name: &str) -> bool {
        self.celled.contains(name)
    }

    /// Index into this function's capture vector, if the name is a free variable.
    pub fn capture_index(&self, name: &str) -> Option<u16> {
        self.captured.iter().position(|n| n == name).map(|i| i as u16)
    }

    /// Free variables, in capture order. The enclosing scope pushes these in the
    /// same order when it builds the closure.
    pub fn captures(&self) -> &[String] {
        &self.captured
    }

    /// Total slots to allocate for a frame running this function.
    pub fn slot_count(&self) -> usize {
        self.next_slot as usize
    }

    /// Everything a nested function could close over: this function's own locals
    /// plus anything it captured from further out.
    pub fn visible_names(&self) -> HashSet<String> {
        let mut names: HashSet<String> = self.slots.keys().cloned().collect();
        names.extend(self.captured.iter().cloned());
        names
    }

    fn declare(&mut self, name: &str) -> u16 {
        if let Some(existing) = self.slots.get(name) {
            return *existing;
        }
        let slot = self.next_slot;
        self.slots.insert(name.to_string(), slot);
        self.next_slot += 1;
        slot
    }

    /// Reserve an unnamed slot for a compiler-generated temporary, such as the
    /// loop counter of a `for` or the saved middle operand of `a < b < c`.
    /// Unnamed so it can never collide with, or be reached by, user code.
    pub fn alloc_temp(&mut self) -> u16 {
        let slot = self.next_slot;
        self.next_slot += 1;
        slot
    }
}

/// Build the slot table for a function: parameters first (so argument binding can
/// fill slots 0..n positionally), then every other name it assigns.
///
/// `enclosing_locals` are the names visible from the function that lexically
/// contains this one. Any name this body references that is not its own local,
/// and *is* an enclosing local, becomes a captured free variable.
pub fn resolve_function(
    params: &[Param],
    vararg: Option<&str>,
    kwarg: Option<&str>,
    body: &[Statement],
    enclosing_locals: &HashSet<String>,
) -> FnScope {
    let mut scope = FnScope::default();

    // Slots in this order -- parameters, `*args`, `**kwargs` -- which is what
    // `bind_arguments` fills.
    for param in params {
        scope.declare(&param.name);
    }
    if let Some(name) = vararg {
        scope.declare(name);
    }
    if let Some(name) = kwarg {
        scope.declare(name);
    }

    let mut declared_global = HashSet::new();
    collect_globals(body, &mut declared_global);

    // `nonlocal` opts a name out of being a local, so assignment binds the
    // enclosing function's variable instead of shadowing it.
    let mut declared_nonlocal = HashSet::new();
    collect_nonlocals(body, &mut declared_nonlocal);

    let mut assigned = Vec::new();
    collect_assigned(body, &mut assigned);
    for name in assigned {
        if !declared_global.contains(&name) && !declared_nonlocal.contains(&name) {
            scope.declare(&name);
        }
    }

    // A `nonlocal` name is always captured, even if only assigned and never read.
    for name in &declared_nonlocal {
        if enclosing_locals.contains(name) && !scope.captured.contains(name) {
            scope.captured.push(name.clone());
        }
    }

    // Anything referenced that is not local here, not declared global, but is a
    // local of the enclosing function, is captured.
    let mut referenced = Vec::new();
    collect_referenced(body, &mut referenced);
    for name in referenced {
        if scope.slots.contains_key(&name) || declared_global.contains(&name) {
            continue;
        }
        if enclosing_locals.contains(&name) && !scope.captured.contains(&name) {
            scope.captured.push(name);
        }
    }

    // A nested function's captures force the *enclosing* function to store those
    // names in cells. Record them on the inner scope; the compiler propagates.
    mark_inner_captures(body, &mut scope);

    scope
}

/// Names this body's own locals must be celled for, because a nested `def`
/// captures them.
fn mark_inner_captures(body: &[Statement], scope: &mut FnScope) {
    let own_locals: HashSet<String> = scope.slots.keys().cloned().collect();
    let mut nested = Vec::new();
    collect_nested_functions(body, &mut nested);

    for func in nested {
        let mut inner_globals = HashSet::new();
        collect_globals(&func.body, &mut inner_globals);

        let mut inner_nonlocals = HashSet::new();
        collect_nonlocals(&func.body, &mut inner_nonlocals);

        let mut inner_locals = HashSet::new();
        for p in &func.params {
            inner_locals.insert(p.name.clone());
        }
        if let Some((v, _)) = &func.vararg {
            inner_locals.insert(v.clone());
        }
        if let Some(k) = &func.kwarg {
            inner_locals.insert(k.clone());
        }
        let mut inner_assigned = Vec::new();
        collect_assigned(&func.body, &mut inner_assigned);
        for name in inner_assigned {
            if !inner_globals.contains(&name) && !inner_nonlocals.contains(&name) {
                inner_locals.insert(name);
            }
        }

        // A `nonlocal` name refers to this scope's local, so it must be celled.
        for name in &inner_nonlocals {
            if own_locals.contains(name) {
                scope.celled.insert(name.clone());
            }
        }

        let mut referenced = Vec::new();
        collect_referenced(&func.body, &mut referenced);
        for name in referenced {
            if !inner_locals.contains(&name)
                && !inner_globals.contains(&name)
                && own_locals.contains(&name)
            {
                scope.celled.insert(name);
            }
        }
    }
}

/// Collect nested `def`s directly reachable in this body, not descending into
/// their own bodies (each is resolved separately).
pub fn collect_nested_functions<'a>(
    body: &'a [Statement],
    out: &mut Vec<&'a crate::ast::FunctionDef>,
) {
    for stmt in body {
        match &stmt.node {
            StatementNode::NestedFunction(f) => out.push(f),
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_nested_functions(body, out);
                if let Some(else_body) = else_body {
                    collect_nested_functions(else_body, out);
                }
            }
            StatementNode::WhileBlock { body, .. } => collect_nested_functions(body, out),
            StatementNode::ForBlock { body, .. } => collect_nested_functions(body, out),
            StatementNode::WithBlock { body, .. } => collect_nested_functions(body, out),
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    collect_nested_functions(&arm.body, out);
                }
            }
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                collect_nested_functions(try_body, out);
                for clause in catches { collect_nested_functions(&clause.body, out); }
                if let Some(body) = finally_body { collect_nested_functions(body, out); }
            }
            _ => {}
        }
    }
}

/// Every simple name a body reads, including inside nested functions (whose free
/// variables may reach further out than their immediate parent).
fn collect_referenced(body: &[Statement], out: &mut Vec<String>) {
    for stmt in body {
        walk_statement_exprs(stmt, &mut |expr| collect_expr_names(expr, out));

        match &stmt.node {
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_referenced(body, out);
                if let Some(else_body) = else_body {
                    collect_referenced(else_body, out);
                }
            }
            StatementNode::WhileBlock { body, .. } => collect_referenced(body, out),
            StatementNode::ForBlock { body, .. } => collect_referenced(body, out),
            StatementNode::WithBlock { body, .. } => collect_referenced(body, out),
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    // A guard reads names, and a mapping pattern's keys are
                    // expressions; both must be visible to capture analysis.
                    if let Some(guard) = &arm.guard {
                        collect_expr_names(guard, out);
                    }
                    collect_pattern_exprs(&arm.pattern, &mut |e| collect_expr_names(e, out));
                    collect_referenced(&arm.body, out);
                }
            }
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                collect_referenced(try_body, out);
                for clause in catches { collect_referenced(&clause.body, out); }
                if let Some(body) = finally_body { collect_referenced(body, out); }
            }
            StatementNode::NestedFunction(f) => collect_referenced(&f.body, out),
            _ => {}
        }
    }
}

/// Every loop variable bound by a comprehension anywhere inside an expression.
fn collect_comp_vars(expr: &Expr, out: &mut Vec<String>) {
    let mut names = Vec::new();
    collect_comp_vars_inner(expr, &mut names);
    for name in names {
        if !out.contains(&name) {
            out.push(name);
        }
    }
}

fn collect_comp_vars_inner(expr: &Expr, out: &mut Vec<String>) {
    if let Expr::Comprehension { variable, unpack, element, value, iterable, condition, .. } = expr {
        out.push(variable.clone());
        out.extend(crate::ast::Target::names(unpack));
        collect_comp_vars_inner(element, out);
        if let Some(v) = value {
            collect_comp_vars_inner(v, out);
        }
        collect_comp_vars_inner(iterable, out);
        if let Some(c) = condition {
            collect_comp_vars_inner(c, out);
        }
        return;
    }
    // An assignment expression binds in the enclosing function, exactly as a
    // comprehension's variable does -- which is why it is collected here.
    if let Expr::Walrus { name, value } = expr {
        out.push(name.clone());
        collect_comp_vars_inner(value, out);
        return;
    }
    // Otherwise recurse through anything that can hold a nested expression.
    match expr {
        Expr::BinaryOp { left, right, .. } => {
            collect_comp_vars_inner(left, out);
            collect_comp_vars_inner(right, out);
        }
        Expr::UnaryOp { operand, .. }
        | Expr::AddressOf { target: operand, .. }
        | Expr::Cast { value: operand, .. } => collect_comp_vars_inner(operand, out),
        Expr::Compare { first, rest } => {
            collect_comp_vars_inner(first, out);
            rest.iter().for_each(|(_, e)| collect_comp_vars_inner(e, out));
        }
        Expr::Conditional { condition, then_val, else_val } => {
            collect_comp_vars_inner(condition, out);
            collect_comp_vars_inner(then_val, out);
            collect_comp_vars_inner(else_val, out);
        }
        Expr::Yield(value) | Expr::YieldFrom(value) | Expr::Await(value) => {
            collect_comp_vars_inner(value, out)
        }
        Expr::Index { array, index } => {
            collect_comp_vars_inner(array, out);
            collect_comp_vars_inner(index, out);
        }
        Expr::Slice { array, start, end, step } => {
            collect_comp_vars_inner(array, out);
            for b in [start, end, step].into_iter().flatten() {
                collect_comp_vars_inner(b, out);
            }
        }
        Expr::Call { callee, arguments, keywords } => {
            collect_comp_vars_inner(callee, out);
            arguments.iter().for_each(|a| collect_comp_vars_inner(a, out));
            keywords.iter().for_each(|(_, v)| collect_comp_vars_inner(v, out));
        }
        Expr::Instantiate { arguments, keywords, .. } => {
            arguments.iter().for_each(|a| collect_comp_vars_inner(a, out));
            keywords.iter().for_each(|(_, v)| collect_comp_vars_inner(v, out));
        }
        Expr::PropertyAccess { obj, .. } => collect_comp_vars_inner(obj, out),
        // A `?.` receiver's hidden temp is a local of the enclosing scope,
        // bound by an expression, exactly like a comprehension variable.
        Expr::NilCheck { value, temp } => {
            out.push(temp.clone());
            collect_comp_vars_inner(value, out);
        }
        Expr::OptionalChain(inner) => collect_comp_vars_inner(inner, out),
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => {
            items.iter().for_each(|i| collect_comp_vars_inner(i, out))
        }
        Expr::Dict(pairs) => pairs.iter().for_each(|(k, v)| {
            collect_comp_vars_inner(k, out);
            collect_comp_vars_inner(v, out);
        }),
        _ => {}
    }
}

/// Apply `f` to every expression directly held by a statement.
pub fn walk_statement_exprs(stmt: &Statement, f: &mut impl FnMut(&Expr)) {
    match &stmt.node {
        StatementNode::Assignment { values, .. } => values.iter().for_each(f),
        StatementNode::SetProperty { obj, value, .. } => {
            f(obj);
            f(value);
        }
        StatementNode::SetIndex { target, index, value } => {
            f(target);
            f(index);
            f(value);
        }
        StatementNode::CompoundAssign { target, value, .. } => {
            f(target);
            f(value);
        }
        StatementNode::IfBlock { condition, .. } => f(condition),
        StatementNode::WhileBlock { condition, .. } => f(condition),
        StatementNode::ForBlock { iterable, .. } => f(iterable),
        StatementNode::WithBlock { value, .. } => f(value),
        StatementNode::Match { subject, .. } => f(subject),
        StatementNode::Return(Some(e)) => f(e),
        StatementNode::ExprStatement(e) => f(e),
        _ => {}
    }
}

/// Simple variable names read by an expression.
pub(crate) fn collect_expr_names(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Variable(name) => {
            if !out.iter().any(|n| n == name) {
                out.push(name.clone());
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            collect_expr_names(left, out);
            collect_expr_names(right, out);
        }
        Expr::UnaryOp { operand, .. }
        | Expr::AddressOf { target: operand, .. }
        | Expr::Cast { value: operand, .. } => collect_expr_names(operand, out),
        Expr::Index { array, index } => {
            collect_expr_names(array, out);
            collect_expr_names(index, out);
        }
        Expr::Slice { array, start, end, step } => {
            collect_expr_names(array, out);
            for bound in [start, end, step].into_iter().flatten() {
                collect_expr_names(bound, out);
            }
        }
        Expr::Call { callee, arguments, keywords } => {
            collect_expr_names(callee, out);
            arguments.iter().for_each(|a| collect_expr_names(a, out));
            // The name is a parameter of the callee, not a reference here — only
            // the value expression can mention enclosing locals.
            keywords.iter().for_each(|(_, v)| collect_expr_names(v, out));
        }
        Expr::PropertyAccess { obj, .. } => collect_expr_names(obj, out),
        Expr::Instantiate { arguments, keywords, .. } => {
            arguments.iter().for_each(|a| collect_expr_names(a, out));
            keywords.iter().for_each(|(_, v)| collect_expr_names(v, out));
        }
        Expr::Comprehension { element, value, iterable, condition, .. } => {
            collect_expr_names(element, out);
            if let Some(v) = value {
                collect_expr_names(v, out);
            }
            collect_expr_names(iterable, out);
            if let Some(c) = condition {
                collect_expr_names(c, out);
            }
        }
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => {
            items.iter().for_each(|i| collect_expr_names(i, out))
        }
        Expr::Dict(pairs) => pairs.iter().for_each(|(k, v)| {
            collect_expr_names(k, out);
            collect_expr_names(v, out);
        }),
        Expr::Compare { first, rest } => {
            collect_expr_names(first, out);
            rest.iter().for_each(|(_, e)| collect_expr_names(e, out));
        }
        Expr::Conditional { condition, then_val, else_val } => {
            collect_expr_names(condition, out);
            collect_expr_names(then_val, out);
            collect_expr_names(else_val, out);
        }
        // Easy to forget, and the failure is remote from the cause: a variable
        // referenced *only* inside a `yield` was invisible here, so the capture
        // analysis called it a global and a generator closure lost it.
        // `await` too: a name used only inside one is still a reference, and
        // missing it would make a closure over it capture the wrong thing.
        // `*xs` too, and it failed in exactly the way described above: `g(*xs)`
        // inside a nested `def` resolved `xs` as a global and died with
        // `Var xs not found`.
        Expr::Yield(value)
        | Expr::YieldFrom(value)
        | Expr::Await(value)
        | Expr::NilCheck { value, .. }
        | Expr::OptionalChain(value)
        | Expr::Spread { value, .. }
        | Expr::Walrus { value, .. } => collect_expr_names(value, out),
        _ => {}
    }
}

/// Names a body declares `nonlocal`; these bind an enclosing function's variable.
fn collect_nonlocals(body: &[Statement], out: &mut HashSet<String>) {
    for stmt in body {
        match &stmt.node {
            StatementNode::Nonlocal(names) => out.extend(names.iter().cloned()),
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_nonlocals(body, out);
                if let Some(else_body) = else_body {
                    collect_nonlocals(else_body, out);
                }
            }
            StatementNode::WhileBlock { body, .. } => collect_nonlocals(body, out),
            StatementNode::ForBlock { body, .. } => collect_nonlocals(body, out),
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                collect_nonlocals(try_body, out);
                for clause in catches { collect_nonlocals(&clause.body, out); }
                if let Some(body) = finally_body { collect_nonlocals(body, out); }
            }
            _ => {}
        }
    }
}

/// Names a body declares `global`; assignments to these bypass the slot table.
fn collect_globals(body: &[Statement], out: &mut HashSet<String>) {
    for stmt in body {
        match &stmt.node {
            StatementNode::Global(names) => out.extend(names.iter().cloned()),
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_globals(body, out);
                if let Some(else_body) = else_body {
                    collect_globals(else_body, out);
                }
            }
            StatementNode::WhileBlock { body, .. } => collect_globals(body, out),
            StatementNode::ForBlock { body, .. } => collect_globals(body, out),
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                collect_globals(try_body, out);
                for clause in catches { collect_globals(&clause.body, out); }
                if let Some(body) = finally_body { collect_globals(body, out); }
            }
            _ => {}
        }
    }
}

/// Every name a body binds. Order matters only for slot-number stability, which
/// Every distinct name a pattern binds, in source order.
pub fn pattern_bindings(pattern: &crate::ast::Pattern) -> Vec<String> {
    let mut out = Vec::new();
    collect_pattern_names(pattern, &mut out, &|name: &str, out: &mut Vec<String>| {
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    });
    out
}

/// Every name a pattern binds — captures, `...rest`, and `as`.
fn collect_pattern_names(
    pattern: &crate::ast::Pattern,
    out: &mut Vec<String>,
    push: &impl Fn(&str, &mut Vec<String>),
) {
    use crate::ast::Pattern as P;
    match pattern {
        P::Wildcard | P::Literal(_) => {}
        P::Capture(name) => push(name, out),
        P::As(inner, name) => {
            collect_pattern_names(inner, out, push);
            push(name, out);
        }
        P::Sequence { before, rest, after } => {
            for p in before.iter().chain(after) {
                collect_pattern_names(p, out, push);
            }
            if let Some(Some(name)) = rest {
                push(name, out);
            }
        }
        P::Mapping(entries) => {
            for (_, p) in entries {
                collect_pattern_names(p, out, push);
            }
        }
        P::Class { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_names(p, out, push);
            }
        }
        // Every alternative binds the same names — the typechecker enforces it —
        // but all are walked anyway, so a program that got it wrong still resolves
        // rather than losing a slot.
        P::Or(alternatives) => {
            for p in alternatives {
                collect_pattern_names(p, out, push);
            }
        }
        P::Enum { args, .. } => {
            for p in args {
                collect_pattern_names(p, out, push);
            }
        }
    }
}

/// Every expression a pattern contains: literals, and a mapping pattern's keys.
fn collect_pattern_exprs(pattern: &crate::ast::Pattern, f: &mut impl FnMut(&Expr)) {
    use crate::ast::Pattern as P;
    match pattern {
        P::Wildcard | P::Capture(_) => {}
        P::Literal(e) => f(e),
        P::As(inner, _) => collect_pattern_exprs(inner, f),
        P::Sequence { before, after, .. } => {
            for p in before.iter().chain(after) {
                collect_pattern_exprs(p, f);
            }
        }
        P::Mapping(entries) => {
            for (key, p) in entries {
                f(key);
                collect_pattern_exprs(p, f);
            }
        }
        P::Class { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_exprs(p, f);
            }
        }
        P::Or(alternatives) => {
            for p in alternatives {
                collect_pattern_exprs(p, f);
            }
        }
        P::Enum { args, .. } => {
            for p in args {
                collect_pattern_exprs(p, f);
            }
        }
    }
}

/// keeps compiled output deterministic.
fn collect_assigned(body: &[Statement], out: &mut Vec<String>) {
    let push = |name: &str, out: &mut Vec<String>| {
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    };

    for stmt in body {
        // A comprehension binds its loop variable, and it is an *expression*, so
        // it can appear anywhere — not just where a statement binds a name.
        // Without this the variable gets no slot and leaks to globals.
        walk_statement_exprs(stmt, &mut |expr| collect_comp_vars(expr, out));

        match &stmt.node {
            StatementNode::Assignment { names, .. } => {
                for name in names {
                    push(name, out);
                }
            }
            StatementNode::CompoundAssign { target: Expr::Variable(name), .. } => {
                push(name, out);
            }
            // An import inside a function binds there, not globally.
            StatementNode::Import { name, .. } => push(name, out),
            StatementNode::ImportFrom { names, .. } => {
                for name in names {
                    push(name, out);
                }
            }
            // A nested `def` binds its own name in the enclosing scope. Without
            // this the name escapes to globals and can shadow a top-level
            // function of the same name.
            StatementNode::NestedFunction(f) => {
                push(&f.name, out);
            }
            StatementNode::ForBlock { loop_variable, body, .. } => {
                push(loop_variable, out);
                collect_assigned(body, out);
            }
            StatementNode::WithBlock { name, body, .. } => {
                if let Some(n) = name {
                    push(n, out);
                }
                collect_assigned(body, out);
            }
            // Every name a pattern captures is a local of the enclosing function,
            // exactly like an assignment. Missing this would send each binding to
            // globals, where the arm body could not see it as a local and a
            // closure over it would capture the wrong thing.
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    collect_pattern_names(&arm.pattern, out, &push);
                    collect_assigned(&arm.body, out);
                }
            }
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                collect_assigned(try_body, out);
                for clause in catches {
                    push(&clause.name, out);
                    collect_assigned(&clause.body, out);
                }
                if let Some(body) = finally_body {
                    collect_assigned(body, out);
                }
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_assigned(body, out);
                if let Some(else_body) = else_body {
                    collect_assigned(else_body, out);
                }
            }
            StatementNode::WhileBlock { body, .. } => collect_assigned(body, out),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::BlazeType;

    fn param(name: &str) -> Param {
        Param { name: name.to_string(), ty: BlazeType::Any, default: None }
    }

    fn stmt(node: StatementNode) -> Statement {
        Statement { node, span: 0..0 }
    }

    fn assign(name: &str) -> Statement {
        stmt(StatementNode::Assignment {
            star: None,
            names: vec![name.to_string()],
            types: vec![None],
            values: vec![Expr::Int(0)],
        })
    }

    fn comprehension(var: &str) -> Expr {
        Expr::Comprehension {
            kind: crate::ast::CompKind::List,
            element: Box::new(Expr::Variable(var.to_string())),
            value: None,
            variable: var.to_string(),
            unpack: Vec::new(),
            iterable: Box::new(Expr::Variable("xs".to_string())),
            condition: None,
        }
    }

    #[test]
    fn a_comprehension_variable_gets_a_local_slot() {
        // It is bound by an *expression*, so the statement walk alone misses it
        // and the name would leak to globals.
        let body = vec![stmt(StatementNode::Assignment {
            star: None,
            names: vec!["out".to_string()],
            types: vec![None],
            values: vec![comprehension("item")],
        })];
        let scope = resolve_function(&[], None, None, &body, &HashSet::new());
        assert!(scope.lookup("item").is_some(), "comprehension variable needs a slot");
        assert!(scope.lookup("out").is_some());
    }

    #[test]
    fn a_comprehension_variable_is_found_however_deeply_nested() {
        let inner = comprehension("deep");
        let wrapped = Expr::Call {
            callee: Box::new(Expr::Variable("f".to_string())),
            arguments: vec![Expr::List(vec![inner])],
            keywords: Vec::new(),
        };
        let body = vec![stmt(StatementNode::ExprStatement(wrapped))];
        let scope = resolve_function(&[], None, None, &body, &HashSet::new());
        assert!(scope.lookup("deep").is_some());
    }

    #[test]
    fn parameters_occupy_the_first_slots_in_order() {
        let scope = resolve_function(&[param("a"), param("b")], None, None, &[], &HashSet::new());
        assert_eq!(scope.lookup("a"), Some(0));
        assert_eq!(scope.lookup("b"), Some(1));
        assert_eq!(scope.slot_count(), 2);
    }

    #[test]
    fn vararg_follows_the_named_parameters() {
        let scope = resolve_function(&[param("a")], Some("rest"), None, &[], &HashSet::new());
        assert_eq!(scope.lookup("rest"), Some(1));
    }

    #[test]
    fn assigned_names_become_locals() {
        let scope = resolve_function(&[], None, None, &[assign("x"), assign("y")], &HashSet::new());
        assert_eq!(scope.lookup("x"), Some(0));
        assert_eq!(scope.lookup("y"), Some(1));
    }

    #[test]
    fn repeated_assignment_reuses_one_slot() {
        let scope = resolve_function(&[], None, None, &[assign("x"), assign("x")], &HashSet::new());
        assert_eq!(scope.slot_count(), 1);
    }

    #[test]
    fn global_declarations_are_not_locals() {
        let body = vec![
            stmt(StatementNode::Global(vec!["counter".to_string()])),
            assign("counter"),
            assign("other"),
        ];
        let scope = resolve_function(&[], None, None, &body, &HashSet::new());
        assert_eq!(scope.lookup("counter"), None, "global names must not get a slot");
        assert_eq!(scope.lookup("other"), Some(0));
    }

    #[test]
    fn names_bound_in_nested_blocks_are_locals() {
        let inner = vec![assign("deep")];
        let body = vec![stmt(StatementNode::WhileBlock {
            condition: Expr::Bool(true),
            body: inner,
        })];
        let scope = resolve_function(&[], None, None, &body, &HashSet::new());
        assert_eq!(scope.lookup("deep"), Some(0));
    }

    #[test]
    fn loop_variables_and_catch_bindings_are_locals() {
        let body = vec![
            stmt(StatementNode::ForBlock {
                loop_variable: "i".to_string(),
                iterable: Expr::Int(0),
                body: vec![],
            }),
            stmt(StatementNode::TryCatch {
                try_body: vec![],
                catches: vec![crate::ast::CatchClause {
                    types: vec![],
                    name: "err".to_string(),
                    body: vec![],
                }],
                finally_body: None,
            }),
        ];
        let scope = resolve_function(&[], None, None, &body, &HashSet::new());
        assert!(scope.lookup("i").is_some());
        assert!(scope.lookup("err").is_some());
    }

    #[test]
    fn temporaries_do_not_collide_with_named_locals() {
        let mut scope = resolve_function(&[param("a")], None, None, &[assign("b")], &HashSet::new());
        let t1 = scope.alloc_temp();
        let t2 = scope.alloc_temp();
        assert_ne!(t1, t2);
        assert!(t1 >= 2, "temps must come after named locals");
        assert_eq!(scope.slot_count(), 4);
    }

    #[test]
    fn unassigned_names_are_not_local() {
        // A name only ever read resolves to the global scope.
        let scope = resolve_function(&[], None, None, &[], &HashSet::new());
        assert_eq!(scope.lookup("print"), None);
    }
}
