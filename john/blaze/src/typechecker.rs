//! Static type checking.
//!
//! The checker is **strict but advisory**: it infers a type for every
//! expression it can, annotated or not, and reports anything inconsistent — but
//! findings are warnings, not errors, so a gap in inference can never stop a
//! working program from running. `check_program` returns hard errors only for
//! rules the *compiler* depends on, such as class fields being constants.
//!
//! Inference never guesses. Anything it cannot determine is `BlazeType::Any`,
//! which is consistent with everything, so an unknown silently passes rather
//! than producing a confident wrong answer. An earlier version returned `Int`
//! as a fallback for every unrecognised expression; it was harmless only
//! because the single call site happened to guard against reaching it.

use std::collections::HashMap;

use crate::ast::{BlazeType, ClassDef, Expr, FunctionDef, Operator, Pattern, Program, Statement, StatementNode};

/// One thing the checker wants to tell the user. Never fatal.
pub struct Warning {
    pub message: String,
}

/// Types known for names in scope. Absent means unknown, which infers as `Any`.
#[derive(Default, Clone)]
struct Env {
    vars: HashMap<String, BlazeType>,
    /// Signatures of every top-level function, collected before any body is
    /// checked so call sites do not depend on definition order.
    funcs: HashMap<String, BlazeType>,
    /// Minimum required arguments, and maximum if the function has no vararg.
    /// Defaults and varargs make a bare parameter count the wrong thing to
    /// compare against.
    arity: HashMap<String, (usize, Option<usize>)>,
    classes: Vec<String>,
    /// Declared return type of the function being checked, if any.
    ret: Option<BlazeType>,
}

impl Env {
    fn get(&self, name: &str) -> BlazeType {
        self.vars
            .get(name)
            .or_else(|| self.funcs.get(name))
            .cloned()
            .unwrap_or(BlazeType::Any)
    }

    fn set(&mut self, name: &str, ty: BlazeType) {
        self.vars.insert(name.to_string(), ty);
    }
}

/// Hard checks the compiler relies on. Anything advisory goes through
/// `collect_warnings` instead.
pub fn check_program(program: &Program) -> Result<(), String> {
    for class in &program.classes {
        check_class_fields(class)?;
        check_method_decorators(class)?;
    }
    check_patterns(&program.statements)?;
    for func in &program.functions {
        check_patterns(&func.body)?;
    }
    for class in &program.classes {
        for method in &class.methods {
            check_patterns(&method.body)?;
        }
    }

    // `await` outside an `async def` is not a no-op -- it compiles to the same
    // `Yield` a generator uses, so the enclosing function would quietly become a
    // *generator* and calling it would return one instead of running it. And a
    // `yield` inside an `async def` would be indistinguishable from an `await`,
    // since they emit the same instruction. Both are refused rather than
    // half-working; there are no async generators.
    check_suspensions(&program.statements, false, "top level")?;
    for func in &program.functions {
        check_function_suspensions(func)?;
    }
    for class in &program.classes {
        for method in &class.methods {
            check_function_suspensions(method)?;
        }
    }
    Ok(())
}

fn check_function_suspensions(func: &FunctionDef) -> Result<(), String> {
    check_suspensions(&func.body, func.is_async, &format!("'{}'", func.name))
}

/// Reject `await` outside a coroutine and `yield` inside one.
///
/// A nested `def` is *not* descended into here: it has its own asyncness, and
/// `check_program` reaches it through its own walk.
fn check_suspensions(body: &[Statement], is_async: bool, who: &str) -> Result<(), String> {
    let mut found = (false, false);
    for stmt in body {
        walk_suspensions(stmt, &mut found);
    }
    let (found_await, found_yield) = found;
    if found_await && !is_async {
        return Err(format!(
            "'await' is only allowed inside an 'async def', and {} is not one",
            who
        ));
    }
    if found_yield && is_async {
        return Err(format!(
            "'yield' is not allowed inside an 'async def' ({}): a function is either a generator or a coroutine, not both",
            who
        ));
    }
    Ok(())
}

fn walk_suspensions(stmt: &Statement, found: &mut (bool, bool)) {
    crate::resolver::walk_statement_exprs(stmt, &mut |e| scan_suspensions(e, found));

    fn nested(body: &[Statement], found: &mut (bool, bool)) {
        for s in body {
            walk_suspensions(s, found);
        }
    }
    match &stmt.node {
        StatementNode::IfBlock { body, else_body, .. } => {
            nested(body, found);
            if let Some(body) = else_body {
                nested(body, found);
            }
        }
        StatementNode::WhileBlock { body, .. }
        | StatementNode::ForBlock { body, .. }
        | StatementNode::WithBlock { body, .. } => nested(body, found),
        StatementNode::Match { arms, .. } => {
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    scan_suspensions(guard, found);
                }
                nested(&arm.body, found);
            }
        }
        StatementNode::TryCatch { try_body, catch, finally_body } => {
            nested(try_body, found);
            if let Some((_, body)) = catch {
                nested(body, found);
            }
            if let Some(body) = finally_body {
                nested(body, found);
            }
        }
        // Deliberately not descended into: a nested `def` has its own asyncness.
        StatementNode::NestedFunction(_) => {}
        _ => {}
    }
}

