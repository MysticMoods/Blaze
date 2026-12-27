// src/names.rs
//! Names that are used but defined nowhere they could be visible.
//!
//! Blaze statements need no separator and newlines mean nothing, so a typo
//! rarely fails to *parse*: `} elif c { }`, before `elif` existed, read as the
//! variable `elif`, the expression `c`, and a set literal, and failed only when
//! it ran. This pass is what catches that class of mistake before running.
//!
//! **It must never report a correct program.** A warning on working code trains
//! people to ignore warnings, so every rule here errs towards silence:
//!
//! - A name counts as defined if it is bound *anywhere* in a scope that can see
//!   it — no use-before-assignment reasoning. Module-level code may be reached
//!   in any order a function body is called in.
//! - Builtins are read from a freshly constructed VM, not listed by hand, so a
//!   builtin added to the VM is known here the same day.
//! - A function sees its own bindings (parameters, and every name assigned
//!   anywhere in its body, as in Python), each enclosing function's, the
//!   module's, and the builtins. A name any function declares `global` is a
//!   module name.
//! - Attributes (`obj.name`, `module.name`) are not names and are not checked.
//!
//! `children`, `statement_exprs`, and every match on `StatementNode` and
//! `Pattern` here have no catch-all arm, deliberately: a new variant fails to
//! compile until someone decides what it binds and what it reads.

use crate::ast::{Expr, FunctionDef, Pattern, Program, Statement, StatementNode};
use crate::typechecker::Warning;
use std::collections::HashSet;

thread_local! {
    /// Every name the VM defines before running a program. A thread-local
    /// rather than a static because building a VM creates `Rc`s.
    static BUILTINS: HashSet<String> = {
        let empty = crate::compiler::CompiledProgram {
            instructions: vec![crate::instructions::Instruction::Halt],
            instruction_spans: vec![0..0; 1],
            functions: Default::default(),
            function_params: Default::default(),
            classes: Default::default(),
            method_kinds: Default::default(),
        };
        crate::vm::VM::new(&empty).globals.keys().cloned().collect()
    };
}

fn is_compiler_intrinsic(name: &str) -> bool {
    matches!(
        name,
        "strict"
            | "volatile_read"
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
    )
}

/// Whether the VM or compiler defines `name` before any program runs.
pub(crate) fn is_builtin(name: &str) -> bool {
    BUILTINS.with(|builtins| builtins.contains(name)) || is_compiler_intrinsic(name)
}

/// Iterate over every name the VM defines before running a program -- every
/// name a program can *write*, that is: one holding a `#` (the name f-strings
/// call `format` by) is internal, and offering it to an editor would be noise.
pub(crate) fn for_each_builtin<F: FnMut(&str)>(mut f: F) {
    BUILTINS.with(|builtins| {
        for b in builtins.iter().filter(|b| !b.contains('#')) {
            f(b);
        }
    });
}

pub fn undefined_names(program: &Program) -> Vec<Warning> {
    let mut module = HashSet::new();
    for class in &program.classes {
        module.insert(class.name.clone());
    }
    for s in &program.structs {
        module.insert(s.name.clone());
    }
    for e in &program.enums {
        module.insert(e.name.clone());
    }
    for g in &program.globals {
        module.insert(g.name.clone());
    }
    for ext in &program.externs {
        module.insert(ext.name.clone());
    }
    for func in &program.functions {
        module.insert(func.name.clone());
        collect_globals(&func.body, &mut module);
    }
    for class in &program.classes {
        for method in &class.methods {
            collect_globals(&method.body, &mut module);
        }
    }
    bind_all(&program.statements, &mut module);
    collect_globals(&program.statements, &mut module);

    BUILTINS.with(|builtins| {
        let mut checker = Checker { builtins, module, scopes: Vec::new(), out: Vec::new() };
        // Includes each top-level function's decorators, which the parser
        // desugars into an `f = deco(f)` statement placed on the `def`.
        checker.body(&program.statements);
        for func in &program.functions {
            checker.function_body(func, Some(&func.span));
        }
        for class in &program.classes {
            checker.names(class.extends.iter().map(|b| b.as_str()), Some(&class.span));
            // Field initializers are constants; nothing in them is a name.
            for method in &class.methods {
                checker.method(method);
            }
        }
        checker.out
    })
}

