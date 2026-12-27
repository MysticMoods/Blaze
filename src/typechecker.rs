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
    /// Byte range of the innermost statement the finding was made in.
    ///
    /// Statement-level, not expression-level: expressions carry no spans, and
    /// every warning is raised from inside some statement. `check_body` fills
    /// it in on the way out, innermost first, so the sites that raise warnings
    /// never have to know where they are.
    pub span: Option<std::ops::Range<usize>>,
}

/// How a name on an instance is reached. The three behave differently at a call
/// site, which is the whole reason to keep them apart.
#[derive(Clone, Debug)]
enum Member {
    /// A stored attribute: `self.x = 1`, or a class-level `x = 0`.
    Field(BlazeType),
    /// `@property`: reading the attribute *calls* the method, so the member's
    /// type is the method's return type rather than a function.
    Property(BlazeType),
    /// An ordinary method. `self` is already removed from the signature.
    Method(BlazeType, (usize, Option<usize>)),
}

impl Member {
    /// What the expression `obj.name` evaluates to.
    fn value_type(&self) -> BlazeType {
        match self {
            Member::Field(t) | Member::Property(t) => t.clone(),
            Member::Method(t, _) => t.clone(),
        }
    }
}

/// The shape of a class: what its instances carry and what can be called on
/// them.
///
/// Built for every class before any body is checked, so a method may refer to
/// one defined later and a class may refer to another declared after it.
#[derive(Clone, Default, Debug)]
struct ClassInfo {
    bases: Vec<String>,
    fields: HashMap<String, BlazeType>,
    properties: HashMap<String, BlazeType>,
    methods: HashMap<String, (BlazeType, (usize, Option<usize>))>,
    /// Names a `@x.setter` covers, so assigning to one is not read as inventing
    /// a field.
    setters: Vec<String>,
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
    classes: HashMap<String, ClassInfo>,
    enums: HashMap<String, Vec<(String, Vec<BlazeType>)>>,
    externs: std::collections::HashSet<String>,
    immut_globals: std::collections::HashSet<String>,
    /// Declared return type of the function being checked, if any.
    ret: Option<BlazeType>,
    /// Whether the checker is currently inside an `unsafe { ... }` block.
    in_unsafe: bool,
    in_function: bool,
}

impl Env {
    /// Resolve `name` on `class`, walking base classes in declaration order.
    ///
    /// Depth-first rather than a C3 linearization: the runtime uses C3, but the
    /// two differ only in which of several *equally named* members wins, and
    /// their types are almost always the same. Getting a warning's type slightly
    /// wrong is cheaper than a second MRO implementation drifting from the real
    /// one in `vm.rs`.
    fn member_of(&self, class: &str, name: &str) -> Option<Member> {
        self.member_seen(class, name, &mut Vec::new())
    }

    fn member_seen(&self, class: &str, name: &str, visited: &mut Vec<String>) -> Option<Member> {
        // A cyclic `extends` would otherwise recurse for ever. The runtime
        // degrades to a best-effort order for the same reason.
        if visited.iter().any(|c| c == class) {
            return None;
        }
        visited.push(class.to_string());

        let info = self.classes.get(class)?;
        if let Some(ty) = info.properties.get(name) {
            return Some(Member::Property(ty.clone()));
        }
        if let Some((ty, arity)) = info.methods.get(name) {
            return Some(Member::Method(ty.clone(), *arity));
        }
        if let Some(ty) = info.fields.get(name) {
            return Some(Member::Field(ty.clone()));
        }
        for base in &info.bases {
            if let Some(found) = self.member_seen(base, name, visited) {
                return Some(found);
            }
        }
        None
    }

    /// True when `name` has a `@name.setter` on this class or an ancestor.
    fn has_setter(&self, class: &str, name: &str) -> bool {
        self.setter_seen(class, name, &mut Vec::new())
    }

    fn setter_seen(&self, class: &str, name: &str, visited: &mut Vec<String>) -> bool {
        if visited.iter().any(|c| c == class) {
            return false;
        }
        visited.push(class.to_string());
        let Some(info) = self.classes.get(class) else {
            return false;
        };
        info.setters.iter().any(|s| s == name)
            || info.bases.iter().any(|b| self.setter_seen(b, name, visited))
    }

    /// True when the class, or one of its bases, is one the checker knows. A
    /// class that extends something imported is only partly visible, and
    /// reporting an unknown member on it would be guesswork.
    fn fully_known(&self, class: &str) -> bool {
        self.known_seen(class, &mut Vec::new())
    }

    fn known_seen(&self, class: &str, visited: &mut Vec<String>) -> bool {
        if visited.iter().any(|c| c == class) {
            return true;
        }
        visited.push(class.to_string());
        match self.classes.get(class) {
            Some(info) => info.bases.iter().all(|b| self.known_seen(b, visited)),
            None => false,
        }
    }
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

/// A hard check's failure, and where in the source it is.
///
/// It was a bare string, so an editor could only pin it to the top of the
/// file. Every hard check has a definition or statement in hand when it fails,
/// and that is where it now points.
#[derive(Debug)]
pub struct CheckError {
    pub message: String,
    pub span: Option<std::ops::Range<usize>>,
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Attach a location to a failure that did not know its own.
fn located(span: &std::ops::Range<usize>) -> impl Fn(String) -> CheckError + '_ {
    move |message| CheckError { message, span: Some(span.clone()) }
}

/// How strict the typechecker should be when validating a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckMode {
    /// Default VM/scripting mode: advisory warnings only, `Any` allowed.
    Advisory,
    /// Native AOT mode: type inconsistencies and `Any` in signatures are hard errors.
    Strict,
    /// Bare-metal (`@freestanding` / Arduino / OS kernel): `Strict` plus no GC/VM heap containers (`list`, `dict`, `set`, `str`).
    Freestanding,
}