/// Look for `await` and `yield` anywhere in an expression.
///
/// The match is **exhaustive on purpose** -- no `_` arm. A missed variant here
/// would not be a missed diagnostic; it would let an `await` in that position
/// quietly turn its function into a generator. Leaving the wildcard off means a
/// new `Expr` variant fails to compile until someone decides what it does.
fn scan_suspensions(expr: &Expr, found: &mut (bool, bool)) {
    let go = |e: &Expr, found: &mut (bool, bool)| scan_suspensions(e, found);
    match expr {
        Expr::Await(inner) => {
            found.0 = true;
            go(inner, found);
        }
        Expr::Yield(inner) | Expr::YieldFrom(inner) => {
            found.1 = true;
            go(inner, found);
        }
        // Leaves.
        Expr::Int(_)
        | Expr::BigInt(_)
        | Expr::Float(_)
        | Expr::String(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Variable(_)
        | Expr::Super => {}
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => {
            items.iter().for_each(|e| go(e, found))
        }
        Expr::Dict(pairs) => pairs.iter().for_each(|(k, v)| {
            go(k, found);
            go(v, found);
        }),
        Expr::Compare { first, rest } => {
            go(first, found);
            rest.iter().for_each(|(_, e)| go(e, found));
        }
        Expr::Conditional { condition, then_val, else_val } => {
            go(condition, found);
            go(then_val, found);
            go(else_val, found);
        }
        Expr::UnaryOp { operand, .. } => go(operand, found),
        Expr::BinaryOp { left, right, .. } => {
            go(left, found);
            go(right, found);
        }
        Expr::Index { array, index } => {
            go(array, found);
            go(index, found);
        }
        Expr::Slice { array, start, end, step } => {
            go(array, found);
            [start, end, step]
                .into_iter()
                .flatten()
                .for_each(|e| go(e, found));
        }
        Expr::Comprehension { element, value, iterable, condition, .. } => {
            go(element, found);
            [value, condition]
                .into_iter()
                .flatten()
                .for_each(|e| go(e, found));
            go(iterable, found);
        }
        Expr::Call { callee, arguments, keywords } => {
            go(callee, found);
            arguments.iter().for_each(|e| go(e, found));
            keywords.iter().for_each(|(_, e)| go(e, found));
        }
        Expr::PropertyAccess { obj, .. } => go(obj, found),
        Expr::Instantiate { arguments, keywords, .. } => {
            arguments.iter().for_each(|e| go(e, found));
            keywords.iter().for_each(|(_, e)| go(e, found));
        }
    }
}

/// Reject the `match` patterns the compiler cannot lower, everywhere they appear.
///
/// Hard errors rather than warnings, for the same reason an unsupported method
/// decorator is one: each is a case where the program says something the compiler
/// has no way to honour, and quietly doing something else is the failure mode
/// worth spending an error to avoid.
fn check_patterns(body: &[Statement]) -> Result<(), String> {
    for stmt in body {
        match &stmt.node {
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    check_pattern_shape(&arm.pattern)?;
                    check_patterns(&arm.body)?;
                }
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                check_patterns(body)?;
                if let Some(body) = else_body {
                    check_patterns(body)?;
                }
            }
            StatementNode::WhileBlock { body, .. }
            | StatementNode::ForBlock { body, .. }
            | StatementNode::WithBlock { body, .. } => check_patterns(body)?,
            StatementNode::TryCatch { try_body, catch, finally_body } => {
                check_patterns(try_body)?;
                if let Some((_, body)) = catch {
                    check_patterns(body)?;
                }
                if let Some(body) = finally_body {
                    check_patterns(body)?;
                }
            }
            StatementNode::NestedFunction(f) => check_patterns(&f.body)?,
            _ => {}
        }
    }
    Ok(())
}

/// The three things a pattern can get wrong.
fn check_pattern_shape(pattern: &Pattern) -> Result<(), String> {
    // A mapping key is looked up, not matched, so it has to be known now:
    // `MatchOp::Has` carries it as an instruction operand.
    if let Pattern::Mapping(entries) = pattern {
        for (key, _) in entries {
            let Some(constant) = crate::compiler::const_value(key) else {
                return Err(
                    "A mapping pattern's key must be a constant, e.g. case {\"kind\": k}"
                        .to_string(),
                );
            };
            if crate::instructions::Key::of(&constant).is_err() {
                return Err(format!(
                    "A mapping pattern's key must be hashable, and {} is not",
                    crate::vm::type_name(&constant)
                ));
            }
        }
    }

    // Every alternative of an `|` must bind the same names, or the body could read
    // one that the matching alternative never set.
    if let Pattern::Or(alternatives) = pattern {
        let mut first: Option<Vec<String>> = None;
        for alt in alternatives {
            let mut names = crate::resolver::pattern_bindings(alt);
            names.sort();
            match &first {
                None => first = Some(names),
                Some(expected) if *expected != names => {
                    return Err(format!(
                        "Each alternative of a '|' pattern must bind the same names; \
                         one binds [{}] and another binds [{}]",
                        expected.join(", "),
                        names.join(", ")
                    ))
                }
                Some(_) => {}
            }
        }
    }

    // A name may be bound only once by one pattern, as in Python: two bindings
    // would silently keep the second.
    let bound = pattern_binding_list(pattern);
    for (i, name) in bound.iter().enumerate() {
        if bound[..i].contains(name) {
            return Err(format!(
                "'{}' is bound twice by the same pattern",
                name
            ));
        }
    }

    for child in pattern_children(pattern) {
        check_pattern_shape(child)?;
    }
    Ok(())
}