struct Checker<'a> {
    builtins: &'a HashSet<String>,
    module: HashSet<String>,
    /// Enclosing function scopes, innermost last. The module is below them.
    scopes: Vec<HashSet<String>>,
    out: Vec<Warning>,
}

impl Checker<'_> {
    fn defined(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.contains(name))
            || self.module.contains(name)
            || self.builtins.contains(name)
            || is_compiler_intrinsic(name)
    }

    fn report(&mut self, name: &str, span: Option<&std::ops::Range<usize>>) {
        // A name is reported once per statement, however often it appears.
        let message = format!("'{}' is not defined{}", name, self.suggestion(name));
        if self.out.iter().any(|w| w.message == message && w.span.as_ref() == span) {
            return;
        }
        self.out.push(Warning { span: span.cloned(), message });
    }

    /// "; did you mean 'x'?" for the one visible name a single edit away, and
    /// nothing if there is none or more than one.
    fn suggestion(&self, name: &str) -> String {
        let mut close: Vec<&String> = self
            .scopes
            .iter()
            .flatten()
            .chain(self.module.iter())
            .chain(self.builtins.iter())
            .filter(|candidate| crate::typechecker::within_one_edit(candidate, name))
            .collect();
        close.sort();
        close.dedup();
        match close.as_slice() {
            [only] => format!("; did you mean '{}'?", only),
            _ => String::new(),
        }
    }

    fn names<'n>(&mut self, names: impl Iterator<Item = &'n str>, span: Option<&std::ops::Range<usize>>) {
        for name in names {
            // `module.Class` in an `extends` or a pattern: only the first part
            // is a name.
            let head = name.split('.').next().unwrap_or(name);
            if !self.defined(head) {
                self.report(head, span);
            }
        }
    }

    /// A method's decorators are declarations — `@property`, `@x.setter`,
    /// `@staticmethod`, `@classmethod` — not names, and anything else is
    /// already a hard error. Only its body and defaults are checked.
    fn method(&mut self, func: &FunctionDef) {
        self.function_body(func, Some(&func.span));
    }

    fn function(&mut self, func: &FunctionDef, span: Option<&std::ops::Range<usize>>) {
        // Decorators and parameter defaults are evaluated where the `def` is.
        for decorator in &func.decorators {
            self.expr(decorator, span);
        }
        self.function_body(func, span);
    }

    fn function_body(&mut self, func: &FunctionDef, span: Option<&std::ops::Range<usize>>) {
        for param in &func.params {
            if let Some(default) = &param.default {
                self.expr(default, span);
            }
        }
        let mut local: HashSet<String> = func.params.iter().map(|p| p.name.clone()).collect();
        if let Some((vararg, _)) = &func.vararg {
            local.insert(vararg.clone());
        }
        if let Some(kwarg) = &func.kwarg {
            local.insert(kwarg.clone());
        }
        bind_all(&func.body, &mut local);
        self.scopes.push(local);
        self.body(&func.body);
        self.scopes.pop();
    }

    fn body(&mut self, statements: &[Statement]) {
        for statement in statements {
            self.statement(statement);
        }
    }

    fn statement(&mut self, stmt: &Statement) {
        let span = Some(&stmt.span);
        match &stmt.node {
            StatementNode::Assignment { values, .. } => {
                for value in values {
                    self.expr(value, span);
                }
            }
            StatementNode::SetProperty { obj, value, .. } => {
                self.expr(obj, span);
                self.expr(value, span);
            }
            StatementNode::SetIndex { target, index, value } => {
                self.expr(target, span);
                self.expr(index, span);
                self.expr(value, span);
            }
            StatementNode::SetSlice { target, start, end, step, value } => {
                self.expr(target, span);
                for part in [start, end, step].into_iter().flatten() {
                    self.expr(part, span);
                }
                self.expr(value, span);
            }
            // `x += 1` reads `x`, so it must already exist.
            StatementNode::CompoundAssign { target, value, .. } => {
                self.expr(target, span);
                self.expr(value, span);
            }
            StatementNode::IfBlock { condition, body, else_body } => {
                self.expr(condition, span);
                self.body(body);
                if let Some(else_body) = else_body {
                    self.body(else_body);
                }
            }
            StatementNode::WhileBlock { condition, body } => {
                self.expr(condition, span);
                self.body(body);
            }
            StatementNode::ForBlock { iterable, body, .. } => {
                self.expr(iterable, span);
                self.body(body);
            }
            StatementNode::Return(value) => {
                if let Some(value) = value {
                    self.expr(value, span);
                }
            }
            StatementNode::ExprStatement(e) | StatementNode::Throw(Some(e)) | StatementNode::Delete(e) => {
                self.expr(e, span)
            }
            StatementNode::Throw(None) => {}
            StatementNode::Assert(condition, message) => {
                self.expr(condition, span);
                if let Some(message) = message {
                    self.expr(message, span);
                }
            }
            StatementNode::Import { .. }
            | StatementNode::ImportFrom { .. }
            | StatementNode::Break
            | StatementNode::Continue
            | StatementNode::Global(_)
            | StatementNode::Nonlocal(_) => {}
            StatementNode::WithBlock { value, body, .. } => {
                self.expr(value, span);
                self.body(body);
            }
            StatementNode::Match { subject, arms } => {
                self.expr(subject, span);
                for arm in arms {
                    self.pattern(&arm.pattern, span);
                    if let Some(guard) = &arm.guard {
                        self.expr(guard, span);
                    }
                    self.body(&arm.body);
                }
            }
            StatementNode::NestedFunction(def) => self.function(def, span),
            StatementNode::Unsafe { body } => self.body(body),
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                self.body(try_body);
                // The types in `catch e (TypeError)` are error kinds, which
                // include ones that exist only in the VM's hierarchy table.
                for clause in catches {
                    self.body(&clause.body);
                }
                if let Some(finally_body) = finally_body {
                    self.body(finally_body);
                }
            }
        }
    }

    /// What a pattern *reads*: literal values and class names. What it binds
    /// is collected by `bind_pattern`.
    fn pattern(&mut self, pattern: &Pattern, span: Option<&std::ops::Range<usize>>) {
        match pattern {
            Pattern::Wildcard | Pattern::Capture(_) => {}
            Pattern::Literal(e) => self.expr(e, span),
            Pattern::Sequence { before, after, .. } => {
                for p in before.iter().chain(after) {
                    self.pattern(p, span);
                }
            }
            Pattern::Mapping(entries) => {
                for (key, p) in entries {
                    self.expr(key, span);
                    self.pattern(p, span);
                }
            }
            Pattern::Class { name, fields } => {
                self.names(std::iter::once(name.as_str()), span);
                for (_, p) in fields {
                    self.pattern(p, span);
                }
            }
            Pattern::Or(alternatives) => {
                for p in alternatives {
                    self.pattern(p, span);
                }
            }
            Pattern::As(p, _) => self.pattern(p, span),
            Pattern::Enum { enum_name, args, .. } => {
                self.names(std::iter::once(enum_name.as_str()), span);
                for p in args {
                    self.pattern(p, span);
                }
            }
        }
    }

    fn expr(&mut self, e: &Expr, span: Option<&std::ops::Range<usize>>) {
        match e {
            Expr::Variable(name) => {
                if !self.defined(name) {
                    self.report(name, span);
                }
            }
            Expr::Instantiate { class_name, .. } => {
                self.names(std::iter::once(class_name.as_str()), span);
                for child in children(e) {
                    self.expr(child, span);
                }
            }
            Expr::Comprehension { element, value, variable, unpack, iterable, condition, .. } => {
                // The iterable is evaluated before the loop variable exists.
                self.expr(iterable, span);
                let mut bound = HashSet::from([variable.clone()]);
                bound.extend(crate::ast::Target::names(unpack));
                self.scopes.push(bound);
                self.expr(element, span);
                for part in [value, condition].into_iter().flatten() {
                    self.expr(part, span);
                }
                self.scopes.pop();
            }
            _ => {
                for child in children(e) {
                    self.expr(child, span);
                }
            }
        }
    }
}