/// Hard checks the compiler relies on. Anything advisory goes through
/// `collect_warnings` instead.
pub fn check_program(program: &Program) -> Result<(), CheckError> {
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
    for s in &program.structs {
        for method in &s.methods {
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
    for s in &program.structs {
        for method in &s.methods {
            check_function_suspensions(method)?;
        }
    }
    Ok(())
}

/// Validate a program under a specific strictness tier (`Advisory`, `Strict`, or `Freestanding`).
pub fn check_program_with_mode(program: &Program, mode: CheckMode) -> Result<(), Vec<CheckError>> {
    if let Err(e) = check_program(program) {
        return Err(vec![e]);
    }
    if mode == CheckMode::Advisory {
        return Ok(());
    }

    let mut errors = Vec::new();
    let check_ty = |ty: &BlazeType, what: &str, span: &std::ops::Range<usize>, errors: &mut Vec<CheckError>| {
        if ty.contains_any() {
            errors.push(CheckError {
                message: format!("{what} uses dynamic type 'any', which is forbidden in strict/freestanding mode"),
                span: Some(span.clone()),
            });
        }
        if mode == CheckMode::Freestanding && uses_hosted_heap(ty) {
            errors.push(CheckError {
                message: format!("{what} uses hosted heap type '{}', which is forbidden in freestanding mode", ty.render()),
                span: Some(span.clone()),
            });
        }
    };

    for func in &program.functions {
        for param in &func.params {
            check_ty(&param.ty, &format!("parameter '{}' of '{}'", param.name, func.name), &func.span, &mut errors);
        }
        if let Some(ret) = &func.return_type {
            check_ty(ret, &format!("return type of '{}'", func.name), &func.span, &mut errors);
        }
    }

    for class in &program.classes {
        for (name, ty, _) in &class.annotated {
            check_ty(ty, &format!("field '{}.{}'", class.name, name), &class.span, &mut errors);
        }
        for method in &class.methods {
            for param in &method.params {
                if param.name == "self" && matches!(param.ty, BlazeType::Any) {
                    continue;
                }
                check_ty(&param.ty, &format!("parameter '{}' of '{}.{}'", param.name, class.name, method.name), &method.span, &mut errors);
            }
            if let Some(ret) = &method.return_type {
                check_ty(ret, &format!("return type of '{}.{}'", class.name, method.name), &method.span, &mut errors);
            }
        }
    }

    for s in &program.structs {
        for (name, ty) in &s.fields {
            check_ty(ty, &format!("field '{}.{}'", s.name, name), &s.span, &mut errors);
        }
        for method in &s.methods {
            for param in &method.params {
                if param.name == "self" && matches!(param.ty, BlazeType::Any) {
                    continue;
                }
                check_ty(&param.ty, &format!("parameter '{}' of '{}.{}'", param.name, s.name, method.name), &method.span, &mut errors);
            }
            if let Some(ret) = &method.return_type {
                check_ty(ret, &format!("return type of '{}.{}'", s.name, method.name), &method.span, &mut errors);
            }
        }
    }

    for e in &program.enums {
        for (vname, payload_tys) in &e.variants {
            for (idx, p_ty) in payload_tys.iter().enumerate() {
                check_ty(p_ty, &format!("variant '{}.{}' payload {}", e.name, vname, idx), &e.span, &mut errors);
            }
        }
    }

    for g in &program.globals {
        check_ty(&g.ty, &format!("global '{}'", g.name), &g.span, &mut errors);
    }

    for ext in &program.externs {
        for p in &ext.params {
            check_ty(&p.ty, &format!("parameter '{}' of extern '{}'", p.name, ext.name), &ext.span, &mut errors);
        }
        if let Some(rt) = &ext.return_type {
            check_ty(rt, &format!("return type of extern '{}'", ext.name), &ext.span, &mut errors);
        }
    }

    for w in collect_warnings(program) {
        errors.push(CheckError {
            message: w.message,
            span: w.span,
        });
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn uses_hosted_heap(ty: &BlazeType) -> bool {
    use BlazeType::*;
    match ty {
        List(_) | Dict(_, _) | Set(_) | Str => true,
        Slice(inner) | Array(inner, _) => uses_hosted_heap(inner),
        Ptr { inner, .. } => uses_hosted_heap(inner),
        Tuple(ts) | Union(ts) => ts.iter().any(uses_hosted_heap),
        Func(ps, r) => ps.iter().any(uses_hosted_heap) || uses_hosted_heap(r),
        _ => false,
    }
}

fn check_function_suspensions(func: &FunctionDef) -> Result<(), CheckError> {
    check_suspensions(&func.body, func.is_async, &format!("'{}'", func.name))
}

/// Reject `await` outside a coroutine and `yield` inside one.
///
/// A nested `def` is *not* descended into here: it has its own asyncness, and
/// `check_program` reaches it through its own walk.
fn check_suspensions(body: &[Statement], is_async: bool, who: &str) -> Result<(), CheckError> {
    let mut found = (false, false);
    let mut at = (None, None);
    for stmt in body {
        walk_suspensions(stmt, &mut found, &mut at);
    }
    let (found_await, found_yield) = found;
    if found_await && !is_async {
        return Err(CheckError {
            message: format!(
                "'await' is only allowed inside an 'async def', and {} is not one",
                who
            ),
            span: at.0,
        });
    }
    if found_yield && is_async {
        return Err(CheckError {
            message: format!(
                "'yield' is not allowed inside an 'async def' ({}): a function is either a generator or a coroutine, not both",
                who
            ),
            span: at.1,
        });
    }
    Ok(())
}

/// Where the first `await` and the first `yield` were seen: the innermost
/// statement whose own expressions hold them.
type SuspensionSites = (Option<std::ops::Range<usize>>, Option<std::ops::Range<usize>>);

fn walk_suspensions(stmt: &Statement, found: &mut (bool, bool), at: &mut SuspensionSites) {
    let before = *found;
    crate::resolver::walk_statement_exprs(stmt, &mut |e| scan_suspensions(e, found));
    if let StatementNode::Match { arms, .. } = &stmt.node {
        for arm in arms {
            if let Some(guard) = &arm.guard {
                scan_suspensions(guard, found);
            }
        }
    }
    if found.0 && !before.0 && at.0.is_none() {
        at.0 = Some(stmt.span.clone());
    }
    if found.1 && !before.1 && at.1.is_none() {
        at.1 = Some(stmt.span.clone());
    }

    fn nested(body: &[Statement], found: &mut (bool, bool), at: &mut SuspensionSites) {
        for s in body {
            walk_suspensions(s, found, at);
        }
    }
    match &stmt.node {
        StatementNode::IfBlock { body, else_body, .. } => {
            nested(body, found, at);
            if let Some(body) = else_body {
                nested(body, found, at);
            }
        }
        StatementNode::WhileBlock { body, .. }
        | StatementNode::ForBlock { body, .. }
        | StatementNode::WithBlock { body, .. }
        | StatementNode::Unsafe { body } => nested(body, found, at),
        // Guards were scanned above, with the `match`'s own expressions.
        StatementNode::Match { arms, .. } => {
            for arm in arms {
                nested(&arm.body, found, at);
            }
        }
        StatementNode::TryCatch { try_body, catches, finally_body } => {
            nested(try_body, found, at);
            for clause in catches {
                nested(&clause.body, found, at);
            }
            if let Some(body) = finally_body {
                nested(body, found, at);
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
        // Its own function once hoisted (see lambda.rs), so a suspension
        // inside it does not belong to this one -- and none survives parsing.
        Expr::Lambda { .. } => {}
        Expr::NilCheck { value, .. } | Expr::OptionalChain(value) => go(value, found),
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
        | Expr::Bytes(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Variable(_)
        | Expr::Super => {}
        // `f(*await xs)` is legitimate, so the spread's operand is scanned like
        // any other subexpression.
        Expr::Spread { value, .. }
        | Expr::Walrus { value, .. }
        | Expr::AddressOf { target: value, .. }
        | Expr::Cast { value, .. } => go(value, found),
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
fn check_patterns(body: &[Statement]) -> Result<(), CheckError> {
    for stmt in body {
        match &stmt.node {
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    check_pattern_shape(&arm.pattern).map_err(located(&stmt.span))?;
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
            | StatementNode::WithBlock { body, .. }
            | StatementNode::Unsafe { body } => check_patterns(body)?,
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                check_patterns(try_body)?;
                for clause in catches {
                    check_patterns(&clause.body)?;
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
        Pattern::Enum { args, .. } => args.iter().collect(),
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
        Pattern::Enum { args, .. } => args.iter().flat_map(pattern_binding_list).collect(),
    }
}

/// Every type inconsistency the checker can find, in source order.
/// Read an annotation naming no class this program defines as `Any`: a type
/// variable (`T`), an alias (`Vector = List[float]`), an imported class, or a
/// protocol. The checker cannot know what any of those admit, and treating the
/// name as a class would report every correct use of it.
fn erase_unknown_types(program: &Program) -> Program {
    use std::collections::HashSet;
    let known: HashSet<String> = program
        .classes
        .iter()
        .map(|c| c.name.clone())
        .chain(program.structs.iter().map(|s| s.name.clone()))
        .chain(program.enums.iter().map(|e| e.name.clone()))
        .collect();

    fn ty(t: &mut BlazeType, known: &HashSet<String>) {
        match t {
            BlazeType::Custom(name) if !known.contains(name.as_str()) => *t = BlazeType::Any,
            BlazeType::List(inner) | BlazeType::Set(inner) | BlazeType::Slice(inner) | BlazeType::Array(inner, _) => {
                ty(inner, known)
            }
            BlazeType::Ptr { inner, .. } => ty(inner, known),
            BlazeType::Dict(k, v) => {
                ty(k, known);
                ty(v, known);
            }
            BlazeType::Tuple(items) => items.iter_mut().for_each(|i| ty(i, known)),
            BlazeType::Func(params, ret) => {
                params.iter_mut().for_each(|p| ty(p, known));
                ty(ret, known);
            }
            BlazeType::Union(members) => {
                members.iter_mut().for_each(|m| ty(m, known));
                // A union holding `Any` is `Any`; rebuilt, so the invariants hold.
                *t = if members.iter().any(|m| matches!(m, BlazeType::Any)) {
                    BlazeType::Any
                } else {
                    BlazeType::union(std::mem::take(members))
                };
            }
            _ => {}
        }
    }
    fn function(f: &mut FunctionDef, known: &HashSet<String>) {
        f.params.iter_mut().for_each(|p| ty(&mut p.ty, known));
        if let Some((_, t)) = &mut f.vararg {
            ty(t, known);
        }
        if let Some(t) = &mut f.return_type {
            ty(t, known);
        }
        body(&mut f.body, known);
    }
    fn body(statements: &mut [Statement], known: &HashSet<String>) {
        for stmt in statements {
            match &mut stmt.node {
                StatementNode::Assignment { types, .. } => types.iter_mut().flatten().for_each(|t| ty(t, known)),
                StatementNode::NestedFunction(f) => function(f, known),
                StatementNode::IfBlock { body: b, else_body, .. } => {
                    body(b, known);
                    if let Some(e) = else_body {
                        body(e, known);
                    }
                }
                StatementNode::WhileBlock { body: b, .. }
                | StatementNode::ForBlock { body: b, .. }
                | StatementNode::WithBlock { body: b, .. }
                | StatementNode::Unsafe { body: b } => body(b, known),
                StatementNode::TryCatch { try_body, catches, finally_body } => {
                    body(try_body, known);
                    catches.iter_mut().for_each(|c| body(&mut c.body, known));
                    if let Some(f) = finally_body {
                        body(f, known);
                    }
                }
                StatementNode::Match { arms, .. } => arms.iter_mut().for_each(|a| body(&mut a.body, known)),
                _ => {}
            }
        }
    }

    let mut program = program.clone();
    program.functions.iter_mut().for_each(|f| function(f, &known));
    for class in &mut program.classes {
        class.methods.iter_mut().for_each(|m| function(m, &known));
        body(&mut class.fields, &known);
    }
    for s in &mut program.structs {
        s.fields.iter_mut().for_each(|(_, t)| ty(t, &known));
        s.methods.iter_mut().for_each(|m| function(m, &known));
    }
    for e in &mut program.enums {
        e.variants
            .iter_mut()
            .for_each(|(_, ts)| ts.iter_mut().for_each(|t| ty(t, &known)));
    }
    for g in &mut program.globals {
        ty(&mut g.ty, &known);
    }
    for ext in &mut program.externs {
        for p in &mut ext.params {
            ty(&mut p.ty, &known);
        }
        if let Some(rt) = &mut ext.return_type {
            ty(rt, &known);
        }
    }
    body(&mut program.statements, &known);
    program
}

pub fn collect_warnings(program: &Program) -> Vec<Warning> {
    let erased = erase_unknown_types(program);
    let program = &erased;
    let mut env = Env::default();

    // Two passes: signatures first, so a call to a function defined later in
    // the file still checks against a real type.
    for func in &program.functions {
        env.funcs.insert(func.name.clone(), signature_of(func));
        env.arity.insert(func.name.clone(), arity_of(func));
    }
    for ext in &program.externs {
        let param_tys: Vec<BlazeType> = ext.params.iter().map(|p| p.ty.clone()).collect();
        let ret_ty = ext.return_type.clone().unwrap_or(BlazeType::Nil);
        let n = param_tys.len();
        env.funcs.insert(ext.name.clone(), BlazeType::Func(param_tys, Box::new(ret_ty)));
        env.arity.insert(ext.name.clone(), (n, Some(n)));
        env.externs.insert(ext.name.clone());
    }
    env.classes = build_classes(program, &env);
    for e in &program.enums {
        env.enums.insert(e.name.clone(), e.variants.clone());
    }

    let mut out = Vec::new();
    for g in &program.globals {
        let actual = infer(&g.value, &env, &mut out);
        if !is_constant(&g.value, &env) {
            out.push(Warning {
                span: Some(g.span.clone()),
                message: format!("global '{}' initializer must be a constant expression", g.name),
            });
        }
        let array_ok = match (&g.ty, &g.value) {
            (BlazeType::Array(_, n), Expr::Bytes(b)) => b.len() == *n,
            (BlazeType::Array(elem, n), value) => match array_items(value) {
                Some((items, len)) => {
                    len == *n
                        && (!matches!(**elem, BlazeType::Custom(_))
                            || items.iter().all(|i| infer(i, &env, &mut Vec::new()).consistent_with(elem)))
                }
                None => false,
            },
            _ => false,
        };
        if !array_ok && !actual.consistent_with(&g.ty) {
            out.push(Warning {
                span: Some(g.span.clone()),
                message: format!(
                    "global '{}' is declared {} but initialized with {}",
                    g.name,
                    g.ty.render(),
                    actual.render()
                ),
            });
        }
        env.set(&g.name, g.ty.clone());
        if g.is_const || !g.is_mut {
            env.immut_globals.insert(g.name.clone());
        }
    }
    let mut global = env.clone();
    check_body(&program.statements, &mut global, &mut out);

    for func in &program.functions {
        check_function(func, &env, None, &mut out);
    }
    for class in &program.classes {
        for method in &class.methods {
            check_function(method, &env, Some(&class.name), &mut out);
        }
    }
    for s in &program.structs {
        for method in &s.methods {
            check_function(method, &env, Some(&s.name), &mut out);
        }
    }
    let mut undef = crate::names::undefined_names(program);
    let known_structs_enums: std::collections::HashSet<&str> = program
        .structs
        .iter()
        .map(|s| s.name.as_str())
        .chain(program.enums.iter().map(|e| e.name.as_str()))
        .collect();
    undef.retain(|w| {
        if let Some(rest) = w.message.strip_prefix('\'') {
            if let Some((name, _)) = rest.split_once("' is not defined") {
                if matches!(
                    name,
                    "volatile_read"
                        | "volatile_write"
                        | "outb"
                        | "inb"
                        | "outw"
                        | "inw"
                        | "outl"
                        | "inl"
                        | "naked"
                        | "asm"
                        | "section"
                        | "export"
                        | "interrupt"
                        | "packed"
                        | "align"
                        | "c_import"
                        | "link"
                        | "wasm_import"
                        | "wasm_export"
                ) || known_structs_enums.contains(name)
                {
                    return false;
                }
            }
        }
        true
    });
    out.extend(undef);
    out.extend(crate::names::pointless_statements(program));
    out
}

/// Work out what every class carries, before any body is checked.
///
/// Two passes, and the second needs the first: a field's type often comes from
/// `self.x = other_method()`, which cannot be inferred until the method
/// signatures are known.
fn build_classes(program: &Program, base: &Env) -> HashMap<String, ClassInfo> {
    use crate::compiler::{classify_method_decorator, DecoratorRole, MethodKind};

    let mut classes: HashMap<String, ClassInfo> = HashMap::new();

    for class in &program.classes {
        let mut info = ClassInfo {
            bases: class.extends.clone(),
            ..Default::default()
        };

        // Class-level `name = <constant>`.
        for field in &class.fields {
            if let StatementNode::Assignment { names, types, values, .. } = &field.node {
                for ((name, declared), value) in names.iter().zip(types).zip(values) {
                    let ty = match declared {
                        Some(t) => t.clone(),
                        None => infer(value, base, &mut Vec::new()),
                    };
                    info.fields.insert(name.clone(), ty);
                }
            }
        }

        for method in &class.methods {
            let mut kind = None;
            let mut is_setter = false;
            for decorator in &method.decorators {
                match classify_method_decorator(decorator, &method.name) {
                    Ok(DecoratorRole::Kind(k)) => kind = Some(k),
                    Ok(DecoratorRole::Setter) => is_setter = true,
                    // Anything unrecognised is a hard error raised elsewhere;
                    // here it simply leaves the method ordinary.
                    Err(_) => {}
                }
            }

            if is_setter {
                info.setters.push(method.name.clone());
                continue;
            }

            let returns = method.return_type.clone().unwrap_or(BlazeType::Any);
            match kind {
                Some(MethodKind::Property) => {
                    info.properties.insert(method.name.clone(), returns);
                }
                // A static or class method is reached through the class, and
                // binds no receiver, so its signature keeps every parameter.
                Some(MethodKind::Static) => {
                    info.methods
                        .insert(method.name.clone(), (signature_of(method), arity_of(method)));
                }
                Some(MethodKind::Class) | None => {
                    info.methods
                        .insert(method.name.clone(), (bound_signature(method), bound_arity(method)));
                }
            }
        }

        classes.insert(class.name.clone(), info);
    }

    for s in &program.structs {
        let mut info = ClassInfo::default();
        for (fname, fty) in &s.fields {
            info.fields.insert(fname.clone(), fty.clone());
        }
        for method in &s.methods {
            info.methods
                .insert(method.name.clone(), (bound_signature(method), bound_arity(method)));
        }
        if !info.methods.contains_key("init") {
            let field_types: Vec<BlazeType> = s.fields.iter().map(|(_, ty)| ty.clone()).collect();
            let n = field_types.len();
            info.methods.insert(
                "init".to_string(),
                (BlazeType::Func(field_types, Box::new(BlazeType::Nil)), (n, Some(n))),
            );
        }
        classes.insert(s.name.clone(), info);
    }

    for e in &program.enums {
        let mut info = ClassInfo::default();
        info.fields.insert("tag".to_string(), BlazeType::I32);
        classes.insert(e.name.clone(), info);
    }

    // Second pass: every `<something>.x = ...` in the program tells us that `x`
    // exists on whatever class that something is. Blaze has no field
    // declarations, so an assignment *is* the declaration -- and that is true
    // whether it happens in `init`, in another method, or from outside the class
    // entirely, which Blaze permits and Python does too.
    let mut env = base.clone();
    env.classes = classes.clone();

    // Kept apart on purpose. A class's own methods are the authority on what its
    // fields hold; an assignment from outside may only *introduce* a name it
    // does not already have. Merging the two would let `r.w = "oops"` widen `w`
    // to `Any` and so silence the very warning it should raise.
    let mut discovered: HashMap<String, HashMap<String, BlazeType>> = HashMap::new();
    let mut external: HashMap<String, HashMap<String, BlazeType>> = HashMap::new();

    for class in &program.classes {
        for method in &class.methods {
            let mut scope = env.clone();
            scope.vars.clear();
            // Whatever the first parameter is called, it is the instance.
            if let Some(receiver) = method.params.first() {
                scope.set(&receiver.name, BlazeType::Custom(class.name.clone()));
            }
            for param in &method.params {
                if matches!(param.ty, BlazeType::Any) && Some(&param.name) == method.params.first().map(|p| &p.name) {
                    continue;
                }
                scope.set(&param.name, param.ty.clone());
            }
            if let Some(kwarg) = &method.kwarg {
                scope.set(kwarg, BlazeType::Dict(Box::new(BlazeType::Str), Box::new(BlazeType::Any)));
            }
            if let Some((vararg, _)) = &method.vararg {
                scope.set(vararg, BlazeType::List(Box::new(BlazeType::Any)));
            }
            collect_assigned_fields(&method.body, &mut scope, &mut discovered);
        }
    }

    for func in &program.functions {
        let mut scope = env.clone();
        scope.vars.clear();
        for param in &func.params {
            scope.set(&param.name, param.ty.clone());
        }
        collect_assigned_fields(&func.body, &mut scope, &mut external);
    }

    let mut top = env.clone();
    collect_assigned_fields(&program.statements, &mut top, &mut external);

    for source in [discovered, external] {
        for (class, fields) in source {
            if let Some(info) = classes.get_mut(&class) {
                for (name, ty) in fields {
                    match info.fields.get(&name) {
                        // `x = nil`, whether in the class body or in `init`, is
                        // how a language with no field declarations declares an
                        // optional field. It says the field may be absent, not
                        // that it is always nil, so whatever is stored later is
                        // the other half of the type. Without this, every
                        // `node.next = other` on a nil-initialized field reads
                        // as a type error.
                        //
                        // This is the one case where an assignment from *outside*
                        // the class may widen a field, and it is safe for the
                        // reason the general rule is not: the result is `T?`
                        // rather than `Any`, so a later assignment of an
                        // unrelated type is still reported.
                        Some(BlazeType::Nil) if ty != BlazeType::Nil => {
                            info.fields.insert(name, BlazeType::optional(ty));
                        }
                        // Otherwise a class-level initializer already said what
                        // this is; an assignment only adds what was not declared.
                        Some(_) => {}
                        None => {
                            info.fields.insert(name, ty);
                        }
                    }
                }
            }
        }
    }

    classes
}

/// Walk a body for `obj.x = ...`, learning both that `x` exists on `obj`'s class
/// and what it holds. Assignments in branches count: a field set only inside an
/// `if` is still a field.
fn collect_assigned_fields(
    body: &[Statement],
    scope: &mut Env,
    found: &mut HashMap<String, HashMap<String, BlazeType>>,
) {
    for stmt in body {
        match &stmt.node {
            StatementNode::SetProperty { obj, property, value } => {
                // `C.x = v` on the class itself introduces a class attribute,
                // which every instance then reads.
                let receiver = match obj {
                    Expr::Variable(name)
                        if !scope.vars.contains_key(name) && scope.classes.contains_key(name) =>
                    {
                        BlazeType::Custom(name.clone())
                    }
                    _ => infer(obj, scope, &mut Vec::new()),
                };
                if let BlazeType::Custom(class) = receiver {
                    let ty = infer(value, scope, &mut Vec::new());
                    let fields = found.entry(class).or_default();
                    // Two assignments of different types widen to their join,
                    // which is `Any` unless they agree -- the honest answer.
                    let merged = match fields.get(property) {
                        Some(existing) => existing.join(&ty),
                        None => ty,
                    };
                    fields.insert(property.clone(), merged);
                }
            }
            // A local binding inside the body can feed the next `self.x = local`,
            // so ordinary assignments are tracked too.
            StatementNode::Assignment { names, types, values, .. } if names.len() == values.len() => {
                for ((name, declared), value) in names.iter().zip(types).zip(values) {
                    let ty = match declared {
                        Some(t) => t.clone(),
                        None => infer(value, scope, &mut Vec::new()),
                    };
                    scope.set(name, ty);
                }
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_assigned_fields(body, scope, found);
                if let Some(other) = else_body {
                    collect_assigned_fields(other, scope, found);
                }
            }
            StatementNode::WhileBlock { body, .. }
            | StatementNode::ForBlock { body, .. }
            | StatementNode::WithBlock { body, .. }
            | StatementNode::Unsafe { body } => collect_assigned_fields(body, scope, found),
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                collect_assigned_fields(try_body, scope, found);
                for clause in catches {
                    collect_assigned_fields(&clause.body, scope, found);
                }
                if let Some(body) = finally_body {
                    collect_assigned_fields(body, scope, found);
                }
            }
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    collect_assigned_fields(&arm.body, scope, found);
                }
            }
            _ => {}
        }
    }
}

/// A method's signature as seen through an instance: `self` already bound.
fn bound_signature(method: &FunctionDef) -> BlazeType {
    BlazeType::Func(
        method.params.iter().skip(1).map(|p| p.ty.clone()).collect(),
        Box::new(method.return_type.clone().unwrap_or(BlazeType::Any)),
    )
}

fn bound_arity(method: &FunctionDef) -> (usize, Option<usize>) {
    let (required, max) = arity_of(method);
    (required.saturating_sub(1), max.map(|m| m.saturating_sub(1)))
}

/// How many arguments a call may supply: `(required, maximum)`. A vararg means
/// no maximum; a default makes a parameter optional.
fn arity_of(func: &FunctionDef) -> (usize, Option<usize>) {
    let required = func.params.iter().filter(|p| p.default.is_none()).count();
    // Keyword-only parameters count towards what is required (the arity check
    // runs only on calls with no keywords) but never towards what a position
    // can fill.
    let max = if func.vararg.is_some() {
        None
    } else {
        Some(func.params.len() - func.kwonly)
    };
    (required, max)
}

fn signature_of(func: &FunctionDef) -> BlazeType {
    BlazeType::Func(
        func.params.iter().map(|p| p.ty.clone()).collect(),
        Box::new(func.return_type.clone().unwrap_or(BlazeType::Any)),
    )
}

/// `owner` is the class a method belongs to, which is what gives `self` a type
/// and so makes every `self.x` inside the body checkable.
fn check_function(
    func: &FunctionDef,
    outer: &Env,
    owner: Option<&str>,
    out: &mut Vec<Warning>,
) {
    let mut env = outer.clone();
    env.vars.clear();
    if let Some(class) = owner {
        // The receiver is positional and conventionally named `self`, but the
        // name is the author's; whatever the first parameter is called, it is
        // the instance. A `@staticmethod` has no receiver, so its first
        // parameter is an ordinary one.
        let is_static = func.decorators.iter().any(|d| {
            matches!(
                crate::compiler::classify_method_decorator(d, &func.name),
                Ok(crate::compiler::DecoratorRole::Kind(crate::compiler::MethodKind::Static))
            )
        });
        if !is_static {
            if let Some(receiver) = func.params.first() {
                env.set(&receiver.name, BlazeType::Custom(class.to_string()));
            }
        }
    }
    for param in &func.params {
        // Set after the receiver so an explicit annotation still wins, but skip
        // re-binding the receiver to `Any` when it carries none.
        let is_receiver =
            owner.is_some() && func.params.first().map(|p| &p.name) == Some(&param.name);
        if is_receiver && matches!(param.ty, BlazeType::Any) {
            continue;
        }
        env.set(&param.name, param.ty.clone());
    }
    if let Some(kwarg) = &func.kwarg {
        env.set(kwarg, BlazeType::Dict(Box::new(BlazeType::Str), Box::new(BlazeType::Any)));
    }
    if let Some((vararg, _)) = &func.vararg {
        env.set(vararg, BlazeType::List(Box::new(BlazeType::Any)));
    }
    env.ret = func.return_type.clone();
    env.in_function = true;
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
fn check_method_decorators(class: &ClassDef) -> Result<(), CheckError> {
    for method in &class.methods {
        check_one_method_decorators(class, method).map_err(located(&method.span))?;
    }
    Ok(())
}

fn check_one_method_decorators(class: &ClassDef, method: &FunctionDef) -> Result<(), String> {
    {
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
        if let (true, Some(kind)) = (is_setter, &seen_kind) {
            return Err(format!(
                "In class '{}': '{}' cannot be both a setter and {:?}",
                class.name, method.name, kind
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

fn check_class_fields(class: &ClassDef) -> Result<(), CheckError> {
    for stmt in &class.fields {
        check_class_field(class, stmt).map_err(located(&stmt.span))?;
    }
    Ok(())
}

fn check_class_field(class: &ClassDef, stmt: &Statement) -> Result<(), String> {
    {
        match &stmt.node {
            StatementNode::Assignment { names, values, .. } => {
                for (name, value) in names.iter().zip(values.iter()) {
                    if !is_constant(value, &Env::default()) {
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

/// The items of a fixed array's initial value, and how many elements they make.
fn array_items(value: &Expr) -> Option<(&[Expr], usize)> {
    match value {
        Expr::List(items) => Some((items, items.len())),
        _ => crate::kernel_rules::repeated_list(value).map(|(items, count)| (items, items.len() * count)),
    }
}

fn is_constant(expr: &Expr, env: &Env) -> bool {
    let all = |items: &[Expr]| items.iter().all(|e| is_constant(e, env));
    match expr {
        Expr::Int(_) | Expr::Float(_) | Expr::String(_) | Expr::Bytes(_) | Expr::Bool(_) | Expr::Nil => true,
        Expr::UnaryOp { operand, .. } | Expr::Cast { value: operand, .. } => is_constant(operand, env),
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => all(items),
        Expr::BinaryOp { left, right, .. } => is_constant(left, env) && is_constant(right, env),
        // A struct built from constants is one too.
        Expr::Instantiate { class_name, arguments, keywords } => {
            keywords.is_empty() && env.classes.contains_key(class_name) && all(arguments)
        }
        Expr::Call { callee, arguments, keywords } => {
            keywords.is_empty()
                && matches!(&**callee, Expr::Variable(n) if env.classes.contains_key(n))
                && all(arguments)
        }
        _ => false,
    }
}

fn check_body(statements: &[Statement], env: &mut Env, out: &mut Vec<Warning>) {
    for stmt in statements {
        let first = out.len();
        check_statement(stmt, env, out);
        // A nested body has already stamped its own statements' warnings, so
        // only those raised directly by this statement are still unplaced.
        for warning in &mut out[first..] {
            warning.span.get_or_insert_with(|| stmt.span.clone());
        }
    }
}

fn check_statement(stmt: &Statement, env: &mut Env, out: &mut Vec<Warning>) {
    match &stmt.node {
        StatementNode::Assignment { names, types, values, star } => {
            // Destructuring spreads one value over several names; element types
            // are not tracked through it yet. A starred name is always a list.
            if names.len() != values.len() {
                for (i, name) in names.iter().enumerate() {
                    let ty = if *star == Some(i) {
                        BlazeType::List(Box::new(BlazeType::Any))
                    } else {
                        BlazeType::Any
                    };
                    env.set(name, ty);
                }
                for value in values {
                    infer(value, env, out);
                }
                return;
            }
            for ((name, declared), value) in names.iter().zip(types).zip(values) {
                // `NAME: type = ...` inside a function makes a local of its own.
                if env.in_function && declared.is_some() {
                    env.immut_globals.remove(name);
                }
                if env.immut_globals.contains(name) {
                    out.push(Warning {
                        span: None,
                        message: format!("cannot reassign immutable const/static '{}'", name),
                    });
                }
                let actual = infer(value, env, out);
                match declared {
                    Some(expected) => {
                        let list_init_ok = match (expected, value) {
                            (BlazeType::Array(elem_ty, len), value) if array_items(value).is_some() => {
                                let (items, count) = array_items(value).unwrap_or_default();
                                if count != *len {
                                    out.push(Warning {
                                        span: None,
                                        message: format!(
                                            "'{}' expects {} element(s) for {}, got {}",
                                            name,
                                            len,
                                            expected.render(),
                                            count
                                        ),
                                    });
                                }
                                for item in items {
                                    let it = infer(item, env, &mut Vec::new());
                                    if !it.consistent_with(elem_ty) {
                                        out.push(Warning {
                                            span: None,
                                            message: format!(
                                                "'{}' element expects {} but got {}",
                                                name,
                                                elem_ty.render(),
                                                it.render()
                                            ),
                                        });
                                    }
                                }
                                true
                            }
                            (BlazeType::Slice(elem_ty), Expr::List(items)) => {
                                for item in items {
                                    let it = infer(item, env, &mut Vec::new());
                                    if !it.consistent_with(elem_ty) {
                                        out.push(Warning {
                                            span: None,
                                            message: format!(
                                                "'{}' slice element expects {} but got {}",
                                                name,
                                                elem_ty.render(),
                                                it.render()
                                            ),
                                        });
                                    }
                                }
                                true
                            }
                            (
                                BlazeType::Slice(elem_ty),
                                Expr::Comprehension {
                                    kind: crate::ast::CompKind::List,
                                    element,
                                    variable,
                                    ..
                                },
                            ) => {
                                let prev = env.vars.insert(variable.clone(), BlazeType::Int);
                                let it = infer(element, env, &mut Vec::new());
                                match prev {
                                    Some(old) => { env.vars.insert(variable.clone(), old); }
                                    None => { env.vars.remove(variable); }
                                }
                                if !it.consistent_with(elem_ty) {
                                    out.push(Warning {
                                        span: None,
                                        message: format!(
                                            "'{}' slice element expects {} but got {}",
                                            name,
                                            elem_ty.render(),
                                            it.render()
                                        ),
                                    });
                                }
                                true
                            }
                            (
                                BlazeType::Slice(elem_ty),
                                Expr::BinaryOp {
                                    left,
                                    operator: Operator::Mul,
                                    right,
                                },
                            ) => {
                                let (list_expr, count_expr) = if matches!(&**left, Expr::List(_)) {
                                    (&**left, &**right)
                                } else {
                                    (&**right, &**left)
                                };
                                let count_ty = infer(count_expr, env, &mut Vec::new());
                                if let Expr::List(items) = list_expr {
                                    if count_ty.is_int() || matches!(count_ty, BlazeType::Any) {
                                        for item in items {
                                            let it = infer(item, env, &mut Vec::new());
                                            if !it.consistent_with(elem_ty) {
                                                out.push(Warning {
                                                    span: None,
                                                    message: format!(
                                                        "'{}' slice element expects {} but got {}",
                                                        name,
                                                        elem_ty.render(),
                                                        it.render()
                                                    ),
                                                });
                                            }
                                        }
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            }
                            _ => false,
                        };
                        if !list_init_ok && !actual.consistent_with(expected) {
                            out.push(Warning {
                                span: None,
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
                        span: None,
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
            let narrowed = narrowings(condition, env);

            let saved = refine(env, &narrowed.positive);
            check_body(body, env, out);
            unrefine(env, &narrowed.positive, saved);

            if let Some(e) = else_body {
                let saved = refine(env, &narrowed.negative);
                check_body(e, env, out);
                unrefine(env, &narrowed.negative, saved);
            }

            // The guard clause: `if x == nil { return }` means everything below
            // is reached only when the test failed, so the negative stays in
            // force rather than being undone with the branch.
            if else_body.is_none() && always_exits(body) {
                for (name, ty) in &narrowed.negative {
                    env.set(name, ty.clone());
                }
            }
        }
        StatementNode::WhileBlock { condition, body } => {
            infer(condition, env, out);
            let narrowed = narrowings(condition, env);
            let saved = refine(env, &narrowed.positive);
            check_body(body, env, out);
            unrefine(env, &narrowed.positive, saved);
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
        StatementNode::Unsafe { body } => {
            let prev = env.in_unsafe;
            env.in_unsafe = true;
            check_body(body, env, out);
            env.in_unsafe = prev;
        }
        StatementNode::Match { subject, arms } => {
            let subject_ty = infer(subject, env, out);
            for arm in arms {
                bind_pattern_types(&arm.pattern, &subject_ty, env, out);
                if let Some(guard) = &arm.guard {
                    infer(guard, env, out);
                }
                check_body(&arm.body, env, out);
            }
        }
        StatementNode::TryCatch { try_body, catches, finally_body } => {
            check_body(try_body, env, out);
            for clause in catches {
                env.set(&clause.name, BlazeType::Any);
                check_body(&clause.body, env, out);
            }
            if let Some(body) = finally_body {
                check_body(body, env, out);
            }
        }
        StatementNode::NestedFunction(func) => {
            env.set(&func.name, signature_of(func));
            env.arity.insert(func.name.clone(), arity_of(func));
            let snapshot = env.clone();
            check_function(func, &snapshot, None, out);
        }
        StatementNode::CompoundAssign { target, value, .. } => {
            if let Expr::Variable(name) = target {
                if env.immut_globals.contains(name) {
                    out.push(Warning {
                        span: None,
                        message: format!("cannot mutate immutable const/static '{}'", name),
                    });
                }
            }
            infer(target, env, out);
            infer(value, env, out);
        }
        StatementNode::SetProperty { obj, property, value } => {
            let raw_receiver = infer(obj, env, out);
            let actual = infer(value, env, out);
            let receiver = match &raw_receiver {
                BlazeType::Ptr { mutable, inner } => {
                    if !env.in_unsafe {
                        out.push(Warning {
                            span: None,
                            message: "writing through a raw pointer requires an 'unsafe { ... }' block".to_string(),
                        });
                    }
                    if !*mutable {
                        out.push(Warning {
                            span: None,
                            message: format!(
                                "cannot write through immutable pointer '{}'; use '*mut {}'",
                                raw_receiver.render(),
                                inner.render()
                            ),
                        });
                    }
                    (**inner).clone()
                }
                other => other.clone(),
            };
            if let BlazeType::Custom(class) = &receiver {
                match env.member_of(class, property) {
                    // Writing to a property needs a `@x.setter`. Without one the
                    // VM raises rather than quietly storing a field that would
                    // then shadow the getter for ever, so this is a real error
                    // caught early.
                    Some(Member::Property(_)) if !env.has_setter(class, property) => {
                        out.push(Warning {
                            span: None,
                            message: format!(
                                "'{}.{}' is a read-only property: it has no '@{}.setter'",
                                class, property, property
                            ),
                        });
                    }
                    Some(Member::Field(expected)) if !actual.consistent_with(&expected) => {
                        out.push(Warning {
                            span: None,
                            message: format!(
                                "'{}.{}' holds {} but is assigned {}",
                                class,
                                property,
                                expected.render(),
                                actual.render()
                            ),
                        });
                    }
                    _ => {}
                }
            }
        }
        StatementNode::SetIndex { target, index, value } => {
            let target_ty = infer(target, env, out);
            infer(index, env, out);
            infer(value, env, out);
            if let BlazeType::Ptr { mutable, inner } = &target_ty {
                if !env.in_unsafe {
                    out.push(Warning {
                        span: None,
                        message: "writing through a raw pointer requires an 'unsafe { ... }' block".to_string(),
                    });
                }
                if !*mutable {
                    out.push(Warning {
                        span: None,
                        message: format!(
                            "cannot write through immutable pointer '{}'; use '*mut {}'",
                            target_ty.render(),
                            inner.render()
                        ),
                    });
                }
            }
        }
        StatementNode::SetSlice { target, value, .. } => {
            infer(target, env, out);
            infer(value, env, out);
        }
        StatementNode::ExprStatement(e) | StatementNode::Throw(Some(e)) | StatementNode::Delete(e) => {
            infer(e, env, out);
        }
        StatementNode::Throw(None) => {}
        StatementNode::Assert(cond, message) => {
            infer(cond, env, out);
            if let Some(m) = message {
                infer(m, env, out);
            }
        }
        // Imports bind names whose types the checker does not model.
        StatementNode::Import { name, .. } => env.set(name, BlazeType::Any),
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

/// What a condition proves about the names it tests.
///
/// Both arms are carried because an `else` learns the opposite of what its `if`
/// learned, and a guard clause (`if x == nil { return }`) leaves the *negative*
/// in force for everything after it.
#[derive(Default)]
struct Narrowing {
    /// Types names take where the condition held.
    positive: Vec<(String, BlazeType)>,
    /// Types they take where it did not.
    negative: Vec<(String, BlazeType)>,
}

impl Narrowing {
    fn flipped(self) -> Narrowing {
        Narrowing { positive: self.negative, negative: self.positive }
    }
}

/// Read a condition for what it proves about the types of the names in it.
///
/// Deliberately conservative: a test this does not recognise yields nothing
/// rather than a guess, so an unrecognised guard leaves the checker exactly as
/// imprecise as it was before narrowing existed.
fn narrowings(cond: &Expr, env: &Env) -> Narrowing {
    match cond {
        Expr::UnaryOp { operator: Operator::Not, operand } => narrowings(operand, env).flipped(),

        // `a and b` holds only when both do, so both refinements apply where it
        // held. Where it failed, either one may have been the cause, so nothing
        // is proved. `or` is the mirror image.
        Expr::BinaryOp { left, operator: Operator::And, right } => {
            let mut a = narrowings(left, env);
            a.positive.extend(narrowings(right, env).positive);
            a.negative.clear();
            a
        }
        Expr::BinaryOp { left, operator: Operator::Or, right } => {
            let mut a = narrowings(left, env);
            a.negative.extend(narrowings(right, env).negative);
            a.positive.clear();
            a
        }

        // Only an unchained comparison narrows. `a == b == c` is a conjunction
        // whose parts share operands, and reading it correctly is not worth the
        // complexity for how rarely it guards anything.
        Expr::Compare { first, rest } if rest.len() == 1 => {
            let (op, second) = &rest[0];
            let equal = match op {
                Operator::Eq | Operator::Is => true,
                Operator::NotEq | Operator::IsNot => false,
                _ => return Narrowing::default(),
            };
            // Either order: `x != nil` and `nil != x` prove the same thing.
            let found = compare_narrowing(first, second, env)
                .or_else(|| compare_narrowing(second, first, env));
            match found {
                Some(n) if equal => n,
                Some(n) => n.flipped(),
                None => Narrowing::default(),
            }
        }

        // A bare `if x` proves x is not nil where it holds. It proves nothing
        // where it fails: 0, "", and [] are falsy without being nil.
        Expr::Variable(name) => {
            let ty = env.get(name);
            if ty.admits_nil() {
                Narrowing {
                    positive: vec![(name.clone(), ty.without_nil())],
                    negative: Vec::new(),
                }
            } else {
                Narrowing::default()
            }
        }

        _ => Narrowing::default(),
    }
}

/// The narrowing of `subject <op> probe` read as an equality, or `None` when the
/// pair is not a test this understands. The caller flips it for `!=`.
fn compare_narrowing(subject: &Expr, probe: &Expr, env: &Env) -> Option<Narrowing> {
    // `x == nil`.
    if matches!(probe, Expr::Nil) {
        let Expr::Variable(name) = subject else { return None };
        let ty = env.get(name);
        if !ty.admits_nil() {
            return None;
        }
        return Some(Narrowing {
            positive: vec![(name.clone(), BlazeType::Nil)],
            negative: vec![(name.clone(), ty.without_nil())],
        });
    }

    // `type(x) == "int"`.
    // The type as its name, or as the type object itself (`type(x) == int`),
    // unless a local has taken the name.
    let wanted = match probe {
        Expr::String(wanted) => wanted.as_str(),
        Expr::Variable(name) if !env.vars.contains_key(name) => name.as_str(),
        _ => return None,
    };
    let Expr::Call { callee, arguments, .. } = subject else { return None };
    if !matches!(&**callee, Expr::Variable(f) if f == "type") || arguments.len() != 1 {
        return None;
    }
    let Expr::Variable(name) = &arguments[0] else { return None };
    let named = type_named(wanted)?;

    let current = env.get(name);
    // A test that cannot succeed is left alone rather than narrowed to a type
    // the value provably is not: reporting the dead branch is the honest
    // complaint, and there is nowhere here to make it.
    if !named.consistent_with(&current) {
        return None;
    }
    Some(Narrowing {
        positive: vec![(name.clone(), named.clone())],
        // Removing the branch only works on a union. Elsewhere, failing the test
        // leaves every other type still possible, which is what we already had.
        negative: match &current {
            BlazeType::Union(members) => vec![(
                name.clone(),
                BlazeType::union(members.iter().filter(|t| **t != named).cloned().collect()),
            )],
            _ => Vec::new(),
        },
    })
}

/// The type a `type(x)` string names.
///
/// These are the strings `vm::type_name` actually produces, which is why `str`
/// appears as `"string"`. Both spellings are accepted, because the annotation
/// syntax uses the other one and a reader will reach for either.
fn type_named(name: &str) -> Option<BlazeType> {
    Some(match name {
        "int" => BlazeType::Int,
        "float" => BlazeType::Float,
        "string" | "str" => BlazeType::Str,
        "bool" => BlazeType::Bool,
        "nil" => BlazeType::Nil,
        "list" => BlazeType::List(Box::new(BlazeType::Any)),
        "set" => BlazeType::Set(Box::new(BlazeType::Any)),
        "dict" => BlazeType::Dict(Box::new(BlazeType::Any), Box::new(BlazeType::Any)),
        _ => return None,
    })
}

/// A copy of `env` with refinements applied, for checking an expression that is
/// reached only under a condition. Expressions are checked against a shared
/// `&Env`, so they cannot narrow in place the way a statement can.
///
/// Borrows rather than copying when there is nothing to apply, which is the
/// common case — every `and` in a program asks.
fn refined<'a>(env: &'a Env, changes: &[(String, BlazeType)]) -> std::borrow::Cow<'a, Env> {
    if changes.is_empty() {
        return std::borrow::Cow::Borrowed(env);
    }
    let mut copy = env.clone();
    for (name, ty) in changes {
        copy.set(name, ty.clone());
    }
    std::borrow::Cow::Owned(copy)
}

/// Apply refinements, handing back the types they displaced.
fn refine(env: &mut Env, changes: &[(String, BlazeType)]) -> Vec<BlazeType> {
    changes
        .iter()
        .map(|(name, ty)| {
            let old = env.get(name);
            env.set(name, ty.clone());
            old
        })
        .collect()
}

/// Put back what a narrowing displaced, now that its branch has been left.
///
/// A name the branch *reassigned* keeps what the branch gave it: that is a real
/// binding, and more recent than either the narrowed or the original type.
fn unrefine(env: &mut Env, changes: &[(String, BlazeType)], saved: Vec<BlazeType>) {
    for ((name, narrowed), old) in changes.iter().zip(saved) {
        if env.get(name) == *narrowed {
            env.set(name, old);
        }
    }
}

/// Whether control can reach the end of `body`.
///
/// This is what makes a guard clause work: if the `if` never falls through, the
/// code after it is reached only when the condition failed.
fn always_exits(body: &[Statement]) -> bool {
    let Some(last) = body.last() else { return false };
    match &last.node {
        StatementNode::Return(_)
        | StatementNode::Throw(_)
        | StatementNode::Break
        | StatementNode::Continue => true,
        // Both arms have to leave, and an `if` with no `else` always can fall
        // through.
        StatementNode::IfBlock { body, else_body, .. } => else_body
            .as_ref()
            .is_some_and(|e| always_exits(body) && always_exits(e)),
        _ => false,
    }
}

/// Bind pattern variables into `env`, preserving concrete types when matching
/// against known `Enum` variants or scalar subjects.
fn bind_pattern_types(
    pattern: &Pattern,
    subject_ty: &BlazeType,
    env: &mut Env,
    out: &mut Vec<Warning>,
) {
    match pattern {
        Pattern::Wildcard | Pattern::Literal(_) => {}
        Pattern::Capture(name) => env.set(name, subject_ty.clone()),
        Pattern::As(inner, name) => {
            bind_pattern_types(inner, subject_ty, env, out);
            env.set(name, subject_ty.clone());
        }
        Pattern::Enum { enum_name, variant, args } => {
            let payload_tys = if let Some(variants) = env.enums.get(enum_name) {
                match variants.iter().find(|(v, _)| v == variant) {
                    Some((_, tys)) => {
                        if args.len() != tys.len() {
                            out.push(Warning {
                                span: None,
                                message: format!(
                                    "'{}.{}' expects {} pattern field(s) but {} given",
                                    enum_name,
                                    variant,
                                    tys.len(),
                                    args.len()
                                ),
                            });
                        }
                        Some(tys.clone())
                    }
                    None => {
                        out.push(Warning {
                            span: None,
                            message: format!("'{}' has no variant '{}'", enum_name, variant),
                        });
                        None
                    }
                }
            } else {
                None
            };
            for (i, arg_pat) in args.iter().enumerate() {
                let ty = payload_tys
                    .as_ref()
                    .and_then(|ts| ts.get(i).cloned())
                    .unwrap_or(BlazeType::Any);
                bind_pattern_types(arg_pat, &ty, env, out);
            }
        }
        Pattern::Or(alternatives) => {
            if let Some(first) = alternatives.first() {
                bind_pattern_types(first, subject_ty, env, out);
            }
        }
        other => {
            for name in crate::resolver::pattern_bindings(other) {
                env.set(&name, BlazeType::Any);
            }
        }
    }
}

/// The element type a `for` loop draws from a sequence.
fn element_of(seq: &BlazeType) -> BlazeType {
    match seq {
        BlazeType::List(t) | BlazeType::Set(t) | BlazeType::Slice(t) | BlazeType::Array(t, _) => {
            (**t).clone()
        }
        BlazeType::Str => BlazeType::Str,
        // Bytes iterate as integers, not as one-byte slices.
        BlazeType::Bytes => BlazeType::Int,
        // A dict iterates its keys, and `range` is not a distinct static type.
        BlazeType::Dict(k, _) => (**k).clone(),
        _ => BlazeType::Any,
    }
}

/// What to say about a `/` result used where only an integer can go.
const TRUE_DIVISION_INDEX: &str =
    "'/' gives a float, which cannot index a sequence; use '//' for an integer";

/// Whether `e` is a `/` division -- since `/` became true division, always a
/// float, whatever its operands are known to be.
fn is_true_division(e: &Expr) -> bool {
    matches!(e, Expr::BinaryOp { operator: Operator::Div, .. })
}

fn infer(expr: &Expr, env: &Env, out: &mut Vec<Warning>) -> BlazeType {
    use BlazeType as T;
    match expr {
        // Never reached: the parser hoists every lambda into a nested `def`.
        Expr::Lambda { .. } => T::Any,
        // Past a `?.` the receiver is known not to be nil -- the chain stops
        // otherwise -- and the chain as a whole may be.
        Expr::NilCheck { value, .. } => infer(value, env, out).without_nil(),
        Expr::OptionalChain(inner) => {
            T::union(vec![infer(inner, env, out), T::Nil])
        }
        // One type to the checker, as it is to a program: `2 ** 100` is an int.
        Expr::Int(_) | Expr::BigInt(_) => T::Int,
        Expr::Float(_) => T::Float,
        Expr::String(_) => T::Str,
        Expr::Bytes(_) => T::Bytes,
        Expr::Bool(_) => T::Bool,
        // `nil` is its own type, not `Any`. It was `Any` until unions existed,
        // because without one there was nowhere for "int or nil" to go and
        // calling it `Nil` would have reported every optional value as a
        // mistake. Now `x = nil` followed by `x = 5` joins to `int?`, which is
        // what makes a missing nil check reportable at all.
        Expr::Nil => T::Nil,
        // What a `yield` evaluates to is whatever `send` passes back, which is not
        // knowable from the generator's own body.
        // What a coroutine hands back is not tracked, so `await` is `Any`.
        Expr::Yield(_) | Expr::YieldFrom(_) | Expr::Await(_) => T::Any,
        Expr::Variable(name) => env.get(name),
        // A spread contributes an unknown number of arguments, so the call it
        // sits in has no arity to check and no argument positions to line types
        // up against. `check_call_arity` skips such calls for that reason.
        Expr::Spread { value, .. } => {
            infer(value, env, out);
            T::Any
        }
        // The value's type; the name it binds is read back as `Any`, since an
        // expression cannot extend the environment it is checked against.
        Expr::Walrus { value, .. } => infer(value, env, out),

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
            let narrowed = narrowings(condition, env);
            let a = infer(then_val, &refined(env, &narrowed.positive), out);
            let b = infer(else_val, &refined(env, &narrowed.negative), out);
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
            // Both operators short-circuit, so the right side is evaluated only
            // where the left one settled the question: `x != nil and x.field`
            // reaches the field access having already proved x is there.
            let r = match operator {
                Operator::And | Operator::Or => {
                    let narrowed = narrowings(left, env);
                    let side = match operator {
                        Operator::And => &narrowed.positive,
                        _ => &narrowed.negative,
                    };
                    infer(right, &refined(env, side), out)
                }
                _ => infer(right, env, out),
            };
            if matches!(operator, Operator::Add | Operator::Sub)
                && (matches!(l, T::Ptr { .. }) || matches!(r, T::Ptr { .. }))
                && !env.in_unsafe
            {
                out.push(Warning {
                    span: None,
                    message: "raw pointer arithmetic requires an 'unsafe { ... }' block".to_string(),
                });
            }
            binary_result(operator, &l, &r, out)
        }

        Expr::Index { array, index } => {
            let container = infer(array, env, out);
            infer(index, env, out);
            // `/` always gives a float now, and no sequence takes a float
            // index -- so `xs[n / 2]`, which used to work, is always a mistake.
            // (A dict may be keyed by a float, so only a known sequence counts.)
            if is_true_division(index)
                && matches!(
                    container,
                    T::List(_) | T::Str | T::Tuple(_) | T::Bytes | T::Array(_, _) | T::Slice(_)
                )
            {
                out.push(Warning { span: None, message: TRUE_DIVISION_INDEX.to_string() });
            }
            match &container {
                T::List(t) | T::Set(t) | T::Array(t, _) | T::Slice(t) => (**t).clone(),
                T::Ptr { inner, .. } => {
                    if !env.in_unsafe {
                        out.push(Warning {
                            span: None,
                            message: "raw pointer dereference/indexing requires an 'unsafe { ... }' block".to_string(),
                        });
                    }
                    (**inner).clone()
                }
                T::Dict(_, v) => (**v).clone(),
                T::Str => T::Str,
                _ => T::Any,
            }
        }
        Expr::Slice { array, start, end, step } => {
            let container = infer(array, env, out);
            for bound in [start, end, step].into_iter().flatten() {
                let b = infer(bound, env, out);
                if is_true_division(bound) {
                    out.push(Warning { span: None, message: TRUE_DIVISION_INDEX.to_string() });
                } else {
                    warn_unless(&b, if b.is_int() { &b } else { &T::Int }, "slice bounds must be int", out);
                }
            }
            match container {
                T::Str => T::Str,
                T::Ptr { inner, .. } => {
                    if !env.in_unsafe {
                        out.push(Warning {
                            span: None,
                            message: "slicing a raw pointer requires an 'unsafe { ... }' block".to_string(),
                        });
                    }
                    if end.is_none() {
                        out.push(Warning {
                            span: None,
                            message: "a slice of a raw pointer needs an end, as in 'p[0:n]'".to_string(),
                        });
                    }
                    T::Slice(inner)
                }
                T::Array(inner, _) | T::Slice(inner) => T::Slice(inner),
                other => other,
            }
        }
        Expr::Comprehension { kind, element, value, iterable, condition, variable, unpack } => {
            // The loop variable is in scope for the element and the condition.
            let seq = infer(iterable, env, out);
            let mut inner = env.clone();
            if unpack.is_empty() {
                inner.set(variable, element_of(&seq));
            } else {
                // What each destructured part holds is not tracked.
                for name in crate::ast::Target::names(unpack) {
                    inner.set(&name, T::Any);
                }
            }
            if let Some(c) = condition {
                infer(c, &inner, out);
            }
            let elem = infer(element, &inner, out);
            match kind {
                crate::ast::CompKind::List => T::List(Box::new(elem)),
                crate::ast::CompKind::Set => T::Set(Box::new(elem)),
                // Hoisted into a generator function by the parser.
                crate::ast::CompKind::Generator => T::Any,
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
            // `range(n / 2)`: a float bound is always refused at run time.
            if matches!(&**callee, Expr::Variable(name) if name == "range")
                && arguments.iter().any(is_true_division)
            {
                out.push(Warning {
                    span: None,
                    message: "'/' gives a float, and range() needs integers; use '//'".to_string(),
                });
            }
            let callee_ty = infer(callee, env, out);
            let args: Vec<BlazeType> = arguments.iter().map(|a| infer(a, env, out)).collect();
            for (_, v) in keywords {
                infer(v, env, out);
            }

            // `f(*xs)` contributes an unknown number of operands, so neither
            // the count nor the position of any argument is known. Every check
            // below is about one or the other, so all of them stand down --
            // guessing here would report correct programs.
            let spreads = arguments.iter().any(|a| matches!(a, Expr::Spread { .. }));

            // A class or struct is callable: `Rect(3, 4)` builds one, exactly as
            // `new Rect(3, 4)` does. Its `init` is what the arguments have to fit.
            if let Expr::Variable(name) = &**callee {
                match name.as_str() {
                    "asm" => {
                        if !env.in_unsafe {
                            out.push(Warning {
                                span: None,
                                message: "inline asm() requires an 'unsafe { ... }' block".to_string(),
                            });
                        }
                        if arguments.len() != 1 || !keywords.is_empty() || spreads {
                            out.push(Warning {
                                span: None,
                                message: "asm() takes exactly 1 string literal argument".to_string(),
                            });
                        } else if !matches!(&arguments[0], Expr::String(_)) {
                            out.push(Warning {
                                span: None,
                                message: "asm() requires a string literal argument".to_string(),
                            });
                        }
                        return T::Nil;
                    }
                    "c_import" | "link" => {
                        if arguments.len() != 1 || !keywords.is_empty() || spreads {
                            out.push(Warning {
                                span: None,
                                message: format!("{}() takes exactly 1 string literal argument", name),
                            });
                        } else if !matches!(&arguments[0], Expr::String(_)) {
                            out.push(Warning {
                                span: None,
                                message: format!("{}() requires a string literal argument", name),
                            });
                        }
                        return T::Nil;
                    }
                    "volatile_read" => {
                        if !env.in_unsafe {
                            out.push(Warning {
                                span: None,
                                message: "volatile_read() requires an 'unsafe { ... }' block".to_string(),
                            });
                        }
                        if args.len() != 1 || !keywords.is_empty() || spreads {
                            out.push(Warning {
                                span: None,
                                message: format!(
                                    "volatile_read() takes 1 argument but {} given",
                                    args.len()
                                ),
                            });
                            return T::Any;
                        }
                        return match &args[0] {
                            T::Ptr { inner, .. } => (**inner).clone(),
                            T::Usize => T::Usize,
                            T::Int => T::Int,
                            T::Any => T::Any,
                            other => {
                                out.push(Warning {
                                    span: None,
                                    message: format!(
                                        "volatile_read() expects a pointer or integer address, got {}",
                                        other.render()
                                    ),
                                });
                                T::Any
                            }
                        };
                    }
                    "volatile_write" => {
                        if !env.in_unsafe {
                            out.push(Warning {
                                span: None,
                                message: "volatile_write() requires an 'unsafe { ... }' block".to_string(),
                            });
                        }
                        if args.len() != 2 || !keywords.is_empty() || spreads {
                            out.push(Warning {
                                span: None,
                                message: format!(
                                    "volatile_write() takes 2 arguments but {} given",
                                    args.len()
                                ),
                            });
                            return T::Nil;
                        }
                        match &args[0] {
                            T::Ptr { inner, .. } => {
                                if !args[1].consistent_with(inner) {
                                    out.push(Warning {
                                        span: None,
                                        message: format!(
                                            "volatile_write(): value is {} but {} expected",
                                            args[1].render(),
                                            inner.render()
                                        ),
                                    });
                                }
                            }
                            T::Usize | T::Int | T::Any => {}
                            other => {
                                out.push(Warning {
                                    span: None,
                                    message: format!(
                                        "volatile_write() expects a pointer or integer address, got {}",
                                        other.render()
                                    ),
                                });
                            }
                        }
                        return T::Nil;
                    }
                    "outb" | "outw" | "outl" => {
                        if !env.in_unsafe {
                            out.push(Warning {
                                span: None,
                                message: format!("{name}() requires an 'unsafe {{ ... }}' block"),
                            });
                        }
                        if args.len() != 2 || !keywords.is_empty() || spreads {
                            out.push(Warning {
                                span: None,
                                message: format!("{name}() takes 2 arguments but {} given", args.len()),
                            });
                        } else {
                            if !args[0].consistent_with(&T::U16) {
                                out.push(Warning {
                                    span: None,
                                    message: format!("{name}(): port is {} but u16 expected", args[0].render()),
                                });
                            }
                            let wanted = match name.as_str() {
                                "outb" => T::U8,
                                "outw" => T::U16,
                                _ => T::U32,
                            };
                            if !args[1].consistent_with(&wanted) {
                                out.push(Warning {
                                    span: None,
                                    message: format!("{name}(): value is {} but {} expected", args[1].render(), wanted.render()),
                                });
                            }
                        }
                        return T::Nil;
                    }
                    "inb" | "inw" | "inl" => {
                        if !env.in_unsafe {
                            out.push(Warning {
                                span: None,
                                message: format!("{name}() requires an 'unsafe {{ ... }}' block"),
                            });
                        }
                        if args.len() != 1 || !keywords.is_empty() || spreads {
                            out.push(Warning {
                                span: None,
                                message: format!("{name}() takes 1 argument but {} given", args.len()),
                            });
                        } else if !args[0].consistent_with(&T::U16) {
                            out.push(Warning {
                                span: None,
                                message: format!("{name}(): port is {} but u16 expected", args[0].render()),
                            });
                        }
                        return match name.as_str() {
                            "inb" => T::U8,
                            "inw" => T::U16,
                            _ => T::U32,
                        };
                    }
                    _ => {}
                }
                if env.classes.contains_key(name) {
                    check_construction(name, &args, keywords.is_empty() && !spreads, env, out);
                    return T::Custom(name.clone());
                }
            }

            if let T::Func(params, ret) = &callee_ty {
                let (name, method_arity) = match &**callee {
                    Expr::Variable(n) => (n.clone(), None),
                    // `obj.m(...)`: the arity comes from the class, and `self`
                    // is already discounted.
                    Expr::PropertyAccess { obj, property } => match &**obj {
                        Expr::Variable(ename)
                            if !env.vars.contains_key(ename) && env.enums.contains_key(ename) =>
                        {
                            (
                                format!("{ename}.{property}"),
                                Some((params.len(), Some(params.len()))),
                            )
                        }
                        _ => {
                            let receiver = match infer(obj, env, &mut Vec::new()) {
                                T::Ptr { inner, .. } => *inner,
                                other => other,
                            };
                            let arity = match &receiver {
                                T::Custom(class) => match env.member_of(class, property) {
                                    Some(Member::Method(_, arity)) => Some(arity),
                                    _ => None,
                                },
                                _ => None,
                            };
                            (property.clone(), arity)
                        }
                    },
                    _ => ("call".to_string(), None),
                };
                // Only flag arity when there are no keywords and no vararg
                // involvement to account for; otherwise the count is not the
                // whole story.
                let (required, max) = method_arity
                    .or_else(|| env.arity.get(&name).copied())
                    .unwrap_or((0, None));
                let too_few = args.len() < required;
                let too_many = max.is_some_and(|m| args.len() > m);
                if keywords.is_empty() && !spreads && (too_few || too_many) {
                    let expected = match max {
                        Some(m) if m == required => format!("{}", required),
                        Some(m) => format!("{} to {}", required, m),
                        None => format!("at least {}", required),
                    };
                    out.push(Warning {
                        span: None,
                        message: format!(
                            "{} takes {} argument(s) but {} given",
                            name,
                            expected,
                            args.len()
                        ),
                    });
                } else if !spreads {
                    let is_extern = env.externs.contains(&name);
                    for (i, (actual, expected)) in args.iter().zip(params).enumerate() {
                        let c_str_ok = is_extern
                            && matches!(actual, T::Str)
                            && matches!(
                                expected,
                                T::Ptr { mutable: false, inner }
                                    if matches!(**inner, T::U8 | T::I8)
                            );
                        let bytes_slice_ok = matches!(actual, T::Bytes)
                            && matches!(
                                expected,
                                T::Slice(inner) if matches!(**inner, T::U8)
                            );
                        if !c_str_ok && !bytes_slice_ok && !actual.consistent_with(expected) {
                            out.push(Warning {
                                span: None,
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
            let args: Vec<BlazeType> = arguments.iter().map(|a| infer(a, env, out)).collect();
            for (_, v) in keywords {
                infer(v, env, out);
            }
            if !env.classes.contains_key(class_name) {
                // Could be imported, so this is not reported.
                return T::Any;
            }
            let spreads = arguments.iter().any(|a| matches!(a, Expr::Spread { .. }));
            check_construction(class_name, &args, keywords.is_empty() && !spreads, env, out);
            T::Custom(class_name.clone())
        }

        Expr::PropertyAccess { obj, property } => {
            if let Expr::Variable(ename) = &**obj {
                if !env.vars.contains_key(ename) {
                    if let Some(variants) = env.enums.get(ename) {
                        return match variants.iter().find(|(v, _)| v == property) {
                            Some((_, payload)) if payload.is_empty() => T::Custom(ename.clone()),
                            Some((_, payload)) => T::Func(
                                payload.clone(),
                                Box::new(T::Custom(ename.clone())),
                            ),
                            None => {
                                out.push(Warning {
                                    span: None,
                                    message: format!("'{}' has no variant '{}'", ename, property),
                                });
                                T::Any
                            }
                        };
                    }
                }
            }
            let raw_receiver = infer(obj, env, out);
            let receiver = match &raw_receiver {
                T::Ptr { inner, .. } => {
                    if !env.in_unsafe {
                        out.push(Warning {
                            span: None,
                            message: "reading through a raw pointer requires an 'unsafe { ... }' block".to_string(),
                        });
                    }
                    (**inner).clone()
                }
                other => other.clone(),
            };
            let T::Custom(class) = &receiver else {
                // A dict, a module, or something not inferred: no shape to check
                // the name against.
                return T::Any;
            };
            match env.member_of(class, property) {
                Some(member) => member.value_type(),
                None => {
                    // Only complain when the whole hierarchy is visible.
                    // Extending an imported class means members this checker
                    // never saw, and guessing there would be noise.
                    if env.fully_known(class) {
                        out.push(Warning {
                            span: None,
                            message: format!(
                                "'{}' has no member '{}'{}",
                                class,
                                property,
                                nearest_member(env, class, property)
                            ),
                        });
                    }
                    T::Any
                }
            }
        }
        Expr::Super => T::Any,
        Expr::AddressOf { mutable, target } => {
            let inner = match infer(target, env, out) {
                // An array's address is that of its first element, and a
                // function's is one nothing can be read through.
                T::Array(elem, _) => elem,
                T::Func(..) => Box::new(T::Nil),
                other => Box::new(other),
            };
            T::Ptr { mutable: *mutable, inner }
        }
        Expr::Cast { value, ty } => {
            let src = infer(value, env, out);
            let allowed = matches!((&src, ty), (T::Any, _) | (_, T::Any))
                || ((src.is_numeric() || matches!(src, T::Bool))
                    && (ty.is_numeric() || matches!(ty, T::Bool)))
                || ((src.is_int() || matches!(src, T::Ptr { .. }))
                    && (ty.is_int() || matches!(ty, T::Ptr { .. })))
                || src == *ty;
            if !allowed {
                out.push(Warning {
                    span: None,
                    message: format!("cannot cast {} to {}", src.render(), ty.render()),
                });
            }
            if matches!(
                (&src, ty),
                (T::Ptr { mutable: false, .. }, T::Ptr { mutable: true, .. })
            ) && !env.in_unsafe
            {
                out.push(Warning {
                    span: None,
                    message: "casting '*T' to '*mut T' requires an 'unsafe { ... }' block".to_string(),
                });
            }
            ty.clone()
        }
    }
}

/// Check the arguments to `Class(...)` or `new Class(...)` against its `init`.
///
/// A class with no `init` anywhere in its bases takes no arguments — the VM says
/// so at runtime, and saying it earlier costs nothing.
fn check_construction(
    class: &str,
    args: &[BlazeType],
    positional_only: bool,
    env: &Env,
    out: &mut Vec<Warning>,
) {
    if !positional_only {
        return;
    }
    match env.member_of(class, "init") {
        Some(Member::Method(BlazeType::Func(params, _), (required, max))) => {
            let too_few = args.len() < required;
            let too_many = max.is_some_and(|m| args.len() > m);
            if too_few || too_many {
                let expected = match max {
                    Some(m) if m == required => format!("{}", required),
                    Some(m) => format!("{} to {}", required, m),
                    None => format!("at least {}", required),
                };
                out.push(Warning {
                    span: None,
                    message: format!(
                        "{}() takes {} argument(s) but {} given",
                        class,
                        expected,
                        args.len()
                    ),
                });
                return;
            }
            for (i, (actual, expected)) in args.iter().zip(&params).enumerate() {
                if !actual.consistent_with(expected) {
                    out.push(Warning {
                        span: None,
                        message: format!(
                            "{}(): argument {} is {} but {} expected",
                            class,
                            i + 1,
                            actual.render(),
                            expected.render()
                        ),
                    });
                }
            }
        }
        // No `init` at all, so nothing may be passed.
        None if env.fully_known(class) && !args.is_empty() => out.push(Warning {
            span: None,
            message: format!(
                "{}() takes no arguments: the class defines no init",
                class
            ),
        }),
        _ => {}
    }
}

/// `. Did you mean 'x'?`, or nothing when no member is close enough.
///
/// A wrong member name is nearly always a typo or a rename that missed a call
/// site, and naming the intended one is what turns the warning from a complaint
/// into a fix.
fn nearest_member(env: &Env, class: &str, wanted: &str) -> String {
    let mut names = Vec::new();
    collect_member_names(env, class, &mut names, &mut Vec::new());
    match names.iter().find(|name| within_one_edit(name, wanted)) {
        Some(name) => format!(". Did you mean '{}'?", name),
        None => String::new(),
    }
}

fn collect_member_names(env: &Env, class: &str, into: &mut Vec<String>, visited: &mut Vec<String>) {
    if visited.iter().any(|c| c == class) {
        return;
    }
    visited.push(class.to_string());
    let Some(info) = env.classes.get(class) else {
        return;
    };
    into.extend(info.fields.keys().cloned());
    into.extend(info.properties.keys().cloned());
    into.extend(info.methods.keys().cloned());
    for base in &info.bases {
        collect_member_names(env, base, into, visited);
    }
}

/// True when one insertion, deletion, or substitution turns `a` into `b`.
pub(crate) fn within_one_edit(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    // Two neighbouring letters swapped — `itme` for `item` — is the commonest
    // typo of all, and counts as one edit.
    if a.len() == b.len() {
        let differ: Vec<usize> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
        if let [i, j] = differ[..] {
            if j == i + 1 && a[i] == b[j] && a[j] == b[i] {
                return true;
            }
        }
    }
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    let (mut i, mut j, mut budget) = (0, 0, 1);
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
            continue;
        }
        if budget == 0 {
            return false;
        }
        budget -= 1;
        if short.len() == long.len() {
            i += 1;
        }
        j += 1;
    }
    true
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
            span: None,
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
    let sequence = |t: &T| matches!(t, T::Str | T::Bytes | T::List(_) | T::Tuple(_));
    let count = |t: &T| matches!(t, T::Int | T::Bool | T::Any);
    (sequence(l) && count(r)) || (sequence(r) && count(l))
}

/// Repetition yields the sequence's own type.
fn repeated(l: &BlazeType, r: &BlazeType) -> BlazeType {
    use BlazeType as T;
    let sequence = |t: &BlazeType| matches!(t, T::Str | T::Bytes | T::List(_) | T::Tuple(_));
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
        let ok = |t: &BlazeType| t.is_numeric() || matches!(t, T::Bool | T::Any | T::Custom(_));
        if !ok(l) || !ok(r) {
            out.push(Warning {
                span: None,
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
            (T::F64, _) | (_, T::F64) => T::F64,
            (T::F32, _) | (_, T::F32) => T::F32,
            (a, b) if a == b && a.is_int() => a.clone(),
            _ => T::Int,
        }
    };

    match op {
        Add => match (l, r) {
            // `+` is also concatenation, for strings and for sequences.
            (T::Str, T::Str) => T::Str,
            (T::Bytes, T::Bytes) => T::Bytes,
            (T::List(a), T::List(b)) => T::List(Box::new(a.join(b))),
            // Two tuples concatenate into one whose element types are theirs in
            // order, which the runtime has always done and the checker used to
            // report as a mistake.
            (T::Tuple(a), T::Tuple(b)) => {
                T::Tuple(a.iter().chain(b).cloned().collect())
            }
            (T::Ptr { .. }, r) if r.is_int() => l.clone(),
            (l_ty, T::Ptr { .. }) if l_ty.is_int() => r.clone(),
            (T::Any, _) | (_, T::Any) => T::Any,
            (T::Custom(_), _) | (_, T::Custom(_)) => T::Any,
            (T::Str, other) | (other, T::Str) => {
                out.push(Warning {
                    span: None,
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
        // True division: two numbers give a float, integers included.
        Div => match numeric(out) {
            T::Int => T::Float,
            other => other,
        },
        // `"%s" % x`: printf-style formatting, always a string.
        Mod if matches!(l, T::Str) => T::Str,
        Sub if matches!(l, T::Ptr { .. }) && r.is_int() => l.clone(),
        Sub | Mul | FloorDiv | Mod | Pow => numeric(out),
        // `|`, `&`, and `^` are the set algebra when either side is a set. The
        // shifts are integer-only whatever the operands.
        BitAnd | BitOr | BitXor if is_setwise(l, r) => set_result(l, r),
        BitAnd | BitOr | BitXor | Shl | Shr => {
            let ok = |t: &BlazeType| t.is_int() || matches!(t, T::Any);
            if !ok(l) || !ok(r) {
                out.push(Warning {
                    span: None,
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
        // `a ?? b`: a non-nil `a`, or `b`.
        Coalesce => l.without_nil().join(r),
        Eq | NotEq | Gt | Lt | LessEq | GreaterEq | And | Or | In | NotIn | Is | IsNot => T::Bool,
        Not | Neg | BitNot => T::Any,
    }
}

fn render_op(op: &Operator) -> &'static str {
    use Operator::*;
    match op {
        Add => "+", Sub => "-", Mul => "*", Div => "/", FloorDiv => "//",
        Mod => "%", Pow => "**", BitAnd => "&", BitOr => "|", BitXor => "^",
        Shl => "<<", Shr => ">>", Coalesce => "??", _ => "operator",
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
    fn a_division_used_as_an_integer_is_reported() {
        // `/` is true division: these all fail at run time.
        let xs = "xs = [1, 2, 3, 4]\n";
        for src in ["print(xs[4 / 2])", "print(xs[1:4 / 2])", "for i in range(10 / 2) { print(i) }"] {
            let found = warnings_for(&format!("{}{}", xs, src));
            assert!(found.iter().any(|w| w.contains("use '//'")), "{}: {:?}", src, found);
        }
        // `//` is right, a dict may be keyed by a float, and a plain `/` is fine.
        for src in ["print(xs[4 // 2])", "d = {2.0: 1}\nprint(d[4 / 2])", "print(7 / 2)"] {
            let found = warnings_for(&format!("{}{}", xs, src));
            assert!(!found.iter().any(|w| w.contains("'/'")), "{}: {:?}", src, found);
        }
    }

    #[test]
    fn integer_division_is_a_float() {
        let found = warnings_for("half: int = 7 / 2");
        assert!(!found.is_empty(), "an int annotation should not accept 7 / 2");
        assert!(warnings_for("half: float = 7 / 2").is_empty());
    }

    /// The class model. Blaze has no field declarations, so a class's shape is
    /// worked out from its class-level initializers and from every `x.field = ...`
    /// in the program -- which is what makes `obj.typo` reportable at all.
    const SHAPES: &str = "class Rect {
    kind = \"rect\"
    def init(self, w: int, h: int) { self.w = w  self.h = h  self.label = \"box\" }
    def area(self) -> int { return self.w * self.h }
    def scaled(self, factor: int) -> int { return self.area() * factor }
    @property
    def wide(self) -> bool { return self.w > self.h }
}
class Cube extends Rect {
    def volume(self) -> int { return self.area() * self.w }
}
";

    fn shaped(tail: &str) -> Vec<String> {
        warnings_for(&format!("{}{}", SHAPES, tail))
    }

    #[test]
    fn a_class_shape_admits_its_own_members() {
        assert_eq!(
            shaped("r = Rect(3, 4)
print(r.area(), r.wide, r.kind, r.label, r.w)
"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn an_unknown_member_is_reported_with_the_nearest_name() {
        let w = shaped("r = Rect(1, 2)
print(r.labe)
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("has no member 'labe'"), "{:?}", w);
        assert!(w[0].contains("Did you mean 'label'?"), "{:?}", w);
    }

    /// Inheritance resolves through `extends`, so a subclass sees the whole
    /// hierarchy and only a name absent from all of it is reported.
    #[test]
    fn inherited_members_resolve() {
        assert_eq!(
            shaped("c = Cube(1, 2)
print(c.volume(), c.area(), c.kind, c.w)
"),
            Vec::<String>::new()
        );
        let w = shaped("c = Cube(1, 2)
print(c.nope)
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("'Cube' has no member 'nope'"), "{:?}", w);
    }

    /// A field's type comes from where it is assigned, so it flows to the use.
    #[test]
    fn field_types_flow_from_their_assignment() {
        let w = shaped("r = Rect(1, 2)
n: int = r.label
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("declared int but assigned str"), "{:?}", w);
    }

    /// Reading a `@property` calls the method, so the member is its *return*
    /// type rather than a function.
    #[test]
    fn a_property_reads_as_its_return_type() {
        let w = shaped("r = Rect(1, 2)
n: int = r.wide
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("declared int but assigned bool"), "{:?}", w);
    }

    /// `self` is discounted, so the arity a caller sees is the one they write.
    #[test]
    fn method_arity_excludes_the_receiver() {
        let w = shaped("r = Rect(1, 2)
print(r.scaled())
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("scaled takes 1 argument(s) but 0 given"), "{:?}", w);
        assert_eq!(shaped("r = Rect(1, 2)
print(r.scaled(2))
"), Vec::<String>::new());
    }

    /// Both spellings of construction check against `init`.
    #[test]
    fn construction_checks_against_init() {
        for form in ["Rect(1)", "new Rect(1)"] {
            let w = shaped(&format!("r = {}
", form));
            assert_eq!(w.len(), 1, "{}: {:?}", form, w);
            assert!(w[0].contains("Rect() takes 2 argument(s) but 1 given"), "{:?}", w);
        }
        let w = shaped("r = Rect(\"a\", 2)
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("argument 1 is str but int expected"), "{:?}", w);
    }

    /// Blaze lets a field be added from outside the class, as Python does. It is
    /// collected too, or every such program would warn on the read.
    #[test]
    fn a_field_added_from_outside_is_still_a_field() {
        assert_eq!(
            shaped("r = Rect(1, 2)
r.extra = 9
print(r.extra)
"),
            Vec::<String>::new()
        );
    }

    /// A class extending something the checker cannot see has members it never
    /// saw, so nothing about it is reported.
    #[test]
    fn a_partly_visible_hierarchy_is_left_alone() {
        // A base the checker cannot see: imported, so its members are unknown.
        // (`extends` takes a plain name, so an imported base arrives this way.)
        let source = "from collections import Missing
class Wrapper extends Missing {
    def init(self) { self.n = 1 }
}
w = Wrapper()
print(w.anything)
";
        assert_eq!(warnings_for(source), Vec::<String>::new());
    }

    /// Writing to a `@property` needs a setter. The VM raises without one, so a
    /// program that does it is wrong however it is spelled.
    #[test]
    fn writing_a_read_only_property_is_reported() {
        let source = "class Box {
    def init(self, w: int) { self.w = w }
    @property
    def area(self) -> int { return self.w * self.w }
    @property
    def width(self) -> int { return self.w }
    @width.setter
    def width(self, value: int) { self.w = value }
}
b = Box(3)
b.width = 10
b.area = 5
";
        let w = warnings_for(source);
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("'Box.area' is a read-only property"), "{:?}", w);
    }

    /// The class's own methods are the authority on a field's type. An
    /// assignment from outside may introduce a name but must not widen one, or
    /// the wrong-type write would silence the warning it should raise.
    #[test]
    fn an_outside_write_cannot_widen_a_field() {
        let w = shaped("r = Rect(1, 2)
r.w = \"oops\"
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("'Rect.w' holds int but is assigned str"), "{:?}", w);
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
        // A mixed list joins to `list[int | str]`, which does not fit
        // `list[int]` — the `str` branch would not. Before unions existed this
        // joined to `list[any]` and the mistake went unreported.
        let w = warnings_for("x: list[int] = [1, \"a\"]
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("list[int | str]"), "{:?}", w);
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

    /// `f(*xs)` contributes an unknown number of operands, so neither the count
    /// nor the position of any argument is known. Every arity and argument-type
    /// check has to stand down, or correct programs get reported.
    #[test]
    fn a_spread_suspends_the_arity_and_argument_checks() {
        for src in [
            "def f(a, b) { return a }\nf(*[1, 2])\n",
            "def f(a, b) { return a }\nf(1, *[2])\n",
            "def f(a: int) { return a }\nf(*[\"s\"])\n",
            "class P {\n    def init(self, x, y) { self.x = x }\n}\np = new P(*[1, 2])\n",
            "class P {\n    def init(self, x, y) { self.x = x }\n}\np = P(*[1, 2])\n",
        ] {
            let w = warnings_for(src);
            assert!(w.is_empty(), "{:?} for {:?}", w, src);
        }

        // A call with no spread is still checked exactly as before.
        let w = warnings_for("def f(a, b) { return a }
f(1)
");
        assert_eq!(w.len(), 1, "{:?}", w);
    }

    /// The runtime concatenates two tuples; the checker used to call it an
    /// error, which is the worst thing a warning-only checker can do.
    #[test]
    fn tuples_concatenate() {
        assert_eq!(warnings_for("t = (1, 2) + (3,)
").len(), 0);
        let w = warnings_for("t: tuple[int, int, int] = (1, 2) + (3,)
");
        assert_eq!(w.len(), 0, "{:?}", w);
        // The element types are carried across in order, so a wrong shape is
        // still caught.
        let w = warnings_for("t: tuple[int, int] = (1, 2) + (3,)
");
        assert_eq!(w.len(), 1, "{:?}", w);
    }

    #[test]
    fn an_optional_is_only_usable_once_it_is_checked() {
        let w = warnings_for("a: int? = 5
b: int = a
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("declared int but assigned int?"), "{:?}", w);

        // The same assignment inside a `!= nil` test is fine.
        assert_eq!(
            warnings_for("a: int? = 5
if a != nil { b: int = a }
")
            .len(),
            0
        );
    }

    #[test]
    fn an_else_arm_learns_the_opposite() {
        let w = warnings_for("a: int? = 5
if a == nil { bad: int = a } else { fine: int = a }
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("'bad' is declared int but assigned nil"), "{:?}", w);
    }

    /// The guard clause. Its `if` never falls through, so everything after it is
    /// reached only where the test failed.
    #[test]
    fn a_returning_guard_narrows_the_rest_of_the_body() {
        assert_eq!(
            warnings_for("def f(v: int?) {
    if v == nil { return 0 }
    n: int = v
    return n
}
")
            .len(),
            0
        );
        // Without the `return` the branch falls through, so nothing is proved.
        let w = warnings_for("def f(v: int?) {
    if v == nil { v = nil }
    n: int = v
    return n
}
");
        assert_eq!(w.len(), 1, "{:?}", w);
    }

    #[test]
    fn a_short_circuit_narrows_its_right_operand() {
        assert_eq!(
            warnings_for("a: int? = 5
ok = a != nil and a > 3
")
            .len(),
            0
        );
        // `or` narrows the other way: the right side runs where the left failed.
        assert_eq!(
            warnings_for("a: int? = 5
ok = a == nil or a > 3
")
            .len(),
            0
        );
    }

    #[test]
    fn a_type_test_selects_one_branch_of_a_union() {
        assert_eq!(
            warnings_for("def f(n: int | str) {
    if type(n) == \"string\" { s: str = n } else { i: int = n }
}
")
            .len(),
            0
        );
    }

    /// A field set to nil is being declared optional, not declared to be nil.
    /// Every linked structure in the standard library is written this way.
    #[test]
    fn a_nil_initialized_field_becomes_optional() {
        assert_eq!(
            warnings_for("class Node {
    def init(self) { self.next = nil }
}
a = new Node()
a.next = new Node()
")
            .len(),
            0
        );
        // It widens to `Node?` and no further, so reading it without a nil check
        // is still reported -- which is the whole point of tracking it.
        let w = warnings_for("class Node {
    def init(self) { self.next = nil }
}
a = new Node()
a.next = new Node()
b: Node = a.next
");
        assert_eq!(w.len(), 1, "{:?}", w);
        assert!(w[0].contains("assigned Node?"), "{:?}", w);
    }

    /// A condition the reader of conditions does not understand must leave the
    /// checker exactly as it was, never guess.
    #[test]
    fn an_unrecognised_guard_narrows_nothing() {
        let w = warnings_for("a: int? = 5
if len(\"x\") > 0 { b: int = a }
");
        assert_eq!(w.len(), 1, "{:?}", w);
    }

    #[test]
    fn join_builds_a_union_only_where_no_shape_is_shared() {
        // Numbers and containers still merge, because the merged form is the one
        // a caller can keep using.
        assert_eq!(BlazeType::Int.join(&BlazeType::Float), BlazeType::Float);
        assert_eq!(
            BlazeType::List(Box::new(BlazeType::Int))
                .join(&BlazeType::List(Box::new(BlazeType::Float))),
            BlazeType::List(Box::new(BlazeType::Float))
        );
        // Unrelated types no longer collapse to `any`.
        assert_eq!(
            BlazeType::Int.join(&BlazeType::Str),
            BlazeType::union(vec![BlazeType::Int, BlazeType::Str])
        );
    }

    /// A `Vec`'s equality is order-sensitive, so without a canonical order two
    /// spellings of one union would be different types — and `consistent_with`'s
    /// equality fallback would report a type as inconsistent with itself.
    #[test]
    fn a_union_is_normalized_however_it_is_written() {
        let a = BlazeType::union(vec![BlazeType::Int, BlazeType::Str]);
        let b = BlazeType::union(vec![BlazeType::Str, BlazeType::Int]);
        assert_eq!(a, b);
        assert!(a.consistent_with(&b));

        // Nested unions flatten, and duplicates fold away.
        let nested = BlazeType::union(vec![a.clone(), BlazeType::Int]);
        assert_eq!(nested, a);

        // One member is not a union, and `Any` absorbs.
        assert_eq!(BlazeType::union(vec![BlazeType::Int]), BlazeType::Int);
        assert_eq!(
            BlazeType::union(vec![BlazeType::Int, BlazeType::Any]),
            BlazeType::Any
        );
    }

    #[test]
    fn a_union_fits_what_every_branch_fits_and_no_more() {
        let int_or_str = BlazeType::union(vec![BlazeType::Int, BlazeType::Str]);
        // Wanted: one branch has to accept what is supplied.
        assert!(BlazeType::Int.consistent_with(&int_or_str));
        assert!(BlazeType::Str.consistent_with(&int_or_str));
        assert!(!BlazeType::Bool.consistent_with(&int_or_str));
        // Supplied: every branch has to fit, since any of them may arrive.
        assert!(!int_or_str.consistent_with(&BlazeType::Int));
        assert!(int_or_str.consistent_with(&BlazeType::Any));
    }

    #[test]
    fn an_optional_renders_with_a_question_mark_and_drops_its_nil() {
        let opt = BlazeType::optional(BlazeType::Int);
        assert_eq!(opt.render(), "int?");
        assert!(opt.admits_nil());
        assert_eq!(opt.without_nil(), BlazeType::Int);
        assert!(!BlazeType::Int.admits_nil());
        // Narrowing a type that was never optional leaves it alone.
        assert_eq!(BlazeType::Str.without_nil(), BlazeType::Str);
        // Three members are written out rather than abbreviated.
        let wide = BlazeType::union(vec![BlazeType::Int, BlazeType::Str, BlazeType::Nil]);
        assert_eq!(wide.render(), "int | str | nil");
    }

    #[test]
    fn fixed_width_pointers_slices_and_arrays_render_and_check_consistency() {
        assert!(BlazeType::Int.consistent_with(&BlazeType::U8));
        assert!(BlazeType::Int.consistent_with(&BlazeType::Usize));
        assert!(!BlazeType::U8.consistent_with(&BlazeType::I32));
        assert!(BlazeType::Float.consistent_with(&BlazeType::F32));

        let mut_ptr = BlazeType::Ptr { mutable: true, inner: Box::new(BlazeType::U8) };
        let const_ptr = BlazeType::Ptr { mutable: false, inner: Box::new(BlazeType::U8) };
        assert!(mut_ptr.consistent_with(&const_ptr));
        assert!(!const_ptr.consistent_with(&mut_ptr));
        assert_eq!(mut_ptr.render(), "*mut u8");
        assert_eq!(const_ptr.render(), "*u8");

        let arr = BlazeType::Array(Box::new(BlazeType::U8), 16);
        assert_eq!(arr.render(), "[u8; 16]");
        let sl = BlazeType::Slice(Box::new(BlazeType::U8));
        assert_eq!(sl.render(), "slice[u8]");
    }

    #[test]
    fn strict_and_freestanding_modes_enforce_concrete_and_no_heap_types() {
        let mut p = Program {
            classes: vec![],
            structs: vec![],
            enums: vec![],
            globals: vec![],
            externs: vec![],
            functions: vec![FunctionDef {
                name: "blink".into(),
                decorators: vec![],
                params: vec![crate::ast::Param { name: "pin".into(), ty: BlazeType::U8, default: None }],
                kwonly: 0,
                vararg: None,
                kwarg: None,
                return_type: Some(BlazeType::Nil),
                body: vec![],
                is_async: false,
                span: 0..10,
            }],
            statements: vec![],
        };
        assert!(check_program_with_mode(&p, CheckMode::Freestanding).is_ok());

        p.functions[0].params.push(crate::ast::Param {
            name: "buf".into(),
            ty: BlazeType::List(Box::new(BlazeType::U8)),
            default: None,
        });
        assert!(check_program_with_mode(&p, CheckMode::Strict).is_ok());
        assert!(check_program_with_mode(&p, CheckMode::Freestanding).is_err());

        p.functions[0].params[1].ty = BlazeType::Any;
        assert!(check_program_with_mode(&p, CheckMode::Strict).is_err());
    }

    #[test]
    fn structs_enums_and_unsafe_checked_in_strict_and_freestanding_modes() {
        let p = Program {
            classes: vec![],
            structs: vec![crate::ast::StructDef {
                name: "Point".into(),
                fields: vec![
                    ("x".into(), BlazeType::F64),
                    ("y".into(), BlazeType::F64),
                ],
                methods: vec![],
                is_packed: true,
                align: None,
                span: 0..10,
            }],
            enums: vec![crate::ast::EnumDef {
                name: "Color".into(),
                variants: vec![
                    ("Red".into(), vec![]),
                    ("Rgb".into(), vec![BlazeType::U8, BlazeType::U8, BlazeType::U8]),
                ],
                span: 10..20,
            }],
            globals: vec![],
            externs: vec![],
            functions: vec![FunctionDef {
                name: "use_types".into(),
                decorators: vec![],
                params: vec![
                    crate::ast::Param {
                        name: "pt".into(),
                        ty: BlazeType::Custom("Point".into()),
                        default: None,
                    },
                    crate::ast::Param {
                        name: "c".into(),
                        ty: BlazeType::Custom("Color".into()),
                        default: None,
                    },
                ],
                kwonly: 0,
                vararg: None,
                kwarg: None,
                return_type: Some(BlazeType::Custom("Point".into())),
                body: vec![crate::ast::Statement {
                    node: StatementNode::Unsafe {
                        body: vec![crate::ast::Statement {
                            node: StatementNode::Return(Some(crate::ast::Expr::Variable("pt".into()))),
                            span: 30..40,
                        }],
                    },
                    span: 25..45,
                }],
                is_async: false,
                span: 20..50,
            }],
            statements: vec![],
        };

        // Struct and enum types are known (not erased to Any) and valid in Freestanding.
        let erased = erase_unknown_types(&p);
        assert_eq!(erased.functions[0].params[0].ty, BlazeType::Custom("Point".into()));
        assert_eq!(erased.functions[0].params[1].ty, BlazeType::Custom("Color".into()));
        assert!(check_program_with_mode(&p, CheckMode::Freestanding).is_ok());

        // Hosted heap field in a struct is rejected in Freestanding.
        let mut bad = p.clone();
        bad.structs[0].fields.push(("label".into(), BlazeType::Str));
        assert!(check_program_with_mode(&bad, CheckMode::Strict).is_ok());
        assert!(check_program_with_mode(&bad, CheckMode::Freestanding).is_err());

        // Dynamic Any in enum variant payload is rejected in Strict.
        let mut bad_enum = p;
        bad_enum.enums[0].variants.push(("Other".into(), vec![BlazeType::Any]));
        assert!(check_program_with_mode(&bad_enum, CheckMode::Strict).is_err());
    }

    #[test]
    fn struct_construction_and_field_access_typechecked_in_freestanding() {
        let mut p = Program {
            classes: vec![],
            structs: vec![crate::ast::StructDef {
                name: "Vec2".into(),
                fields: vec![
                    ("x".into(), BlazeType::U32),
                    ("y".into(), BlazeType::U32),
                ],
                methods: vec![],
                is_packed: false,
                align: None,
                span: 0..10,
            }],
            enums: vec![],
            globals: vec![],
            externs: vec![],
            functions: vec![FunctionDef {
                name: "sum_x".into(),
                decorators: vec![],
                params: vec![],
                kwonly: 0,
                vararg: None,
                kwarg: None,
                return_type: Some(BlazeType::U32),
                body: vec![
                    crate::ast::Statement {
                        node: StatementNode::Assignment {
                            names: vec!["v".into()],
                            types: vec![Some(BlazeType::Custom("Vec2".into()))],
                            values: vec![crate::ast::Expr::Call {
                                callee: Box::new(crate::ast::Expr::Variable("Vec2".into())),
                                arguments: vec![
                                    crate::ast::Expr::Int(3),
                                    crate::ast::Expr::Int(4),
                                ],
                                keywords: vec![],
                            }],
                            star: None,
                        },
                        span: 15..25,
                    },
                    crate::ast::Statement {
                        node: StatementNode::Return(Some(crate::ast::Expr::PropertyAccess {
                            obj: Box::new(crate::ast::Expr::Variable("v".into())),
                            property: "x".into(),
                        })),
                        span: 26..35,
                    },
                ],
                is_async: false,
                span: 10..40,
            }],
            statements: vec![],
        };

        assert!(check_program_with_mode(&p, CheckMode::Freestanding).is_ok());

        // Wrong field name fails in Freestanding/Strict.
        let mut bad_field = p.clone();
        bad_field.functions[0].body[1].node = StatementNode::Return(Some(crate::ast::Expr::PropertyAccess {
            obj: Box::new(crate::ast::Expr::Variable("v".into())),
            property: "z".into(),
        }));
        assert!(check_program_with_mode(&bad_field, CheckMode::Freestanding).is_err());

        // Wrong constructor argument type fails in Freestanding/Strict.
        p.functions[0].body[0].node = StatementNode::Assignment {
            names: vec!["v".into()],
            types: vec![Some(BlazeType::Custom("Vec2".into()))],
            values: vec![crate::ast::Expr::Call {
                callee: Box::new(crate::ast::Expr::Variable("Vec2".into())),
                arguments: vec![
                    crate::ast::Expr::Bool(true),
                    crate::ast::Expr::Int(4),
                ],
                keywords: vec![],
            }],
            star: None,
        };
        assert!(check_program_with_mode(&p, CheckMode::Freestanding).is_err());
    }

    #[test]
    fn bare_metal_intrinsics_typechecked_in_freestanding() {
        let ptr_ty = BlazeType::Ptr {
            mutable: true,
            inner: Box::new(BlazeType::U32),
        };
        let mut p = Program {
            classes: vec![],
            structs: vec![],
            enums: vec![],
            globals: vec![],
            externs: vec![],
            functions: vec![FunctionDef {
                name: "mmio".into(),
                decorators: vec![],
                params: vec![
                    crate::ast::Param {
                        name: "reg".into(),
                        ty: ptr_ty.clone(),
                        default: None,
                    },
                    crate::ast::Param {
                        name: "addr".into(),
                        ty: BlazeType::Usize,
                        default: None,
                    },
                ],
                kwonly: 0,
                vararg: None,
                kwarg: None,
                return_type: Some(BlazeType::U32),
                body: vec![crate::ast::Statement {
                    node: StatementNode::Unsafe {
                        body: vec![
                            crate::ast::Statement {
                                node: StatementNode::ExprStatement(crate::ast::Expr::Call {
                                    callee: Box::new(crate::ast::Expr::Variable("asm".into())),
                                    arguments: vec![crate::ast::Expr::String("nop".into())],
                                    keywords: vec![],
                                }),
                                span: 10..20,
                            },
                            crate::ast::Statement {
                                node: StatementNode::ExprStatement(crate::ast::Expr::Call {
                                    callee: Box::new(crate::ast::Expr::Variable("volatile_write".into())),
                                    arguments: vec![
                                        crate::ast::Expr::Variable("reg".into()),
                                        crate::ast::Expr::Int(1),
                                    ],
                                    keywords: vec![],
                                }),
                                span: 20..30,
                            },
                            crate::ast::Statement {
                                node: StatementNode::Assignment {
                                    names: vec!["raw".into()],
                                    types: vec![Some(BlazeType::Usize)],
                                    values: vec![crate::ast::Expr::Call {
                                        callee: Box::new(crate::ast::Expr::Variable("volatile_read".into())),
                                        arguments: vec![crate::ast::Expr::Variable("addr".into())],
                                        keywords: vec![],
                                    }],
                                    star: None,
                                },
                                span: 30..40,
                            },
                            crate::ast::Statement {
                                node: StatementNode::Return(Some(crate::ast::Expr::Call {
                                    callee: Box::new(crate::ast::Expr::Variable("volatile_read".into())),
                                    arguments: vec![crate::ast::Expr::Variable("reg".into())],
                                    keywords: vec![],
                                })),
                                span: 40..50,
                            },
                        ],
                    },
                    span: 5..52,
                }],
                is_async: false,
                span: 0..55,
            }],
            statements: vec![],
        };

        assert!(check_program_with_mode(&p, CheckMode::Freestanding).is_ok());

        // Calling asm() outside `unsafe { ... }` is rejected in Strict/Freestanding.
        let mut outside_unsafe = p.clone();
        outside_unsafe.functions[0].body = vec![crate::ast::Statement {
            node: StatementNode::ExprStatement(crate::ast::Expr::Call {
                callee: Box::new(crate::ast::Expr::Variable("asm".into())),
                arguments: vec![crate::ast::Expr::String("nop".into())],
                keywords: vec![],
            }),
            span: 10..20,
        }];
        assert!(check_program_with_mode(&outside_unsafe, CheckMode::Freestanding).is_err());

        // Non-literal asm argument is rejected.
        let mut bad_asm = p.clone();
        bad_asm.functions[0].body = vec![crate::ast::Statement {
            node: StatementNode::Unsafe {
                body: vec![crate::ast::Statement {
                    node: StatementNode::ExprStatement(crate::ast::Expr::Call {
                        callee: Box::new(crate::ast::Expr::Variable("asm".into())),
                        arguments: vec![crate::ast::Expr::Variable("addr".into())],
                        keywords: vec![],
                    }),
                    span: 10..20,
                }],
            },
            span: 5..25,
        }];
        assert!(check_program_with_mode(&bad_asm, CheckMode::Freestanding).is_err());

        // Wrong value type in volatile_write is rejected.
        p.functions[0].body = vec![crate::ast::Statement {
            node: StatementNode::Unsafe {
                body: vec![crate::ast::Statement {
                    node: StatementNode::ExprStatement(crate::ast::Expr::Call {
                        callee: Box::new(crate::ast::Expr::Variable("volatile_write".into())),
                        arguments: vec![
                            crate::ast::Expr::Variable("reg".into()),
                            crate::ast::Expr::Bool(false),
                        ],
                        keywords: vec![],
                    }),
                    span: 20..30,
                }],
            },
            span: 5..35,
        }];
        assert!(check_program_with_mode(&p, CheckMode::Freestanding).is_err());
    }

    #[test]
    fn c_import_and_wasm_intrinsics_typechecked_in_freestanding() {
        let mut p = Program {
            classes: vec![],
            structs: vec![],
            enums: vec![],
            globals: vec![],
            externs: vec![],
            functions: vec![FunctionDef {
                name: "exported_fn".into(),
                decorators: vec![
                    crate::ast::Expr::Call {
                        callee: Box::new(crate::ast::Expr::Variable("wasm_export".into())),
                        arguments: vec![crate::ast::Expr::String("exported_fn".into())],
                        keywords: vec![],
                    },
                    crate::ast::Expr::Call {
                        callee: Box::new(crate::ast::Expr::Variable("wasm_import".into())),
                        arguments: vec![
                            crate::ast::Expr::String("env".into()),
                            crate::ast::Expr::String("log".into()),
                        ],
                        keywords: vec![],
                    },
                ],
                params: vec![crate::ast::Param {
                    name: "x".into(),
                    ty: BlazeType::I32,
                    default: None,
                }],
                kwonly: 0,
                vararg: None,
                kwarg: None,
                return_type: Some(BlazeType::Nil),
                body: vec![crate::ast::Statement {
                    node: StatementNode::ExprStatement(crate::ast::Expr::Call {
                        callee: Box::new(crate::ast::Expr::Variable("c_import".into())),
                        arguments: vec![crate::ast::Expr::String("stdint.h".into())],
                        keywords: vec![],
                    }),
                    span: 5..20,
                }],
                is_async: false,
                span: 0..25,
            }],
            statements: vec![],
        };
        assert!(check_program_with_mode(&p, CheckMode::Freestanding).is_ok());

        // Non-literal c_import argument is rejected.
        p.functions[0].body[0].node = StatementNode::ExprStatement(crate::ast::Expr::Call {
            callee: Box::new(crate::ast::Expr::Variable("c_import".into())),
            arguments: vec![crate::ast::Expr::Variable("x".into())],
            keywords: vec![],
        });
        assert!(check_program_with_mode(&p, CheckMode::Freestanding).is_err());
    }

    #[test]
    fn unsafe_enforcement_slice_align_and_enum_match_in_freestanding() {
        let ok_src = r#"
@packed
@align(16)
struct Packet {
    kind: u8
    len: u16
    def total(self: *Packet) -> u16 {
        unsafe {
            return self.len
        }
    }
}

enum Event {
    Empty,
    Data(u8, u16),
}

def handle(p: *mut Packet, buf: []u8, ev: Event) -> u16 {
    sum: u16 = 0
    arr: [u8; 2] = [1, 2]
    for b in arr {
        sum += b
    }
    for b in buf {
        sum += b
    }
    match ev {
        case Event.Empty {
            sum += 0
        }
        case Event.Data(a, b) {
            sum += a + b
        }
    }
    unsafe {
        p.len = sum
        return p.total()
    }
}
"#;
        let prog = crate::parse_program(ok_src, "test.bl").expect("parse ok");
        assert!(
            check_program_with_mode(&prog, CheckMode::Freestanding).is_ok(),
            "{:?}",
            check_program_with_mode(&prog, CheckMode::Freestanding).err()
        );

        // Raw pointer deref outside `unsafe` is rejected.
        let bad_ptr_deref = r#"
def read_byte(p: *u8) -> u8 {
    return p[0]
}
"#;
        let prog_bad = crate::parse_program(bad_ptr_deref, "bad1.bl").expect("parse");
        assert!(check_program_with_mode(&prog_bad, CheckMode::Freestanding).is_err());

        // Writing through immutable `*u8` even inside `unsafe` is rejected.
        let bad_immut_write = r#"
def write_byte(p: *u8) -> nil {
    unsafe {
        p[0] = 1
    }
}
"#;
        let prog_immut = crate::parse_program(bad_immut_write, "bad2.bl").expect("parse");
        assert!(check_program_with_mode(&prog_immut, CheckMode::Freestanding).is_err());
    }

    #[test]
    fn address_of_casts_and_static_const_globals_typecheck() {
        let src = r#"
const VGA_ADDR: usize = 753664
static mut TICKS: u64 = 0

def bump(x: u32) -> u32 {
    p: *mut u32 = &mut x
    vga: *mut u16 = VGA_ADDR as *mut u16
    unsafe {
        p[0] = p[0] + 1
        volatile_write(vga, 65 as u16)
        TICKS += 1
        return p[0]
    }
}
"#;
        let prog = crate::parse_program(src, "globals.bl").expect("parse");
        assert!(
            check_program_with_mode(&prog, CheckMode::Freestanding).is_ok(),
            "{:?}",
            check_program_with_mode(&prog, CheckMode::Freestanding).err()
        );

        let bad_const_write = r#"
const LIMIT: u32 = 10
def f() -> nil {
    LIMIT = 20
}
"#;
        let prog_bad = crate::parse_program(bad_const_write, "bad_const.bl").expect("parse");
        assert!(check_program_with_mode(&prog_bad, CheckMode::Freestanding).is_err());
    }
}