/// Sub-patterns, for the recursive checks.
fn pattern_children(pattern: &Pattern) -> Vec<&Pattern> {
    match pattern {
        Pattern::Wildcard | Pattern::Capture(_) | Pattern::Literal(_) => Vec::new(),
        Pattern::As(inner, _) => vec![inner.as_ref()],
        Pattern::Sequence { before, after, .. } => before.iter().chain(after).collect(),
        Pattern::Mapping(entries) => entries.iter().map(|(_, p)| p).collect(),
        Pattern::Class { fields, .. } => fields.iter().map(|(_, p)| p).collect(),
        Pattern::Or(alternatives) => alternatives.iter().collect(),
    }
}

/// Names bound by a pattern, **with** repeats — which is the point, since the
/// duplicate check needs to see them.
///
/// An `|` contributes only its first alternative: the alternatives are required
/// to bind identical names, so counting all of them would report every one of
/// them as a duplicate.
fn pattern_binding_list(pattern: &Pattern) -> Vec<String> {
    match pattern {
        Pattern::Wildcard | Pattern::Literal(_) => Vec::new(),
        Pattern::Capture(name) => vec![name.clone()],
        Pattern::As(inner, name) => {
            let mut out = pattern_binding_list(inner);
            out.push(name.clone());
            out
        }
        Pattern::Sequence { before, rest, after } => {
            let mut out: Vec<String> = before
                .iter()
                .chain(after)
                .flat_map(pattern_binding_list)
                .collect();
            if let Some(Some(name)) = rest {
                out.push(name.clone());
            }
            out
        }
        Pattern::Mapping(entries) => entries
            .iter()
            .flat_map(|(_, p)| pattern_binding_list(p))
            .collect(),
        Pattern::Class { fields, .. } => fields
            .iter()
            .flat_map(|(_, p)| pattern_binding_list(p))
            .collect(),
        Pattern::Or(alternatives) => alternatives
            .first()
            .map(pattern_binding_list)
            .unwrap_or_default(),
    }
}

/// Every type inconsistency the checker can find, in source order.
pub fn collect_warnings(program: &Program) -> Vec<Warning> {
    let mut env = Env::default();

    // Two passes: signatures first, so a call to a function defined later in
    // the file still checks against a real type.
    for func in &program.functions {
        env.funcs.insert(func.name.clone(), signature_of(func));
        env.arity.insert(func.name.clone(), arity_of(func));
    }
    for class in &program.classes {
        env.classes.push(class.name.clone());
    }

    let mut out = Vec::new();
    let mut global = env.clone();
    check_body(&program.statements, &mut global, &mut out);

    for func in &program.functions {
        check_function(func, &env, &mut out);
    }
    for class in &program.classes {
        for method in &class.methods {
            check_function(method, &env, &mut out);
        }
    }
    out
}

/// How many arguments a call may supply: `(required, maximum)`. A vararg means
/// no maximum; a default makes a parameter optional.
fn arity_of(func: &FunctionDef) -> (usize, Option<usize>) {
    let required = func.params.iter().filter(|p| p.default.is_none()).count();
    let max = if func.vararg.is_some() {
        None
    } else {
        Some(func.params.len())
    };
    (required, max)
}

fn signature_of(func: &FunctionDef) -> BlazeType {
    BlazeType::Func(
        func.params.iter().map(|p| p.ty.clone()).collect(),
        Box::new(func.return_type.clone().unwrap_or(BlazeType::Any)),
    )
}

fn check_function(func: &FunctionDef, outer: &Env, out: &mut Vec<Warning>) {
    let mut env = outer.clone();
    env.vars.clear();
    for param in &func.params {
        env.set(&param.name, param.ty.clone());
    }
    if let Some((vararg, _)) = &func.vararg {
        env.set(vararg, BlazeType::List(Box::new(BlazeType::Any)));
    }
    env.ret = func.return_type.clone();
    check_body(&func.body, &mut env, out);
}