/// The expressions directly inside `e`. Exhaustive, so a new `Expr` variant
/// cannot be silently skipped by either walk that uses this.
fn children(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::Int(_)
        | Expr::BigInt(_)
        | Expr::Float(_)
        | Expr::String(_)
        | Expr::Bytes(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Super
        | Expr::Variable(_) => Vec::new(),
        Expr::NilCheck { value, .. } | Expr::OptionalChain(value) => vec![value],
        // Hoisted away by the parser; its body has its own scope regardless.
        Expr::Lambda { .. } => Vec::new(),
        Expr::Await(inner) | Expr::Yield(inner) | Expr::YieldFrom(inner) => vec![inner],
        Expr::Spread { value, .. } | Expr::Walrus { value, .. } => vec![value],
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => items.iter().collect(),
        Expr::Dict(entries) => entries.iter().flat_map(|(k, v)| [k, v]).collect(),
        Expr::Compare { first, rest } => {
            std::iter::once(&**first).chain(rest.iter().map(|(_, e)| e)).collect()
        }
        Expr::Conditional { condition, then_val, else_val } => vec![condition, then_val, else_val],
        Expr::UnaryOp { operand, .. }
        | Expr::AddressOf { target: operand, .. }
        | Expr::Cast { value: operand, .. } => vec![operand],
        Expr::Index { array, index } => vec![array, index],
        Expr::Comprehension { element, value, iterable, condition, .. } => {
            let mut out: Vec<&Expr> = vec![iterable, element];
            out.extend(value.iter().map(|v| &**v));
            out.extend(condition.iter().map(|c| &**c));
            out
        }
        Expr::Slice { array, start, end, step } => {
            let mut out: Vec<&Expr> = vec![array];
            out.extend([start, end, step].into_iter().flatten().map(|b| &**b));
            out
        }
        Expr::BinaryOp { left, right, .. } => vec![left, right],
        Expr::Call { callee, arguments, keywords } => std::iter::once(&**callee)
            .chain(arguments)
            .chain(keywords.iter().map(|(_, v)| v))
            .collect(),
        Expr::PropertyAccess { obj, .. } => vec![obj],
        Expr::Instantiate { arguments, keywords, .. } => {
            arguments.iter().chain(keywords.iter().map(|(_, v)| v)).collect()
        }
    }
}

/// A comprehension's variable outlives it — Blaze binds it in the enclosing
/// scope, as a `for` does (`tests/cases/comprehensions.bl` pins this) — so it
/// is a binding of that scope.
fn bind_comprehensions(e: &Expr, out: &mut HashSet<String>) {
    if let Expr::Comprehension { variable, unpack, .. } = e {
        out.insert(variable.clone());
        out.extend(crate::ast::Target::names(unpack));
    }
    // `(n := ...)` binds in the enclosing scope for the same reason.
    if let Expr::Walrus { name, .. } = e {
        out.insert(name.clone());
    }
    for child in children(e) {
        bind_comprehensions(child, out);
    }
}

/// The expressions a statement evaluates itself, not those in nested bodies.
fn statement_exprs(stmt: &Statement) -> Vec<&Expr> {
    match &stmt.node {
        StatementNode::Assignment { values, .. } => values.iter().collect(),
        StatementNode::SetProperty { obj, value, .. } => vec![obj, value],
        StatementNode::SetIndex { target, index, value } => vec![target, index, value],
        StatementNode::SetSlice { target, start, end, step, value } => {
            let mut out = vec![target, value];
            out.extend([start, end, step].into_iter().flatten().map(|b| &**b));
            out
        }
        StatementNode::CompoundAssign { target, value, .. } => vec![target, value],
        StatementNode::IfBlock { condition, .. } | StatementNode::WhileBlock { condition, .. } => {
            vec![condition]
        }
        StatementNode::ForBlock { iterable, .. } => vec![iterable],
        StatementNode::Return(value) => value.iter().collect(),
        StatementNode::ExprStatement(e) | StatementNode::Throw(Some(e)) | StatementNode::Delete(e) => vec![e],
        StatementNode::Throw(None) => vec![],
        StatementNode::Assert(condition, message) => {
            std::iter::once(condition).chain(message.iter()).collect()
        }
        StatementNode::WithBlock { value, .. } => vec![value],
        StatementNode::Match { subject, arms } => std::iter::once(subject)
            .chain(arms.iter().filter_map(|arm| arm.guard.as_ref()))
            .collect(),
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

/// Expression statements that cannot do anything: `x`, `3`, `a + b`, and above
/// all `a == b` where `a = b` was meant. Statements need no separator in Blaze,
/// so a stray word or a mistyped `=` parses and silently does nothing.
///
/// Only expressions built entirely from names, number/bool/nil literals,
/// operators, comparisons, conditionals, and containers of those count.
/// Anything that could have an effect is left alone: a call (an f-string is
/// one), `await`/`yield`, an attribute (it may run a `@property`), an index (it
/// may run `__getitem__`, or be there to raise), and a lone string, which is how
/// Python writes a docstring.
pub fn pointless_statements(program: &Program) -> Vec<Warning> {
    let mut out = Vec::new();
    pointless_in(&program.statements, &mut out);
    for func in &program.functions {
        pointless_in(&func.body, &mut out);
    }
    for class in &program.classes {
        for method in &class.methods {
            pointless_in(&method.body, &mut out);
        }
    }
    out
}

fn pointless_in(statements: &[Statement], out: &mut Vec<Warning>) {
    for stmt in statements {
        match &stmt.node {
            StatementNode::ExprStatement(e) if is_pure(e) && !matches!(e, Expr::String(_)) => {
                let message = match e {
                    Expr::Compare { rest, .. }
                        if rest.len() == 1 && matches!(rest[0].0, crate::ast::Operator::Eq) =>
                    {
                        "this comparison has no effect; did you mean '=' (assignment)?".to_string()
                    }
                    _ => "this statement has no effect".to_string(),
                };
                out.push(Warning { span: Some(stmt.span.clone()), message });
            }
            StatementNode::NestedFunction(def) => pointless_in(&def.body, out),
            StatementNode::IfBlock { body, else_body, .. } => {
                pointless_in(body, out);
                if let Some(else_body) = else_body {
                    pointless_in(else_body, out);
                }
            }
            StatementNode::WhileBlock { body, .. }
            | StatementNode::ForBlock { body, .. }
            | StatementNode::WithBlock { body, .. }
            | StatementNode::Unsafe { body } => pointless_in(body, out),
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                pointless_in(try_body, out);
                for clause in catches {
                    pointless_in(&clause.body, out);
                }
                if let Some(finally_body) = finally_body {
                    pointless_in(finally_body, out);
                }
            }
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    pointless_in(&arm.body, out);
                }
            }
            _ => {}
        }
    }
}