/// Class bodies may declare fields, but only as `name = <constant>`. They are
/// evaluated once at compile time and copied into each instance, so anything
/// depending on runtime state has to move into `init`.
/// Reject a decorator on a method that the language cannot honour.
///
/// A hard error rather than a warning, and rather than the previous behaviour of
/// silently ignoring it. A dropped decorator changes what the program means with no
/// diagnostic — the same failure mode the C backend had before it learned to refuse
/// what it could not lower.
fn check_method_decorators(class: &ClassDef) -> Result<(), String> {
    for method in &class.methods {
        let mut seen_kind = None;
        let mut is_setter = false;
        for decorator in &method.decorators {
            match crate::compiler::classify_method_decorator(decorator, &method.name)
                .map_err(|e| format!("In class '{}': {}", class.name, e))?
            {
                crate::compiler::DecoratorRole::Kind(kind) => {
                    if let Some(previous) = seen_kind {
                        return Err(format!(
                            "In class '{}': method '{}' has two conflicting decorators \
                             ({:?} and {:?})",
                            class.name, method.name, previous, kind
                        ));
                    }
                    seen_kind = Some(kind);
                }
                crate::compiler::DecoratorRole::Setter => is_setter = true,
            }
        }
        if is_setter && seen_kind.is_some() {
            return Err(format!(
                "In class '{}': '{}' cannot be both a setter and {:?}",
                class.name,
                method.name,
                seen_kind.unwrap()
            ));
        }
        // A setter needs a getter: without one, reading the attribute would find no
        // property at all and the pair would be half-connected.
        if is_setter
            && !class.methods.iter().any(|m| {
                m.name == method.name
                    && m.decorators.iter().any(|d| {
                        matches!(
                            crate::compiler::classify_method_decorator(d, &m.name),
                            Ok(crate::compiler::DecoratorRole::Kind(
                                crate::compiler::MethodKind::Property
                            ))
                        )
                    })
            })
        {
            return Err(format!(
                "In class '{}': '@{}.setter' has no matching '@property def {}'",
                class.name, method.name, method.name
            ));
        }
    }
    Ok(())
}

fn check_class_fields(class: &ClassDef) -> Result<(), String> {
    for stmt in &class.fields {
        match &stmt.node {
            StatementNode::Assignment { names, values, .. } => {
                for (name, value) in names.iter().zip(values.iter()) {
                    if !is_constant(value) {
                        return Err(format!(
                            "Field '{}' in class '{}' must be initialized to a constant; \
                             move it into init() if it depends on other values",
                            name, class.name
                        ));
                    }
                }
            }
            _ => {
                return Err(format!(
                    "Class '{}' may only contain field assignments and method definitions",
                    class.name
                ))
            }
        }
    }
    Ok(())
}

fn is_constant(expr: &Expr) -> bool {
    match expr {
        Expr::Int(_) | Expr::Float(_) | Expr::String(_) | Expr::Bool(_) | Expr::Nil => true,
        Expr::UnaryOp { operand, .. } => is_constant(operand),
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => items.iter().all(is_constant),
        Expr::BinaryOp { left, right, .. } => is_constant(left) && is_constant(right),
        _ => false,
    }
}

fn check_body(statements: &[Statement], env: &mut Env, out: &mut Vec<Warning>) {
    for stmt in statements {
        check_statement(stmt, env, out);
    }
}