/// Built only from parts that cannot have an effect. Exhaustive on purpose: a
/// new `Expr` variant must be classified before this compiles.
fn is_pure(e: &Expr) -> bool {
    match e {
        Expr::Int(_)
        | Expr::BigInt(_)
        | Expr::Float(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::String(_)
        | Expr::Bytes(_)
        | Expr::Variable(_)
        | Expr::Lambda { .. } => true,
        Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => items.iter().all(is_pure),
        Expr::Dict(entries) => entries.iter().all(|(k, v)| is_pure(k) && is_pure(v)),
        Expr::Compare { first, rest } => is_pure(first) && rest.iter().all(|(_, e)| is_pure(e)),
        Expr::Conditional { condition, then_val, else_val } => {
            is_pure(condition) && is_pure(then_val) && is_pure(else_val)
        }
        Expr::UnaryOp { operand, .. }
        | Expr::AddressOf { target: operand, .. }
        | Expr::Cast { value: operand, .. } => is_pure(operand),
        Expr::BinaryOp { left, right, .. } => is_pure(left) && is_pure(right),
        // A chain may call a method or read a property; neither is pure.
        Expr::NilCheck { value, .. } | Expr::OptionalChain(value) => is_pure(value),
        Expr::Await(_)
        | Expr::Yield(_)
        | Expr::YieldFrom(_)
        | Expr::Spread { .. }
        | Expr::Walrus { .. }
        | Expr::Index { .. }
        | Expr::Comprehension { .. }
        | Expr::Slice { .. }
        | Expr::Call { .. }
        | Expr::PropertyAccess { .. }
        | Expr::Super
        | Expr::Instantiate { .. } => false,
    }
}

/// Every name a block of statements binds, not descending into nested function
/// bodies (whose names are their own) but including the nested function's name.
pub(crate) fn bind_all(statements: &[Statement], out: &mut HashSet<String>) {
    for stmt in statements {
        for e in statement_exprs(stmt) {
            bind_comprehensions(e, out);
        }
        match &stmt.node {
            StatementNode::Assignment { names, .. } => out.extend(names.iter().cloned()),
            StatementNode::ForBlock { loop_variable, body, .. } => {
                out.insert(loop_variable.clone());
                bind_all(body, out);
            }
            StatementNode::Import { name, .. } => {
                out.insert(name.clone());
            }
            StatementNode::ImportFrom { names, .. } => out.extend(names.iter().cloned()),
            StatementNode::WithBlock { name, body, .. } => {
                if let Some(name) = name {
                    out.insert(name.clone());
                }
                bind_all(body, out);
            }
            StatementNode::NestedFunction(def) => {
                out.insert(def.name.clone());
            }
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                bind_all(try_body, out);
                for clause in catches {
                    out.insert(clause.name.clone());
                    bind_all(&clause.body, out);
                }
                if let Some(finally_body) = finally_body {
                    bind_all(finally_body, out);
                }
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                bind_all(body, out);
                if let Some(else_body) = else_body {
                    bind_all(else_body, out);
                }
            }
            StatementNode::WhileBlock { body, .. } | StatementNode::Unsafe { body } => bind_all(body, out),
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    bind_pattern(&arm.pattern, out);
                    bind_all(&arm.body, out);
                }
            }
            // `nonlocal x` refers to an enclosing function's `x`, which that
            // function binds; `global x` is collected as a module name.
            StatementNode::Global(_)
            | StatementNode::Nonlocal(_)
            | StatementNode::SetProperty { .. }
            | StatementNode::SetIndex { .. }
            | StatementNode::SetSlice { .. }
            | StatementNode::CompoundAssign { .. }
            | StatementNode::Return(_)
            | StatementNode::ExprStatement(_)
            | StatementNode::Break
            | StatementNode::Continue
            | StatementNode::Throw(_)
            | StatementNode::Assert(..)
            | StatementNode::Delete(_) => {}
        }
    }
}

fn bind_pattern(pattern: &Pattern, out: &mut HashSet<String>) {
    match pattern {
        Pattern::Wildcard | Pattern::Literal(_) => {}
        Pattern::Capture(name) => {
            out.insert(name.clone());
        }
        Pattern::Sequence { before, rest, after } => {
            for p in before.iter().chain(after) {
                bind_pattern(p, out);
            }
            if let Some(Some(name)) = rest {
                out.insert(name.clone());
            }
        }
        Pattern::Mapping(entries) => {
            for (_, p) in entries {
                bind_pattern(p, out);
            }
        }
        Pattern::Class { fields, .. } => {
            for (_, p) in fields {
                bind_pattern(p, out);
            }
        }
        Pattern::Or(alternatives) => {
            for p in alternatives {
                bind_pattern(p, out);
            }
        }
        Pattern::As(p, name) => {
            bind_pattern(p, out);
            out.insert(name.clone());
        }
        Pattern::Enum { args, .. } => {
            for p in args {
                bind_pattern(p, out);
            }
        }
    }
}

/// Names declared `global` anywhere in a body, including nested functions':
/// each is a module name, whichever function assigns it.
fn collect_globals(statements: &[Statement], out: &mut HashSet<String>) {
    for stmt in statements {
        match &stmt.node {
            StatementNode::Global(names) => out.extend(names.iter().cloned()),
            StatementNode::NestedFunction(def) => collect_globals(&def.body, out),
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_globals(body, out);
                if let Some(else_body) = else_body {
                    collect_globals(else_body, out);
                }
            }
            StatementNode::WhileBlock { body, .. }
            | StatementNode::ForBlock { body, .. }
            | StatementNode::WithBlock { body, .. }
            | StatementNode::Unsafe { body } => collect_globals(body, out),
            StatementNode::TryCatch { try_body, catches, finally_body } => {
                collect_globals(try_body, out);
                for clause in catches {
                    collect_globals(&clause.body, out);
                }
                if let Some(finally_body) = finally_body {
                    collect_globals(finally_body, out);
                }
            }
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    collect_globals(&arm.body, out);
                }
            }
            StatementNode::Assignment { .. }
            | StatementNode::SetProperty { .. }
            | StatementNode::SetIndex { .. }
            | StatementNode::SetSlice { .. }
            | StatementNode::CompoundAssign { .. }
            | StatementNode::Return(_)
            | StatementNode::ExprStatement(_)
            | StatementNode::Import { .. }
            | StatementNode::ImportFrom { .. }
            | StatementNode::Break
            | StatementNode::Continue
            | StatementNode::Nonlocal(_)
            | StatementNode::Throw(_)
            | StatementNode::Assert(..)
            | StatementNode::Delete(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chumsky::Parser;
    use logos::Logos;

    fn undefined(source: &str) -> Vec<String> {
        let tokens = crate::lexer::Token::lexer(source)
            .spanned()
            .filter_map(|(t, s)| t.ok().map(|t| (t, s)));
        let stream = chumsky::Stream::from_iter(source.len()..source.len(), tokens);
        let program = crate::parser::program_parser().parse(stream).expect("parses");
        undefined_names(&program).into_iter().map(|w| w.message).collect()
    }

    #[test]
    fn typos_are_reported_wherever_they_are() {
        let found = undefined(
            "def f(items) {\n    total = 0\n    for x in items { total += x }\n    return totl\n}\n\
             def g() {\n    def inner() { return missing }\n    return inner\n}\n\
             ys = [y for y in range(3) if y > limitt]\n\
             print(f\"{lenn(ys)}\")\n\
             p = new Pointt(1)\n\
             class Wrapper extends Nowhere { }\n",
        );
        assert_eq!(
            found,
            vec![
                "'limitt' is not defined",
                "'lenn' is not defined; did you mean 'len'?",
                "'Pointt' is not defined",
                "'totl' is not defined; did you mean 'total'?",
                "'missing' is not defined",
                "'Nowhere' is not defined",
            ]
        );
        // Neighbouring letters swapped is the commonest typo, and one edit.
        assert_eq!(
            undefined("item = 1\nprint(itme)\n"),
            vec!["'itme' is not defined; did you mean 'item'?"]
        );
    }

    #[test]
    fn every_way_of_binding_a_name_counts() {
        let found = undefined(
            "import json\nfrom math import sqrt\n\
             def later_user() { return later() + CONST }\n\
             def later() { return 1 }\n\
             CONST = 2\n\
             def sets() {\n    global made\n    made = 1\n}\n\
             def counter() {\n    n = 0\n    def bump() {\n        nonlocal n\n        n += 1\n        return n\n    }\n    return bump\n}\n\
             def varargs(a, *rest) { return [a, rest] }\n\
             def pattern(v) {\n    match v {\n        case [first, ...others] { return [first, others] }\n        case {\"k\": inner} as whole { return [inner, whole] }\n    }\n}\n\
             try { x = 1 } catch err { print(err) }\n\
             with open(\"f\", \"r\") as handle { print(handle) }\n\
             squares = [k * k for k in range(3)]\n\
             print(k, made, json, sqrt, StopIteration, ValueError, print, len)\n",
        );
        assert!(found.is_empty(), "{:?}", found);
    }

    fn pointless(source: &str) -> Vec<String> {
        let tokens = crate::lexer::Token::lexer(source)
            .spanned()
            .filter_map(|(t, s)| t.ok().map(|t| (t, s)));
        let stream = chumsky::Stream::from_iter(source.len()..source.len(), tokens);
        let program = crate::parser::program_parser().parse(stream).expect("parses");
        pointless_statements(&program)
            .into_iter()
            .map(|w| format!("{}: {}", &source[w.span.unwrap()], w.message))
            .collect()
    }

    #[test]
    fn statements_that_do_nothing_are_reported() {
        let found = pointless(
            "total = 0\n\
             for i in range(3) {\n    total == total + i\n}\n\
             def f(x) {\n    x + 1\n    return x\n}\n\
             count = 1 extra\n",
        );
        assert_eq!(
            found,
            vec![
                "total == total + i: this comparison has no effect; did you mean '=' (assignment)?",
                "extra: this statement has no effect",
                "x + 1: this statement has no effect",
            ]
        );
    }

    #[test]
    fn anything_that_could_have_an_effect_is_left_alone() {
        let found = pointless(
            "\"a docstring-style string\"\n\
             print(1)\n\
             f\"{print(2)}\"\n\
             d = {}\n\
             d[\"k\"] if false else nil\n\
             obj = nil\n\
             def g() {\n    yield 1\n}\n",
        );
        // A conditional over an index still has the index in it.
        assert!(found.is_empty(), "{:?}", found);
    }

    /// The guard against false positives: every Blaze program in the
    /// repository, standard library included, is correct, so the only name any
    /// of them may be told is undefined is the one a test uses on purpose.
    #[test]
    fn the_repository_corpus_has_no_undefined_names_or_pointless_statements() {
        fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|e| e == "bl") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    let tokens = crate::lexer::Token::lexer(&source)
                        .spanned()
                        .filter_map(|(t, s)| t.ok().map(|t| (t, s)));
                    let stream = chumsky::Stream::from_iter(source.len()..source.len(), tokens);
                    let Ok(program) = crate::parser::program_parser().parse(stream) else {
                        continue;
                    };
                    for warning in undefined_names(&program).into_iter().chain(pointless_statements(&program)) {
                        found.push(format!("{}: {}", path.display(), warning.message));
                    }
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut found = Vec::new();
        for dir in ["src", "tests", "lsp"] {
            walk(&root.join(dir), &mut found);
        }
        // Cases that use an undefined name on purpose, to test what happens.
        let intended = [
            ("exception_types.bl", "'undefined_name' is not defined"),
            ("inheritance_modules.bl", "'Nowhere' is not defined"),
            // An alias binds only the alias, and a function's imports are local.
            ("import_alias.bl", "'math' is not defined; did you mean 'maths'?"),
            ("import_alias.bl", "'sqrt' is not defined; did you mean 'sort'?"),
            ("import_alias.bl", "'st' is not defined"),
        ];
        found.retain(|f| {
            !intended
                .iter()
                .any(|(file, message)| f.contains(file) && f.ends_with(message))
        });
        assert!(found.is_empty(), "{:#?}", found);
    }
}