fn check_statement(stmt: &Statement, env: &mut Env, out: &mut Vec<Warning>) {
    match &stmt.node {
        StatementNode::Assignment { names, types, values } => {
            // Destructuring spreads one value over several names; element types
            // are not tracked through it yet.
            if names.len() != values.len() {
                for name in names {
                    env.set(name, BlazeType::Any);
                }
                for value in values {
                    infer(value, env, out);
                }
                return;
            }
            for ((name, declared), value) in names.iter().zip(types).zip(values) {
                let actual = infer(value, env, out);
                match declared {
                    Some(expected) => {
                        if !actual.consistent_with(expected) {
                            out.push(Warning {
                                message: format!(
                                    "'{}' is declared {} but assigned {}",
                                    name,
                                    expected.render(),
                                    actual.render()
                                ),
                            });
                        }
                        env.set(name, expected.clone());
                    }
                    None => env.set(name, actual),
                }
            }
        }
        StatementNode::Return(value) => {
            let actual = match value {
                Some(e) => infer(e, env, out),
                None => BlazeType::Nil,
            };
            if let Some(expected) = env.ret.clone() {
                if !actual.consistent_with(&expected) {
                    out.push(Warning {
                        message: format!(
                            "function declared to return {} returns {}",
                            expected.render(),
                            actual.render()
                        ),
                    });
                }
            }
        }
        StatementNode::IfBlock { condition, body, else_body } => {
            infer(condition, env, out);
            check_body(body, env, out);
            if let Some(e) = else_body {
                check_body(e, env, out);
            }
        }
        StatementNode::WhileBlock { condition, body } => {
            infer(condition, env, out);
            check_body(body, env, out);
        }
        StatementNode::ForBlock { loop_variable, iterable, body } => {
            let seq = infer(iterable, env, out);
            env.set(loop_variable, element_of(&seq));
            check_body(body, env, out);
        }
        StatementNode::WithBlock { value, name, body } => {
            let ty = infer(value, env, out);
            if let Some(n) = name {
                env.set(n, ty);
            }
            check_body(body, env, out);
        }
        StatementNode::Match { subject, arms } => {
            infer(subject, env, out);
            for arm in arms {
                // Bindings are `Any`: what a pattern captures depends on the
                // subject's shape, and the checker does not narrow.
                for name in crate::resolver::pattern_bindings(&arm.pattern) {
                    env.set(&name, BlazeType::Any);
                }
                if let Some(guard) = &arm.guard {
                    infer(guard, env, out);
                }
                check_body(&arm.body, env, out);
            }
        }
        StatementNode::TryCatch { try_body, catch, finally_body } => {
            check_body(try_body, env, out);
            if let Some((name, body)) = catch {
                env.set(name, BlazeType::Any);
                check_body(body, env, out);
            }
            if let Some(body) = finally_body {
                check_body(body, env, out);
            }
        }
        StatementNode::NestedFunction(func) => {
            env.set(&func.name, signature_of(func));
            env.arity.insert(func.name.clone(), arity_of(func));
            let snapshot = env.clone();
            check_function(func, &snapshot, out);
        }
        StatementNode::CompoundAssign { target, value, .. } => {
            infer(target, env, out);
            infer(value, env, out);
        }
        StatementNode::SetProperty { obj, value, .. } => {
            infer(obj, env, out);
            infer(value, env, out);
        }
        StatementNode::SetIndex { target, index, value } => {
            infer(target, env, out);
            infer(index, env, out);
            infer(value, env, out);
        }
        StatementNode::SetSlice { target, value, .. } => {
            infer(target, env, out);
            infer(value, env, out);
        }
        StatementNode::ExprStatement(e) | StatementNode::Throw(e) | StatementNode::Delete(e) => {
            infer(e, env, out);
        }
        StatementNode::Assert(cond, message) => {
            infer(cond, env, out);
            if let Some(m) = message {
                infer(m, env, out);
            }
        }
        // Imports bind names whose types the checker does not model.
        StatementNode::Import(name) => env.set(name, BlazeType::Any),
        StatementNode::ImportFrom { names, .. } => {
            for name in names {
                env.set(name, BlazeType::Any);
            }
        }
        StatementNode::Global(names) | StatementNode::Nonlocal(names) => {
            for name in names {
                env.set(name, BlazeType::Any);
            }
        }
        StatementNode::Break | StatementNode::Continue => {}
    }
}

/// The element type a `for` loop draws from a sequence.
fn element_of(seq: &BlazeType) -> BlazeType {
    match seq {
        BlazeType::List(t) | BlazeType::Set(t) => (**t).clone(),
        BlazeType::Str => BlazeType::Str,
        // A dict iterates its keys, and `range` is not a distinct static type.
        BlazeType::Dict(k, _) => (**k).clone(),
        _ => BlazeType::Any,
    }
}

fn infer(expr: &Expr, env: &Env, out: &mut Vec<Warning>) -> BlazeType {
    use BlazeType as T;
    match expr {
        // One type to the checker, as it is to a program: `2 ** 100` is an int.
        Expr::Int(_) | Expr::BigInt(_) => T::Int,
        Expr::Float(_) => T::Float,
        Expr::String(_) => T::Str,
        Expr::Bool(_) => T::Bool,
        // Gradual typing's bottom-ish value: nil is consistent with anything,
        // which is what `Any` already means here.
        Expr::Nil => T::Any,
        // What a `yield` evaluates to is whatever `send` passes back, which is not
        // knowable from the generator's own body.
        // What a coroutine hands back is not tracked, so `await` is `Any`.
        Expr::Yield(_) | Expr::YieldFrom(_) | Expr::Await(_) => T::Any,
        Expr::Variable(name) => env.get(name),

        Expr::List(items) => T::List(Box::new(join_all(items, env, out))),
        Expr::Set(items) => T::Set(Box::new(join_all(items, env, out))),
        Expr::Tuple(items) => {
            T::Tuple(items.iter().map(|i| infer(i, env, out)).collect())
        }
        Expr::Dict(pairs) => {
            let mut key = None::<BlazeType>;
            let mut val = None::<BlazeType>;
            for (k, v) in pairs {
                let kt = infer(k, env, out);
                let vt = infer(v, env, out);
                key = Some(match key {
                    Some(existing) => existing.join(&kt),
                    None => kt,
                });
                val = Some(match val {
                    Some(existing) => existing.join(&vt),
                    None => vt,
                });
            }
            T::Dict(
                Box::new(key.unwrap_or(T::Any)),
                Box::new(val.unwrap_or(T::Any)),
            )
        }

        Expr::Compare { first, rest } => {
            infer(first, env, out);
            for (_, e) in rest {
                infer(e, env, out);
            }
            T::Bool
        }
        Expr::Conditional { condition, then_val, else_val } => {
            infer(condition, env, out);
            let a = infer(then_val, env, out);
            let b = infer(else_val, env, out);
            a.join(&b)
        }
        Expr::UnaryOp { operator, operand } => {
            let inner = infer(operand, env, out);
            match operator {
                Operator::Not => T::Bool,
                Operator::BitNot => {
                    warn_unless(&inner, &T::Int, "'~' expects int", out);
                    T::Int
                }
                _ => inner,
            }
        }
        Expr::BinaryOp { left, operator, right } => {
            let l = infer(left, env, out);
            let r = infer(right, env, out);
            binary_result(operator, &l, &r, out)
        }

        Expr::Index { array, index } => {
            let container = infer(array, env, out);
            infer(index, env, out);
            match &container {
                T::List(t) | T::Set(t) => (**t).clone(),
                T::Dict(_, v) => (**v).clone(),
                T::Str => T::Str,
                _ => T::Any,
            }
        }
        Expr::Slice { array, start, end, step } => {
            let container = infer(array, env, out);
            for bound in [start, end, step].into_iter().flatten() {
                let b = infer(bound, env, out);
                warn_unless(&b, &T::Int, "slice bounds must be int", out);
            }
            match container {
                T::Str => T::Str,
                other => other,
            }
        }
        Expr::Comprehension { kind, element, value, iterable, condition, variable } => {
            // The loop variable is in scope for the element and the condition.
            let seq = infer(iterable, env, out);
            let mut inner = env.clone();
            inner.set(variable, element_of(&seq));
            if let Some(c) = condition {
                infer(c, &inner, out);
            }
            let elem = infer(element, &inner, out);
            match kind {
                crate::ast::CompKind::List => T::List(Box::new(elem)),
                crate::ast::CompKind::Set => T::Set(Box::new(elem)),
                crate::ast::CompKind::Dict => {
                    let v = value
                        .as_ref()
                        .map(|v| infer(v, &inner, out))
                        .unwrap_or(T::Any);
                    T::Dict(Box::new(elem), Box::new(v))
                }
            }
        }

        Expr::Call { callee, arguments, keywords } => {
            let callee_ty = infer(callee, env, out);
            let args: Vec<BlazeType> = arguments.iter().map(|a| infer(a, env, out)).collect();
            for (_, v) in keywords {
                infer(v, env, out);
            }

            if let T::Func(params, ret) = &callee_ty {
                let name = match &**callee {
                    Expr::Variable(n) => n.clone(),
                    _ => "call".to_string(),
                };
                // Only flag arity when there are no keywords and no vararg
                // involvement to account for; otherwise the count is not the
                // whole story.
                let (required, max) = env
                    .arity
                    .get(&name)
                    .copied()
                    .unwrap_or((0, None));
                let too_few = args.len() < required;
                let too_many = max.is_some_and(|m| args.len() > m);
                if keywords.is_empty() && (too_few || too_many) {
                    let expected = match max {
                        Some(m) if m == required => format!("{}", required),
                        Some(m) => format!("{} to {}", required, m),
                        None => format!("at least {}", required),
                    };
                    out.push(Warning {
                        message: format!(
                            "{} takes {} argument(s) but {} given",
                            name,
                            expected,
                            args.len()
                        ),
                    });
                } else {
                    for (i, (actual, expected)) in args.iter().zip(params).enumerate() {
                        if !actual.consistent_with(expected) {
                            out.push(Warning {
                                message: format!(
                                    "{}: argument {} is {} but {} expected",
                                    name,
                                    i + 1,
                                    actual.render(),
                                    expected.render()
                                ),
                            });
                        }
                    }
                }
                return (**ret).clone();
            }
            T::Any
        }
        Expr::Instantiate { class_name, arguments, keywords } => {
            for a in arguments {
                infer(a, env, out);
            }
            for (_, v) in keywords {
                infer(v, env, out);
            }
            if !env.classes.contains(class_name) {
                // Could be imported, so this is not reported.
                return T::Any;
            }
            T::Custom(class_name.clone())
        }

        // Field types are not modelled, so a property is unknown.
        Expr::PropertyAccess { obj, .. } => {
            infer(obj, env, out);
            T::Any
        }
        Expr::Super => T::Any,
    }
}

fn join_all(items: &[Expr], env: &Env, out: &mut Vec<Warning>) -> BlazeType {
    let mut result: Option<BlazeType> = None;
    for item in items {
        let t = infer(item, env, out);
        result = Some(match result {
            Some(existing) => existing.join(&t),
            None => t,
        });
    }
    result.unwrap_or(BlazeType::Any)
}

fn warn_unless(actual: &BlazeType, expected: &BlazeType, context: &str, out: &mut Vec<Warning>) {
    if !actual.consistent_with(expected) {
        out.push(Warning {
            message: format!("{}, got {}", context, actual.render()),
        });
    }
}

/// The result type of a binary operator, reporting operands that cannot work.
/// Whether an operator should be read as set algebra: one side is definitely a
/// set and the other is not something else. `Any` counts, so `{1} | set()`
/// passes even though a builtin's return type is not inferred yet.
fn is_setwise(l: &BlazeType, r: &BlazeType) -> bool {
    use BlazeType as T;
    let setlike = |t: &T| matches!(t, T::Set(_) | T::Any);
    (matches!(l, T::Set(_)) || matches!(r, T::Set(_))) && setlike(l) && setlike(r)
}

/// `sequence * count`, in either order. A bare `Any` on the sequence side is not
/// enough on its own -- `x * 2` where `x` is unknown should still be read as
/// arithmetic, so that a genuine mistake is still reported.
fn is_repetition(l: &BlazeType, r: &BlazeType) -> bool {
    use BlazeType as T;
    let sequence = |t: &T| matches!(t, T::Str | T::List(_) | T::Tuple(_));
    let count = |t: &T| matches!(t, T::Int | T::Bool | T::Any);
    (sequence(l) && count(r)) || (sequence(r) && count(l))
}

/// Repetition yields the sequence's own type.
fn repeated(l: &BlazeType, r: &BlazeType) -> BlazeType {
    use BlazeType as T;
    let sequence = |t: &BlazeType| matches!(t, T::Str | T::List(_) | T::Tuple(_));
    if sequence(l) {
        l.clone()
    } else {
        r.clone()
    }
}

/// The element type of a set operation's result, keeping whichever side is
/// concrete.
fn set_result(l: &BlazeType, r: &BlazeType) -> BlazeType {
    use BlazeType as T;
    match (l, r) {
        (T::Set(a), T::Set(b)) => T::Set(Box::new(a.join(b))),
        (T::Set(a), _) | (_, T::Set(a)) => T::Set(a.clone()),
        _ => T::Any,
    }
}

fn binary_result(
    op: &Operator,
    l: &BlazeType,
    r: &BlazeType,
    out: &mut Vec<Warning>,
) -> BlazeType {
    use BlazeType as T;
    use Operator::*;

    let numeric = |out: &mut Vec<Warning>| -> BlazeType {
        // A user class may overload the operator, so `Custom` is not evidence
        // of a mistake.
        // `Bool` counts: a bool is the integer 0 or 1 throughout the language,
        // so `true + 1` is 2 rather than a mistake.
        let ok = |t: &BlazeType| matches!(t, T::Int | T::Float | T::Bool | T::Any | T::Custom(_));
        if !ok(l) || !ok(r) {
            out.push(Warning {
                message: format!(
                    "'{}' expects numbers, got {} and {}",
                    render_op(op),
                    l.render(),
                    r.render()
                ),
            });
            return T::Any;
        }
        match (l, r) {
            (T::Any, _) | (_, T::Any) => T::Any,
            (T::Float, _) | (_, T::Float) => T::Float,
            _ => T::Int,
        }
    };

    match op {
        Add => match (l, r) {
            // `+` is also concatenation, for strings and for sequences.
            (T::Str, T::Str) => T::Str,
            (T::List(a), T::List(b)) => T::List(Box::new(a.join(b))),
            (T::Any, _) | (_, T::Any) => T::Any,
            (T::Custom(_), _) | (_, T::Custom(_)) => T::Any,
            (T::Str, other) | (other, T::Str) => {
                out.push(Warning {
                    message: format!("cannot add str and {}", other.render()),
                });
                T::Any
            }
            _ => numeric(out),
        },
        // `a - b` on two sets is difference, so `-` is not purely numeric. An
        // `Any` on either side has to be tolerated: `{1} - set()` is fine, and
        // the return type of a builtin call is not yet inferred.
        Sub if is_setwise(l, r) => set_result(l, r),
        // `*` is also repetition: `"-" * width`, `[0] * n`. Either order, as in
        // Python, and the sequence type is what comes back.
        Mul if is_repetition(l, r) => repeated(l, r),
        Sub | Mul | Div | FloorDiv | Mod | Pow => numeric(out),
        // `|`, `&`, and `^` are the set algebra when either side is a set. The
        // shifts are integer-only whatever the operands.
        BitAnd | BitOr | BitXor if is_setwise(l, r) => set_result(l, r),
        BitAnd | BitOr | BitXor | Shl | Shr => {
            let ok = |t: &BlazeType| matches!(t, T::Int | T::Any);
            if !ok(l) || !ok(r) {
                out.push(Warning {
                    message: format!(
                        "'{}' expects {} operands, got {} and {}",
                        render_op(op),
                        if matches!(op, Shl | Shr) { "int" } else { "int or set" },
                        l.render(),
                        r.render()
                    ),
                });
            }
            T::Int
        }
        Eq | NotEq | Gt | Lt | LessEq | GreaterEq | And | Or | In | NotIn | Is | IsNot => T::Bool,
        Not | Neg | BitNot => T::Any,
    }
}

fn render_op(op: &Operator) -> &'static str {
    use Operator::*;
    match op {
        Add => "+", Sub => "-", Mul => "*", Div => "/", FloorDiv => "//",
        Mod => "%", Pow => "**", BitAnd => "&", BitOr => "|", BitXor => "^",
        Shl => "<<", Shr => ">>", _ => "operator",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse a snippet and return the checker's findings.
    fn warnings_for(src: &str) -> Vec<String> {
        use chumsky::{Parser, Stream};
        use logos::Logos;
        let tokens = crate::lexer::Token::lexer(src)
            .spanned()
            .filter_map(|(t, sp)| t.ok().map(|tok| (tok, sp)));
        let stream = Stream::from_iter(src.len()..src.len(), tokens);
        let program = crate::parser::program_parser()
            .parse(stream)
            .expect("snippet must parse");
        collect_warnings(&program)
            .into_iter()
            .map(|w| w.message)
            .collect()
    }

    #[test]
    fn annotation_mismatch_is_reported() {
        let w = warnings_for("x: int = \"hello\"
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("declared int but assigned str"), "{:?}", w);
    }

    #[test]
    fn both_annotation_forms_are_understood() {
        assert_eq!(warnings_for("x: int = 1
").len(), 0);
        assert_eq!(warnings_for("x (int) = 1
").len(), 0);
        assert_eq!(warnings_for("x (int) = \"s\"
").len(), 1);
    }

    #[test]
    fn unannotated_code_is_silent() {
        // Strict inference still must not invent complaints about code that
        // never claimed a type.
        let w = warnings_for("a = 1
b = \"s\"
c = a
d = [1, 2]
");
        assert!(w.is_empty(), "{:?}", w);
    }

    #[test]
    fn defaults_and_varargs_do_not_trip_the_arity_check() {
        // A bare parameter count is the wrong thing to compare against; this
        // was the checker's first crop of false positives.
        let w = warnings_for(
            "def f(a, b = 2, *rest) { return a }
f(1)
f(1, 2)
f(1, 2, 3, 4)
",
        );
        assert!(w.is_empty(), "{:?}", w);
    }

    #[test]
    fn too_few_arguments_is_reported() {
        let w = warnings_for("def f(a, b) { return a }
f(1)
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("takes 2"), "{:?}", w);
    }

    #[test]
    fn a_class_that_overloads_an_operator_is_not_flagged() {
        // `Custom` says nothing about whether arithmetic is valid.
        let w = warnings_for(
            "class V { def __add__(self, o) { return o } }
a = new V()
b = new V()
c = a + b
",
        );
        assert!(w.is_empty(), "{:?}", w);
    }

    #[test]
    fn return_type_is_checked_against_declaration() {
        let w = warnings_for("def f() -> int { return \"s\" }
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("declared to return int"), "{:?}", w);
    }

    #[test]
    fn container_element_types_are_checked_structurally() {
        assert_eq!(warnings_for("x: list[int] = [1, 2]
").len(), 0);
        assert_eq!(warnings_for("x: list[int] = [\"a\"]
").len(), 1);
        // A mixed list joins to `any`, which is consistent with anything.
        assert_eq!(warnings_for("x: list[int] = [1, \"a\"]
").len(), 0);
    }

    #[test]
    fn argument_types_are_checked_at_call_sites() {
        let w = warnings_for("def f(a: int) { return a }
f(\"s\")
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("argument 1 is str"), "{:?}", w);
    }

    #[test]
    fn a_loop_variable_takes_the_element_type() {
        let w = warnings_for("xs: list[str] = [\"a\"]
for s in xs { y: int = s }
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("declared int but assigned str"), "{:?}", w);
    }

    #[test]
    fn any_is_consistent_in_both_directions() {
        assert!(BlazeType::Any.consistent_with(&BlazeType::Int));
        assert!(BlazeType::Int.consistent_with(&BlazeType::Any));
    }

    #[test]
    fn consistency_is_not_transitive() {
        // This is the whole point of gradual typing: unannotated code passes
        // through without unifying the types on either side of it.
        assert!(BlazeType::Int.consistent_with(&BlazeType::Any));
        assert!(BlazeType::Any.consistent_with(&BlazeType::Str));
        assert!(!BlazeType::Int.consistent_with(&BlazeType::Str));
    }

    #[test]
    fn int_widens_to_float_but_not_back() {
        assert!(BlazeType::Int.consistent_with(&BlazeType::Float));
        assert!(!BlazeType::Float.consistent_with(&BlazeType::Int));
    }

    #[test]
    fn compound_types_compare_structurally() {
        let list_int = BlazeType::List(Box::new(BlazeType::Int));
        let list_str = BlazeType::List(Box::new(BlazeType::Str));
        let list_any = BlazeType::List(Box::new(BlazeType::Any));
        assert!(list_int.consistent_with(&list_int));
        assert!(!list_int.consistent_with(&list_str));
        assert!(list_int.consistent_with(&list_any));
    }

    #[test]
    fn join_falls_back_to_any_rather_than_inventing_a_union() {
        assert_eq!(BlazeType::Int.join(&BlazeType::Float), BlazeType::Float);
        assert_eq!(BlazeType::Int.join(&BlazeType::Str), BlazeType::Any);
    }
}
