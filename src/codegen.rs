use crate::ast::{
    BlazeType, ClassDef, CompKind, EnumDef, Expr, ExternFn, FunctionDef, GlobalDecl, Operator,
    Param, Pattern, Program, Statement, StatementNode, StructDef,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

/// A construct this backend cannot lower to C.
///
/// The transpiler covers a small subset of the language, and every arm outside
/// that subset used to fall through to `val_nil()` — so a program using classes
/// or `break` produced C that compiled cleanly and did the wrong thing. This
/// type is how those constructs are reported instead of silently dropped;
/// `blaze compile` refuses to emit a file when any are found.
#[derive(Debug, Clone, PartialEq)]
pub struct Unsupported {
    /// The construct, phrased for a diagnostic: "class `Point`", "`break`".
    pub what: String,
    /// Byte range of the *enclosing statement*. `Expr` carries no span of its
    /// own, so an offending expression is reported at the statement holding it.
    /// `None` where even that is unavailable, as in an empty class body.
    pub span: Option<Range<usize>>,
}

/// Target lowering mode for the C transpiler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodegenMode {
    /// Hosted C99/C11 with dynamic `Value` boxing and `<stdio.h>`/`<stdlib.h>`.
    #[default]
    Hosted,
    /// Pure freestanding C11 (`<stdint.h>`, `<stdbool.h>`, `<stddef.h>`) with
    /// native C types and zero heap/libc runtime.
    Freestanding,
}

/// Binary operators `transpile_expr` actually emits. Anything else would fall
/// through to `val_nil()`, so it is rejected up front. Keep this in sync with
/// the `match operator` arm below.
const SUPPORTED_OPS: &[Operator] = &[
    Operator::Add,
    Operator::Sub,
    Operator::Mul,
    Operator::Div,
    Operator::FloorDiv,
    Operator::Mod,
    Operator::Pow,
    Operator::BitAnd,
    Operator::BitOr,
    Operator::BitXor,
    Operator::Shl,
    Operator::Shr,
];

/// Unary operators `transpile_expr` actually emits.
const SUPPORTED_UNARY_OPS: &[Operator] = &[
    Operator::Neg,
    Operator::Not,
    Operator::BitNot,
];

/// Comparisons the backend emits. These never appear in a `BinaryOp` — the
/// parser routes every comparison through `Expr::Compare`, even an unchained
/// one — which is why they are listed separately.
const SUPPORTED_COMPARISONS: &[Operator] = &[
    Operator::Eq,
    Operator::NotEq,
    Operator::Lt,
    Operator::Gt,
    Operator::LessEq,
    Operator::GreaterEq,
    Operator::In,
    Operator::NotIn,
];

/// Builtins the backend open-codes. Every other call must resolve to a
/// user-defined function, or the emitted C would reference a `func_*` symbol
/// that does not exist.
const SUPPORTED_BUILTINS: &[&str] = &["print", "len", "range", "str", "int", "float", "bool", "abs"];

/// Every construct in `program` that the hosted C backend cannot lower, in
/// source order. An empty result means `transpile` will produce faithful C.
pub fn unsupported_constructs(program: &Program) -> Vec<Unsupported> {
    unsupported_constructs_for_mode(program, CodegenMode::Hosted)
}

/// Every construct in `program` that the C backend cannot lower in `mode`, in
/// source order.
pub fn unsupported_constructs_for_mode(program: &Program, mode: CodegenMode) -> Vec<Unsupported> {
    let mut known_struct_methods = HashSet::new();
    for s in &program.structs {
        for m in &s.methods {
            known_struct_methods.insert(m.name.clone());
        }
    }
    let mut scan = Scan {
        found: Vec::new(),
        known_funcs: program
            .functions
            .iter()
            .map(|f| f.name.clone())
            .chain(program.externs.iter().map(|e| e.name.clone()))
            .collect(),
        known_externs: program.externs.iter().map(|e| e.name.clone()).collect(),
        known_classes: program.classes.iter().map(|c| c.name.clone()).collect(),
        known_structs: program.structs.iter().map(|s| s.name.clone()).collect(),
        known_enums: program.enums.iter().map(|e| e.name.clone()).collect(),
        known_struct_methods,
        known_globals: program.globals.iter().map(|g| g.name.clone()).collect(),
        span: None,
        mode,
    };

    if mode == CodegenMode::Freestanding {
        for class in &program.classes {
            scan.span = class_span(class);
            scan.reject(format!("class `{}`", class.name));
        }
        for s in &program.structs {
            for m in &s.methods {
                scan.function(m);
            }
        }
    } else {
        for class in &program.classes {
            for m in &class.methods {
                scan.function(m);
            }
        }
        for s in &program.structs {
            for m in &s.methods {
                scan.function(m);
            }
        }
    }
    for func in &program.functions {
        scan.function(func);
    }
    scan.block(&program.statements);

    // `Program` groups classes and functions ahead of the top-level statements,
    // so walk order is not source order. Sort, or a diagnostic for line 1 would
    // print after one for line 11.
    scan.found
        .sort_by_key(|u| u.span.as_ref().map_or(0, |s| s.start));
    scan.found
}

/// A class has no span of its own, so borrow one from the first thing inside it
/// — close enough to point a reader at the right line.
fn class_span(class: &ClassDef) -> Option<Range<usize>> {
    class
        .fields
        .first()
        .or_else(|| class.methods.first().and_then(|m| m.body.first()))
        .map(|s| s.span.clone())
}

struct Scan {
    found: Vec<Unsupported>,
    known_funcs: HashSet<String>,
    known_externs: HashSet<String>,
    known_classes: HashSet<String>,
    known_structs: HashSet<String>,
    known_enums: HashSet<String>,
    known_struct_methods: HashSet<String>,
    known_globals: HashSet<String>,
    span: Option<Range<usize>>,
    mode: CodegenMode,
}

/// The name given by `@export("name")`.
fn export_name(func: &FunctionDef) -> Option<String> {
    func.decorators.iter().find_map(|d| match d {
        Expr::Call { callee, arguments, .. } if matches!(&**callee, Expr::Variable(n) if n == "export") => {
            match arguments.first() {
                Some(Expr::String(s)) => Some(s.clone()),
                _ => None,
            }
        }
        _ => None,
    })
}

/// `@naked`: the compiler adds no code of its own, so the body is all `asm`.
fn is_naked(func: &FunctionDef) -> bool {
    func.decorators.iter().any(|d| matches!(d, Expr::Variable(n) if n == "naked"))
}

fn only_asm(body: &[Statement]) -> bool {
    body.iter().all(|s| match &s.node {
        StatementNode::Unsafe { body } => only_asm(body),
        StatementNode::ExprStatement(Expr::Call { callee, .. }) => {
            matches!(&**callee, Expr::Variable(n) if n == "asm")
        }
        _ => false,
    })
}

fn is_allowed_freestanding_decorator(dec: &Expr) -> bool {
    match dec {
        Expr::Variable(name) => matches!(name.as_str(), "freestanding" | "strict" | "interrupt" | "naked"),
        Expr::Call {
            callee,
            arguments,
            keywords,
        } if keywords.is_empty() && arguments.len() == 1 => {
            matches!(
                &**callee,
                Expr::Variable(name)
                    if matches!(name.as_str(), "section" | "export" | "wasm_export" | "c_import" | "link")
            ) && matches!(&arguments[0], Expr::String(_))
        }
        _ => false,
    }
}

/// Decorated `def`s in Blaze also emit a top-level `f = dec(f)` assignment in
/// `Program::statements`; in freestanding mode the decorator is lowered as a C
/// attribute on the function itself, so this desugared call is a no-op.
fn is_freestanding_decorator_desugar(stmt: &Statement, known_funcs: &HashSet<String>) -> bool {
    if let StatementNode::Assignment { names, values, .. } = &stmt.node {
        if names.len() == 1 && values.len() == 1 && known_funcs.contains(&names[0]) {
            let mut cur = &values[0];
            let mut saw_decorator = false;
            while let Expr::Call {
                callee,
                arguments,
                keywords,
            } = cur
            {
                if !keywords.is_empty()
                    || arguments.len() != 1
                    || !is_allowed_freestanding_decorator(callee)
                {
                    return false;
                }
                saw_decorator = true;
                cur = &arguments[0];
            }
            return saw_decorator && matches!(cur, Expr::Variable(arg) if arg == &names[0]);
        }
    }
    false
}

impl Scan {
    fn reject(&mut self, what: String) {
        self.found.push(Unsupported {
            what,
            span: self.span.clone(),
        });
    }

    fn function(&mut self, func: &FunctionDef) {
        // Point at the body, since the `def` line itself has no span.
        self.span = func.body.first().map(|s| s.span.clone());

        if !func.decorators.is_empty() {
            let allowed_in_freestanding = self.mode == CodegenMode::Freestanding
                && func.decorators.iter().all(is_allowed_freestanding_decorator);
            let allowed_strict_hosted = self.mode == CodegenMode::Hosted
                && func.decorators.iter().all(|d| matches!(d, Expr::Variable(n) if n == "strict"));
            if !allowed_in_freestanding && !allowed_strict_hosted {
                self.reject(format!("decorator on `{}`", func.name));
            }
        }
        if is_naked(func) && !only_asm(&func.body) {
            self.reject(format!("anything but `asm(...)` in `@naked` function `{}`", func.name));
        }
        if func.kwarg.is_some() {
            self.reject(format!("keyword arguments collector (`**`) in `{}`", func.name));
        }
        if func.vararg.is_some() {
            self.reject(format!("varargs in `{}`", func.name));
        }
        if func.params.iter().any(|p| p.default.is_some()) {
            self.reject(format!("default argument in `{}`", func.name));
        }
        let mut hidden: Vec<String> = crate::kernel_rules::own_names(&func.body)
            .into_iter()
            .filter(|n| self.known_globals.contains(n) && !func.params.iter().any(|p| &p.name == n))
            .collect();
        hidden.sort();
        for name in hidden {
            if let Some(span) = crate::kernel_rules::used_before_local(&func.body, &name) {
                self.span = Some(span);
                self.reject(crate::kernel_rules::used_before_local_message(&name));
            }
        }
        self.block(&func.body);
    }

    fn pattern(&mut self, pat: &Pattern) {
        match pat {
            Pattern::Wildcard | Pattern::Capture(_) => {}
            Pattern::Literal(e) => match e {
                Expr::Int(_) | Expr::Bool(_) | Expr::Nil => {}
                _ => self.reject("non-scalar literal pattern in freestanding mode".into()),
            },
            Pattern::Enum { args, .. } => {
                for a in args {
                    self.pattern(a);
                }
            }
            Pattern::Or(alts) => {
                for a in alts {
                    self.pattern(a);
                }
            }
            Pattern::As(inner, _) => self.pattern(inner),
            _ => self.reject("unsupported pattern in freestanding mode".into()),
        }
    }

    fn block(&mut self, stmts: &[Statement]) {
        for stmt in stmts {
            self.statement(stmt);
        }
    }

    fn statement(&mut self, stmt: &Statement) {
        self.span = Some(stmt.span.clone());

        if is_freestanding_decorator_desugar(stmt, &self.known_funcs) {
            return;
        }

        match &stmt.node {
            StatementNode::Assignment { names, values, star, .. } => {
                // Sequence unpacking into multiple targets is supported with a single RHS
                // in Hosted mode (e.g. `a, b = await aio.gather(...)`), without `*rest`;
                // multi-value swaps (`a, b = b, a`) work in both modes.
                if star.is_some()
                    || (names.len() != values.len()
                        && !(self.mode == CodegenMode::Hosted
                            && values.len() == 1
                            && !names.is_empty()))
                {
                    self.reject("sequence unpacking".into());
                }
                for value in values {
                    self.expr(value);
                }
            }
            StatementNode::ExprStatement(expr) => self.expr(expr),
            StatementNode::IfBlock {
                condition,
                body,
                else_body,
            } => {
                self.expr(condition);
                self.block(body);
                if let Some(else_body) = else_body {
                    self.block(else_body);
                }
            }
            StatementNode::WhileBlock { condition, body } => {
                self.expr(condition);
                self.block(body);
            }
            StatementNode::ForBlock { iterable, body, .. } => {
                self.expr(iterable);
                self.block(body);
            }
            StatementNode::Return(expr) => {
                if let Some(expr) = expr {
                    self.expr(expr);
                }
            }
            StatementNode::Break | StatementNode::Continue => {}
            StatementNode::SetIndex {
                target,
                index,
                value,
            } => {
                self.expr(target);
                self.expr(index);
                self.expr(value);
            }
            StatementNode::SetProperty {
                obj,
                value,
                ..
            } => {
                self.expr(obj);
                self.expr(value);
            }
            StatementNode::CompoundAssign {
                target,
                operator,
                value,
            } => {
                if !SUPPORTED_OPS.contains(operator) {
                    self.reject(format!("operator `{}`", render_op(operator)));
                }
                if !matches!(target, Expr::Variable(_) | Expr::PropertyAccess { .. } | Expr::Index { .. }) {
                    self.reject("compound assignment to this target".to_string());
                }
                self.expr(target);
                self.expr(value);
            }
            StatementNode::Unsafe { body } => {
                self.block(body);
            }
            StatementNode::Match { subject, arms } if self.mode == CodegenMode::Freestanding => {
                self.expr(subject);
                for arm in arms {
                    self.pattern(&arm.pattern);
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.block(&arm.body);
                }
            }
            StatementNode::TryCatch {
                try_body,
                catches,
                finally_body,
            } if self.mode == CodegenMode::Hosted => {
                self.block(try_body);
                for c in catches {
                    self.block(&c.body);
                }
                if let Some(fb) = finally_body {
                    self.block(fb);
                }
            }
            // An `as` falls through to the rejection: the emitted C names a
            // module's functions by the module, so an alias would be ignored.
            StatementNode::Import { module: m, name }
                if self.mode == CodegenMode::Hosted
                    && m == name
                    && matches!(m.as_str(), "json" | "sqlite" | "aio" | "sys") => {}
            StatementNode::ImportFrom { module, names, members }
                if self.mode == CodegenMode::Hosted
                    && names == members
                    && matches!(module.as_str(), "json" | "sqlite" | "aio" | "sys") => {}
            StatementNode::Global(_) if self.mode == CodegenMode::Hosted => {}
            // Plain assignment already writes a kernel global, so this only says so.
            StatementNode::Global(names) if names.iter().all(|n| self.known_globals.contains(n)) => {}
            StatementNode::Throw(opt) if self.mode == CodegenMode::Hosted => {
                if let Some(e) = opt {
                    self.expr(e);
                }
            }
            StatementNode::Assert(cond, msg) if self.mode == CodegenMode::Hosted => {
                self.expr(cond);
                if let Some(m) = msg {
                    self.expr(m);
                }
            }
            other => {
                let what = match other {
                    StatementNode::SetProperty { .. } => "property assignment",
                    StatementNode::SetIndex { .. } => "index assignment",
                    StatementNode::SetSlice { .. } => "slice assignment",
                    StatementNode::CompoundAssign { .. } => "compound assignment",
                    StatementNode::Import { .. } => "`import`",
                    StatementNode::ImportFrom { .. } => "`from ... import`",
                    StatementNode::Global(_) => "`global`",
                    StatementNode::Nonlocal(_) => "`nonlocal`",
                    StatementNode::Throw(_) => "`throw`",
                    StatementNode::Assert(..) => "`assert`",
                    StatementNode::Delete(_) => "`del`",
                    StatementNode::WithBlock { .. } => "`with`",
                    StatementNode::NestedFunction(_) => "nested function",
                    StatementNode::TryCatch { .. } => "`try`/`catch`",
                    StatementNode::Match { .. } => "`match`",
                    _ => "statement",
                };
                self.reject(what.into());
            }
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Variable(_) => {}
            Expr::String(_) => {
                if self.mode == CodegenMode::Freestanding {
                    self.reject("string literal in freestanding mode".into());
                }
            }
            Expr::Await(inner) if self.mode == CodegenMode::Hosted => {
                self.expr(inner);
            }
            Expr::Cast { value, .. } if self.mode == CodegenMode::Hosted => {
                self.expr(value);
            }
            Expr::Bytes(_) => {}
            Expr::Comprehension {
                kind: CompKind::List,
                element,
                iterable,
                condition,
                unpack,
                ..
            } if self.mode == CodegenMode::Hosted && unpack.is_empty() => {
                self.expr(element);
                self.expr(iterable);
                if let Some(c) = condition {
                    self.expr(c);
                }
            }
            Expr::UnaryOp { operator, operand } => {
                if !SUPPORTED_UNARY_OPS.contains(operator) {
                    self.reject(format!("unary operator `{}`", render_op(operator)));
                }
                self.expr(operand);
            }
            Expr::BinaryOp {
                left,
                operator,
                right,
            } => {
                let supported =
                    SUPPORTED_OPS.contains(operator) || matches!(operator, Operator::And | Operator::Or);
                if !supported {
                    self.reject(format!("operator `{}`", render_op(operator)));
                }
                self.expr(left);
                self.expr(right);
            }
            Expr::Index { array, index } => {
                self.expr(array);
                self.expr(index);
            }
            Expr::Conditional {
                condition,
                then_val,
                else_val,
            } => {
                self.expr(condition);
                self.expr(then_val);
                self.expr(else_val);
            }
            Expr::List(items) => {
                for item in items {
                    self.expr(item);
                }
            }
            Expr::Dict(entries) if self.mode == CodegenMode::Hosted => {
                for (k, v) in entries {
                    self.expr(k);
                    self.expr(v);
                }
            }
            Expr::PropertyAccess { obj, .. } => {
                self.expr(obj);
            }
            Expr::Slice {
                array,
                start,
                end,
                step,
            } => {
                if self.mode == CodegenMode::Freestanding && step.is_some() {
                    self.reject("slice step in freestanding mode".into());
                }
                self.expr(array);
                if let Some(s) = start {
                    self.expr(s);
                }
                if let Some(e) = end {
                    self.expr(e);
                }
                if let Some(st) = step {
                    self.expr(st);
                }
            }
            Expr::AddressOf { target, .. } if self.mode == CodegenMode::Freestanding => {
                self.expr(target);
            }
            Expr::Cast { value, .. } if self.mode == CodegenMode::Freestanding => {
                self.expr(value);
            }
            Expr::Instantiate {
                class_name,
                arguments,
                keywords,
            } => {
                if !keywords.is_empty() {
                    self.reject("keyword argument".into());
                }
                if !self.known_structs.contains(class_name)
                    && !(self.mode == CodegenMode::Hosted && self.known_classes.contains(class_name))
                {
                    self.reject(format!("instantiation of `{}`", class_name));
                }
                for arg in arguments {
                    self.expr(arg);
                }
                for (_, value) in keywords {
                    self.expr(value);
                }
            }
            Expr::Compare { first, rest } => {
                // A chain evaluates each operand once and short-circuits; the
                // emitter has no way to express that, so only `a < b` is taken.
                if rest.len() != 1 {
                    self.reject("chained comparison".into());
                } else if !SUPPORTED_COMPARISONS.contains(&rest[0].0) {
                    self.reject(format!("operator `{}`", render_op(&rest[0].0)));
                }
                self.expr(first);
                for (_, operand) in rest {
                    self.expr(operand);
                }
            }
            Expr::Call {
                callee,
                arguments,
                keywords,
            } => {
                if !keywords.is_empty() {
                    self.reject("keyword argument".into());
                }
                match &**callee {
                    Expr::Variable(name) => match name.as_str() {
                        "len" | "str" | "int" | "float" | "bool" | "abs" if arguments.len() != 1 => {
                            self.reject(format!("`{}` with {} arguments", name, arguments.len()));
                        }
                        "range" if arguments.is_empty() || arguments.len() > 3 => {
                            self.reject(format!("`range` with {} arguments", arguments.len()));
                        }
                        "range" if self.mode == CodegenMode::Freestanding && arguments.len() != 1 => {
                            self.reject(format!("`range` with {} arguments", arguments.len()));
                        }
                        "print" if self.mode == CodegenMode::Freestanding => {
                            self.reject("`print` in freestanding mode".into());
                        }
                        "asm" if self.mode == CodegenMode::Freestanding => {
                            if arguments.len() != 1 || !matches!(&arguments[0], Expr::String(_)) {
                                self.reject("`asm` requires a single string literal".into());
                            }
                            return;
                        }
                        "c_import" | "link" => {
                            if arguments.len() != 1 || !matches!(&arguments[0], Expr::String(_)) {
                                self.reject(format!("`{}` requires a single string literal", name));
                            }
                            return;
                        }
                        "volatile_read" if self.mode == CodegenMode::Freestanding => {
                            if arguments.len() != 1 {
                                self.reject(format!("`volatile_read` with {} arguments", arguments.len()));
                            }
                        }
                        "volatile_write" if self.mode == CodegenMode::Freestanding => {
                            if arguments.len() != 2 {
                                self.reject(format!("`volatile_write` with {} arguments", arguments.len()));
                            }
                        }
                        "outb" | "outw" | "outl" if self.mode == CodegenMode::Freestanding => {
                            if arguments.len() != 2 {
                                self.reject(format!("`{}` with {} arguments", name, arguments.len()));
                            }
                        }
                        "inb" | "inw" | "inl" if self.mode == CodegenMode::Freestanding => {
                            if arguments.len() != 1 {
                                self.reject(format!("`{}` with {} arguments", name, arguments.len()));
                            }
                        }
                        _ if SUPPORTED_BUILTINS.contains(&name.as_str()) => {}
                        _ if self.mode == CodegenMode::Hosted
                            && matches!(
                                name.as_str(),
                                "bytes"
                                    | "dumps"
                                    | "loads"
                                    | "connect"
                                    | "execute"
                                    | "query"
                                    | "close"
                                    | "run"
                                    | "sleep"
                                    | "spawn"
                                    | "gather"
                                    | "channel"
                                    | "tcp_listen"
                                    | "tcp_accept"
                                    | "tcp_connect"
                                    | "tcp_read"
                                    | "tcp_read_all"
                                    | "tcp_write"
                                    | "tcp_close"
                                    | "local_address"
                            ) => {}
                        _ if self.known_funcs.contains(name) => {}
                        _ if self.known_structs.contains(name) => {}
                        _ if self.mode == CodegenMode::Hosted && self.known_classes.contains(name) => {}
                        _ => self.reject(format!("call to `{}`", name)),
                    },
                    Expr::PropertyAccess { obj, property }
                        if (self.mode == CodegenMode::Freestanding
                            && (matches!(&**obj, Expr::Variable(ename) if self.known_enums.contains(ename))
                                || self.known_struct_methods.contains(property)))
                            || self.mode == CodegenMode::Hosted =>
                    {
                        if !matches!(&**obj, Expr::Variable(ename) if self.known_enums.contains(ename)) {
                            self.expr(obj);
                        }
                    }
                    _ => {
                        self.reject("call of a computed value".into());
                        self.expr(callee);
                    }
                }
                let allow_extern_str = self.mode == CodegenMode::Freestanding
                    && matches!(&**callee, Expr::Variable(n) if self.known_externs.contains(n));
                for arg in arguments {
                    if allow_extern_str && matches!(arg, Expr::String(_)) {
                        continue;
                    }
                    self.expr(arg);
                }
                for (_, value) in keywords {
                    self.expr(value);
                }
            }
            other => {
                let what = match other {
                    Expr::Bool(_) => "boolean literal",
                    Expr::List(_) => "list literal",
                    Expr::Tuple(_) => "tuple literal",
                    Expr::Set(_) => "set literal",
                    Expr::Dict(_) => "dict literal",
                    Expr::Compare { .. } => "comparison chain",
                    Expr::Conditional { .. } => "conditional expression",
                    Expr::UnaryOp { .. } => "unary operator",
                    Expr::Index { .. } => "indexing",
                    Expr::Comprehension { .. } => "comprehension",
                    Expr::Slice { .. } => "slicing",
                    Expr::PropertyAccess { .. } => "property access",
                    Expr::Super => "`super`",
                    Expr::Instantiate { .. } => "`new`",
                    Expr::Yield(_) => "`yield` (generators need suspendable frames)",
                    Expr::YieldFrom(_) => "`yield from` (generators need suspendable frames)",
                    Expr::Await(_) => "`await` (coroutines need an event loop)",
                    // A C call's argument count is fixed where it is written.
                    Expr::Spread { map, .. } => {
                        if *map { "keyword unpacking (`f(**d)`)" } else { "argument unpacking (`f(*xs)`)" }
                    }
                    // The C runtime's `Value` holds an `int64_t`; an arbitrary-
                    // precision literal has nowhere to go.
                    Expr::BigInt(_) => "an integer too large for 64 bits",
                    Expr::Walrus { .. } => "an assignment expression (`:=`)",
                    _ => "expression",
                };
                self.reject(what.into());
            }
        }
    }
}

/// The source spelling of an operator, for diagnostics.
fn render_op(op: &Operator) -> &'static str {
    match op {
        Operator::Add => "+",
        Operator::Sub => "-",
        Operator::Mul => "*",
        Operator::Div => "/",
        Operator::FloorDiv => "//",
        Operator::Mod => "%",
        Operator::Pow => "**",
        Operator::Eq => "==",
        Operator::NotEq => "!=",
        Operator::Gt => ">",
        Operator::Lt => "<",
        Operator::LessEq => "<=",
        Operator::GreaterEq => ">=",
        Operator::And => "and",
        Operator::Or => "or",
        Operator::Coalesce => "??",
        Operator::Not => "not",
        Operator::Neg => "-",
        Operator::In => "in",
        Operator::NotIn => "not in",
        Operator::Is => "is",
        Operator::IsNot => "is not",
        Operator::BitAnd => "&",
        Operator::BitOr => "|",
        Operator::BitXor => "^",
        Operator::Shl => "<<",
        Operator::Shr => ">>",
        Operator::BitNot => "~",
    }
}

const C_RUNTIME: &str = r#"
#if !defined(_WIN32) && !defined(__APPLE__) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdbool.h>
#include <stdarg.h>
#include <math.h>
#include <inttypes.h>
#include <limits.h>
#include <setjmp.h>

typedef enum {
    VAL_NIL,
    VAL_INT,
    VAL_FLOAT,
    VAL_BOOL,
    VAL_STR,
    VAL_BYTES,
    VAL_LIST,
    VAL_DICT,
    VAL_OBJECT,
    VAL_CORO
} ValueType;

typedef struct DictEntry DictEntry;
typedef struct FieldEntry FieldEntry;
typedef struct BlazeList BlazeList;
typedef struct BlazeDict BlazeDict;
typedef struct BlazeObj BlazeObj;
typedef struct BlazeStr BlazeStr;
typedef struct BlazeBytes BlazeBytes;
typedef struct BlazeCoro BlazeCoro;
typedef struct BlazeAioReq BlazeAioReq;

typedef struct Value {
    ValueType type;
    union {
        long long int_val;
        double float_val;
        BlazeStr* str_ptr;
        BlazeBytes* bytes_ptr;
        BlazeList* list_ptr;
        BlazeDict* dict_ptr;
        BlazeObj* obj_ptr;
        BlazeCoro* coro_ptr;
    };
} Value;

struct BlazeStr {
    int rc;
    char* data;
};

struct BlazeBytes {
    int rc;
    unsigned char* data;
    int length;
};

struct BlazeCoro {
    int rc;
    int state;
    Value result;
    Value error;
    int catch_top;
    int catch_states[32];
    Value exc_val;
    int (*step)(BlazeCoro* self, int is_err, Value send_val, BlazeAioReq* out_req);
    void (*cleanup)(BlazeCoro* self);
};

struct BlazeList {
    int rc;
    Value* items;
    int length;
    int capacity;
};

struct DictEntry {
    Value key;
    Value val;
};

struct BlazeDict {
    int rc;
    DictEntry* entries;
    int length;
    int capacity;
};

struct FieldEntry {
    char* name;
    Value val;
};

struct BlazeObj {
    int rc;
    char* class_name;
    FieldEntry* fields;
    int length;
    int capacity;
};

Value val_nil() {
    Value v; v.type = VAL_NIL; v.int_val = 0; return v;
}
Value val_int(long long x) {
    Value v; v.type = VAL_INT; v.int_val = x; return v;
}
Value val_float(double x) {
    Value v; v.type = VAL_FLOAT; v.float_val = x; return v;
}
/* Booleans are a distinct type so `print(1 < 2)` shows `true`, as the
   interpreter does, rather than the `1` a plain int would give. */
Value val_bool(int x) {
    Value v; v.type = VAL_BOOL; v.int_val = x ? 1 : 0; return v;
}
char* val_strdup(const char* s) {
    char* d = malloc(strlen(s) + 1);
    if (d) strcpy(d, s);
    return d;
}

Value val_str(const char* s) {
    Value v;
    v.type = VAL_STR;
    v.str_ptr = malloc(sizeof(BlazeStr));
    v.str_ptr->rc = 1;
    v.str_ptr->data = val_strdup(s);
    return v;
}
Value val_list() {
    Value v;
    v.type = VAL_LIST;
    v.list_ptr = malloc(sizeof(BlazeList));
    v.list_ptr->rc = 1;
    v.list_ptr->length = 0;
    v.list_ptr->capacity = 4;
    v.list_ptr->items = malloc(sizeof(Value) * 4);
    return v;
}

Value val_dict() {
    Value v;
    v.type = VAL_DICT;
    v.dict_ptr = malloc(sizeof(BlazeDict));
    v.dict_ptr->rc = 1;
    v.dict_ptr->length = 0;
    v.dict_ptr->capacity = 4;
    v.dict_ptr->entries = malloc(sizeof(DictEntry) * 4);
    return v;
}

Value val_object(const char* class_name) {
    Value v;
    v.type = VAL_OBJECT;
    v.obj_ptr = malloc(sizeof(BlazeObj));
    v.obj_ptr->rc = 1;
    v.obj_ptr->class_name = val_strdup(class_name);
    v.obj_ptr->length = 0;
    v.obj_ptr->capacity = 4;
    v.obj_ptr->fields = malloc(sizeof(FieldEntry) * 4);
    return v;
}

Value blaze_retain(Value v) {
    if (v.type == VAL_STR && v.str_ptr) v.str_ptr->rc++;
    else if (v.type == VAL_BYTES && v.bytes_ptr) v.bytes_ptr->rc++;
    else if (v.type == VAL_LIST && v.list_ptr) v.list_ptr->rc++;
    else if (v.type == VAL_DICT && v.dict_ptr) v.dict_ptr->rc++;
    else if (v.type == VAL_OBJECT && v.obj_ptr) v.obj_ptr->rc++;
    else if (v.type == VAL_CORO && v.coro_ptr) v.coro_ptr->rc++;
    return v;
}

void blaze_release(Value v) {
    if (v.type == VAL_STR && v.str_ptr) {
        if (--v.str_ptr->rc <= 0) {
            free(v.str_ptr->data);
            free(v.str_ptr);
        }
    } else if (v.type == VAL_BYTES && v.bytes_ptr) {
        if (--v.bytes_ptr->rc <= 0) {
            free(v.bytes_ptr->data);
            free(v.bytes_ptr);
        }
    } else if (v.type == VAL_LIST && v.list_ptr) {
        if (--v.list_ptr->rc <= 0) {
            for (int i = 0; i < v.list_ptr->length; i++) {
                blaze_release(v.list_ptr->items[i]);
            }
            free(v.list_ptr->items);
            free(v.list_ptr);
        }
    } else if (v.type == VAL_DICT && v.dict_ptr) {
        if (--v.dict_ptr->rc <= 0) {
            for (int i = 0; i < v.dict_ptr->length; i++) {
                blaze_release(v.dict_ptr->entries[i].key);
                blaze_release(v.dict_ptr->entries[i].val);
            }
            free(v.dict_ptr->entries);
            free(v.dict_ptr);
        }
    } else if (v.type == VAL_OBJECT && v.obj_ptr) {
        if (--v.obj_ptr->rc <= 0) {
            free(v.obj_ptr->class_name);
            for (int i = 0; i < v.obj_ptr->length; i++) {
                free(v.obj_ptr->fields[i].name);
                blaze_release(v.obj_ptr->fields[i].val);
            }
            free(v.obj_ptr->fields);
            free(v.obj_ptr);
        }
    } else if (v.type == VAL_CORO && v.coro_ptr) {
        if (--v.coro_ptr->rc <= 0) {
            if (v.coro_ptr->cleanup) v.coro_ptr->cleanup(v.coro_ptr);
            blaze_release(v.coro_ptr->result);
            blaze_release(v.coro_ptr->error);
            blaze_release(v.coro_ptr->exc_val);
            free(v.coro_ptr);
        }
    }
}

static Value* blaze_tmp_buf = NULL;
static int blaze_tmp_len = 0;
static int blaze_tmp_cap = 0;

static inline int blaze_tmp_mark(void) {
    return blaze_tmp_len;
}

static inline Value blaze_tmp(Value v) {
    if (v.type >= VAL_STR) {
        if (blaze_tmp_len >= blaze_tmp_cap) {
            blaze_tmp_cap = blaze_tmp_cap ? blaze_tmp_cap * 2 : 64;
            blaze_tmp_buf = realloc(blaze_tmp_buf, sizeof(Value) * (size_t)blaze_tmp_cap);
        }
        blaze_tmp_buf[blaze_tmp_len++] = v;
    }
    return v;
}

static inline void blaze_tmp_drain(int mark) {
    while (blaze_tmp_len > mark) {
        blaze_release(blaze_tmp_buf[--blaze_tmp_len]);
    }
}

static inline size_t blaze_check_idx(long long idx, size_t len) {
    if ((unsigned long long)idx >= (unsigned long long)len) {
        fprintf(stderr, "IndexError: index %lld out of range (len=%zu)\n", idx, len);
        exit(1);
    }
    return (size_t)idx;
}

static inline double blaze_floor(double x) { return floor(x); }

static inline long long blaze_i64_mod(long long a, long long b) {
    if (b == 0) {
        fprintf(stderr, "ZeroDivisionError: integer division or modulo by zero\n");
        exit(1);
    }
    long long r = a % b;
    return (r != 0 && ((r < 0) != (b < 0))) ? (r + b) : r;
}

static inline long long blaze_i64_floordiv(long long a, long long b) {
    if (b == 0) {
        fprintf(stderr, "ZeroDivisionError: integer division or modulo by zero\n");
        exit(1);
    }
    long long q = a / b;
    long long r = a % b;
    return (r != 0 && ((r < 0) != (b < 0))) ? (q - 1) : q;
}

void list_append(Value* list, Value item) {
    if (list->type != VAL_LIST || !list->list_ptr) return;
    BlazeList* lp = list->list_ptr;
    if (lp->length >= lp->capacity) {
        lp->capacity *= 2;
        lp->items = realloc(lp->items, sizeof(Value) * lp->capacity);
    }
    lp->items[lp->length++] = item;
}

Value val_list_of(int count, ...) {
    Value list = val_list();
    va_list args;
    va_start(args, count);
    for (int i = 0; i < count; i++) {
        list_append(&list, va_arg(args, Value));
    }
    va_end(args);
    return list;
}

/* print(a, b, ...) evaluates every argument before printing any, as Python
   does. C leaves the order of function arguments unspecified, so the call is
   a comma sequence: begin, one blaze_print_arg per argument in order, end.
   Each argument is retained, since a later one may reassign and free it. A
   print inside an argument nests: its end prints only what it pushed. (An
   exception raised mid-sequence leaves its entries here unreleased.) */
Value *blaze_print_vals = NULL;
int blaze_print_len = 0, blaze_print_cap = 0;
int *blaze_print_marks = NULL;
int blaze_print_depth = 0, blaze_print_marks_cap = 0;

Value blaze_print_begin(void) {
    if (blaze_print_depth == blaze_print_marks_cap) {
        blaze_print_marks_cap = blaze_print_marks_cap ? blaze_print_marks_cap * 2 : 8;
        blaze_print_marks = realloc(blaze_print_marks, sizeof(int) * (size_t)blaze_print_marks_cap);
    }
    blaze_print_marks[blaze_print_depth++] = blaze_print_len;
    return val_nil();
}

Value blaze_print_arg(Value v) {
    if (blaze_print_len == blaze_print_cap) {
        blaze_print_cap = blaze_print_cap ? blaze_print_cap * 2 : 16;
        blaze_print_vals = realloc(blaze_print_vals, sizeof(Value) * (size_t)blaze_print_cap);
    }
    blaze_print_vals[blaze_print_len++] = blaze_retain(v);
    return val_nil();
}

int val_print(Value v);
int val_print_nested(Value v);
int blaze_print_escaped(unsigned char b, int is_bytes);

Value blaze_print_end(void) {
    int mark = blaze_print_marks[--blaze_print_depth];
    for (int i = mark; i < blaze_print_len; i++) {
        if (i > mark) printf(" ");
        val_print(blaze_print_vals[i]);
        blaze_release(blaze_print_vals[i]);
    }
    printf("\n");
    blaze_print_len = mark;
    return val_nil();
}

/* Python's repr of a float, which is the interpreter's `format_float`: the
   shortest digits that read back as the same double (the correctly rounded
   "%.*e" at the first precision that round-trips is also the nearest), laid
   out as CPython does -- exponent form outside 1e-4 <= |x| < 1e16, otherwise
   positional with at least one digit after the point -- and nan/inf spelled
   as Python spells them. "%g" was used before; its exponent cutoff moves
   with the precision, so 1e15 printed as "1e+15". */
static void blaze_format_float(double f, char *out, size_t cap) {
    if (isnan(f)) { snprintf(out, cap, "nan"); return; }
    if (isinf(f)) { snprintf(out, cap, f < 0 ? "-inf" : "inf"); return; }
    if (f == 0.0) { snprintf(out, cap, signbit(f) ? "-0.0" : "0.0"); return; }
    char e[40];
    for (int p = 0; p <= 16; p++) {
        snprintf(e, sizeof(e), "%.*e", p, f);
        if (strtod(e, NULL) == f) break;
    }
    const char *s = e;
    int neg = 0;
    if (*s == '-') { neg = 1; s++; }
    char d[24];
    int nd = 0;
    for (; *s && *s != 'e'; s++) if (*s != '.') d[nd++] = *s;
    int n = atoi(s + 1);
    char body[64];
    int k = 0;
    if (n < -4 || n >= 16) {
        body[k++] = d[0];
        if (nd > 1) { body[k++] = '.'; for (int i = 1; i < nd; i++) body[k++] = d[i]; }
        snprintf(body + k, sizeof(body) - k, "e%c%02d", n < 0 ? '-' : '+', n < 0 ? -n : n);
    } else if (n < 0) {
        body[k++] = '0'; body[k++] = '.';
        for (int i = 0; i < -n - 1; i++) body[k++] = '0';
        for (int i = 0; i < nd; i++) body[k++] = d[i];
        body[k] = 0;
    } else if (nd <= n + 1) {
        for (int i = 0; i < nd; i++) body[k++] = d[i];
        for (int i = nd; i < n + 1; i++) body[k++] = '0';
        body[k++] = '.'; body[k++] = '0'; body[k] = 0;
    } else {
        for (int i = 0; i <= n; i++) body[k++] = d[i];
        body[k++] = '.';
        for (int i = n + 1; i < nd; i++) body[k++] = d[i];
        body[k] = 0;
    }
    snprintf(out, cap, "%s%s", neg ? "-" : "", body);
}

int val_print(Value v) {
    if (v.type == VAL_INT) return printf("%" PRId64, (int64_t)v.int_val);
    else if (v.type == VAL_BOOL) return printf(v.int_val ? "true" : "false");
    else if (v.type == VAL_FLOAT) {
        char buf[64];
        blaze_format_float(v.float_val, buf, sizeof(buf));
        return printf("%s", buf);
    }
    else if (v.type == VAL_STR) return printf("%s", v.str_ptr->data);
    else if (v.type == VAL_BYTES) {
        /* The interpreter's `format_bytes`: double quotes, Python's escapes. */
        int c = printf("b\"");
        for (int i = 0; i < v.bytes_ptr->length; i++) {
            c += blaze_print_escaped(v.bytes_ptr->data[i], 1);
        }
        return c + printf("\"");
    }
    else if (v.type == VAL_NIL) return printf("nil");
    else if (v.type == VAL_LIST) {
        int char_count = printf("[");
        for (int i = 0; i < v.list_ptr->length; i++) {
            char_count += val_print_nested(v.list_ptr->items[i]);
            if (i < v.list_ptr->length - 1) char_count += printf(", ");
        }
        char_count += printf("]");
        return char_count;
    } else if (v.type == VAL_DICT) {
        int char_count = printf("{");
        for (int i = 0; i < v.dict_ptr->length; i++) {
            char_count += val_print_nested(v.dict_ptr->entries[i].key);
            char_count += printf(": ");
            char_count += val_print_nested(v.dict_ptr->entries[i].val);
            if (i < v.dict_ptr->length - 1) char_count += printf(", ");
        }
        char_count += printf("}");
        return char_count;
    } else if (v.type == VAL_OBJECT) {
        /* As the interpreter prints them: an error as its message, any
           other object as <object Name>. */
        if (strcmp(v.obj_ptr->class_name, "Error") == 0) {
            for (int i = 0; i < v.obj_ptr->length; i++) {
                if (strcmp(v.obj_ptr->fields[i].name, "message") == 0 && v.obj_ptr->fields[i].val.type == VAL_STR) {
                    return printf("%s", v.obj_ptr->fields[i].val.str_ptr->data);
                }
            }
        }
        return printf("<object %s>", v.obj_ptr->class_name);
    } else {
        return printf("<object>");
    }
}

/* One byte of a quoted string or bytes: the interpreter's `quote_str` and
   `format_bytes` escapes. A non-ASCII UTF-8 byte of a string passes through. */
int blaze_print_escaped(unsigned char b, int is_bytes) {
    switch (b) {
        case '\\': return printf("\\\\");
        case '"': return printf("\\\"");
        case '\n': return printf("\\n");
        case '\r': return printf("\\r");
        case '\t': return printf("\\t");
        default:
            if (b < 0x20 || b == 0x7f || (is_bytes && b > 0x7f)) return printf("\\x%02x", b);
            return printf("%c", b);
    }
}

/* A value inside a list or dict: a string is quoted, as `repr` shows it,
   so ["a b"] does not read as two items. */
int val_print_nested(Value v) {
    if (v.type == VAL_STR) {
        int c = printf("\"");
        for (const unsigned char *p = (const unsigned char *)v.str_ptr->data; *p; p++) {
            c += blaze_print_escaped(*p, 0);
        }
        return c + printf("\"");
    }
    return val_print(v);
}

/* The interpreter raises a catchable error on these; the C backend has no
   exceptions, so the nearest honest equivalent is to abort rather than to
   silently produce a wrapped or undefined result. */
void blaze_throw(Value err);
Value blaze_make_error(const char* message);
Value val_bytes(const unsigned char* data, int len);

void blaze_fail(const char* message) {
    Value err = blaze_make_error(message);
    blaze_throw(err);
}

/* Overflow is checked the portable way -- testing before the operation --
   because __builtin_*_overflow is not available on every target compiler. */
long long checked_add(long long a, long long b) {
    if ((b > 0 && a > LLONG_MAX - b) || (b < 0 && a < LLONG_MIN - b))
        blaze_fail("Integer overflow on '+'");
    return a + b;
}
long long checked_sub(long long a, long long b) {
    if ((b < 0 && a > LLONG_MAX + b) || (b > 0 && a < LLONG_MIN + b))
        blaze_fail("Integer overflow on '-'");
    return a - b;
}
long long checked_mul(long long a, long long b) {
    if (a != 0) {
        long long r = a * b;
        if (r / a != b || (a == -1 && b == LLONG_MIN) || (b == -1 && a == LLONG_MIN))
            blaze_fail("Integer overflow on '*'");
        return r;
    }
    return 0;
}

Value val_add(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) return val_int(checked_add(a.int_val, b.int_val));
    if (a.type == VAL_FLOAT || b.type == VAL_FLOAT) {
        double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
        double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
        return val_float(av + bv);
    }
    if (a.type == VAL_STR && b.type == VAL_STR) {
        char* buf = malloc(strlen(a.str_ptr->data) + strlen(b.str_ptr->data) + 1);
        strcpy(buf, a.str_ptr->data);
        strcat(buf, b.str_ptr->data);
        Value res = val_str(buf);
        free(buf);
        return res;
    }
    if (a.type == VAL_BYTES && b.type == VAL_BYTES) {
        int total = a.bytes_ptr->length + b.bytes_ptr->length;
        unsigned char* buf = malloc((size_t)total + 1);
        if (a.bytes_ptr->length > 0) memcpy(buf, a.bytes_ptr->data, (size_t)a.bytes_ptr->length);
        if (b.bytes_ptr->length > 0) memcpy(buf + a.bytes_ptr->length, b.bytes_ptr->data, (size_t)b.bytes_ptr->length);
        Value res = val_bytes(buf, total);
        free(buf);
        return res;
    }
    return val_nil();
}

Value val_sub(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) return val_int(checked_sub(a.int_val, b.int_val));
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    return val_float(av - bv);
}

Value val_mul(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) return val_int(checked_mul(a.int_val, b.int_val));
    if ((a.type == VAL_LIST && b.type == VAL_INT) || (a.type == VAL_INT && b.type == VAL_LIST)) {
        Value lv = (a.type == VAL_LIST) ? a : b;
        long long n = (a.type == VAL_INT) ? a.int_val : b.int_val;
        Value out = val_list();
        if (!lv.list_ptr || n <= 0) return out;
        int len = lv.list_ptr->length;
        for (long long r = 0; r < n; r++) {
            for (int j = 0; j < len; j++) {
                list_append(&out, blaze_retain(lv.list_ptr->items[j]));
            }
        }
        return out;
    }
    if ((a.type == VAL_STR && b.type == VAL_INT) || (a.type == VAL_INT && b.type == VAL_STR)) {
        Value sv = (a.type == VAL_STR) ? a : b;
        long long n = (a.type == VAL_INT) ? a.int_val : b.int_val;
        if (!sv.str_ptr || n <= 0) return val_str("");
        size_t slen = strlen(sv.str_ptr->data);
        size_t total = slen * (size_t)n;
        char* buf = malloc(total + 1);
        for (long long r = 0; r < n; r++) {
            memcpy(buf + (size_t)r * slen, sv.str_ptr->data, slen);
        }
        buf[total] = '\0';
        Value out = val_str(buf);
        free(buf);
        return out;
    }
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    return val_float(av * bv);
}

/* `/` is true division, as in Python 3 and `Instruction::Div`: two ints give
   a double. Up to 2^53 both convert exactly, so one IEEE division is correctly
   rounded, as the interpreter's is. Beyond that the interpreter is exact and
   this goes through `long double`, which can round twice -- a last-digit
   difference in that range is a known divergence. */
Value val_div(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) {
        if (b.int_val == 0) blaze_fail("Division by zero");
        const long long exact = 9007199254740992LL; /* 2^53 */
        /* Compared directly: llabs(LLONG_MIN) is undefined. */
        if (a.int_val >= -exact && a.int_val <= exact && b.int_val >= -exact && b.int_val <= exact)
            return val_float((double)a.int_val / (double)b.int_val);
        return val_float((double)((long double)a.int_val / (long double)b.int_val));
    }
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    return val_float(av / bv);
}

/* `%` takes the sign of the divisor, as in Python -- C's own `%` takes the
   sign of the dividend, so -7 % 3 would give -1 instead of 2. */
Value val_mod(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) {
        if (b.int_val == 0) blaze_fail("Modulo by zero");
        if (a.int_val == LLONG_MIN && b.int_val == -1) return val_int(0);
        long long r = a.int_val % b.int_val;
        if (r != 0 && ((r < 0) != (b.int_val < 0))) r += b.int_val;
        return val_int(r);
    }
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    /* Matches Rust's `rem_euclid`, which is what the interpreter uses. */
    double r = fmod(av, bv);
    if (r < 0) r += fabs(bv);
    return val_float(r);
}

Value val_eq(Value a, Value b) {
    /* An int and a float compare by value, as the interpreter's numeric
       promotion does; every other cross-type comparison is false. */
    if ((a.type == VAL_INT || a.type == VAL_FLOAT) && (b.type == VAL_INT || b.type == VAL_FLOAT)) {
        double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
        double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
        return val_bool(av == bv);
    }
    if (a.type != b.type) return val_bool(0);
    if (a.type == VAL_BOOL) return val_bool(a.int_val == b.int_val);
    if (a.type == VAL_STR) return val_bool(strcmp(a.str_ptr->data, b.str_ptr->data) == 0);
    if (a.type == VAL_BYTES) {
        return val_bool(a.bytes_ptr->length == b.bytes_ptr->length &&
            memcmp(a.bytes_ptr->data, b.bytes_ptr->data, (size_t)a.bytes_ptr->length) == 0);
    }
    if (a.type == VAL_NIL) return val_bool(1);
    return val_bool(0);
}

Value val_lt(Value a, Value b) {
    if (a.type == VAL_STR && b.type == VAL_STR) return val_bool(strcmp(a.str_ptr->data, b.str_ptr->data) < 0);
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    return val_bool(av < bv);
}

Value val_gt(Value a, Value b) {
    if (a.type == VAL_STR && b.type == VAL_STR) return val_bool(strcmp(a.str_ptr->data, b.str_ptr->data) > 0);
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    return val_bool(av > bv);
}

Value val_not(Value v) {
    if (v.type == VAL_NIL) return val_bool(1);
    if (v.type == VAL_BOOL || v.type == VAL_INT) return val_bool(!v.int_val);
    if (v.type == VAL_FLOAT) return val_bool(v.float_val == 0.0);
    return val_bool(0);
}

Value val_neg(Value v) {
    if (v.type == VAL_INT) {
        if (v.int_val == LLONG_MIN) blaze_fail("Integer overflow on unary '-'");
        return val_int(-v.int_val);
    }
    if (v.type == VAL_FLOAT) return val_float(-v.float_val);
    return val_nil();
}

Value val_bitnot(Value v) {
    if (v.type == VAL_INT) return val_int(~v.int_val);
    return val_nil();
}

Value val_bitand(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) return val_int(a.int_val & b.int_val);
    return val_nil();
}

Value val_bitor(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) return val_int(a.int_val | b.int_val);
    return val_nil();
}

Value val_bitxor(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) return val_int(a.int_val ^ b.int_val);
    return val_nil();
}

Value val_shl(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) {
        if (b.int_val < 0 || b.int_val >= 64) blaze_fail("Shift count out of range");
        return val_int((long long)((uint64_t)a.int_val << b.int_val));
    }
    return val_nil();
}

Value val_shr(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) {
        if (b.int_val < 0 || b.int_val >= 64) blaze_fail("Shift count out of range");
        return val_int(a.int_val >> b.int_val);
    }
    return val_nil();
}

Value val_len(Value v) {
    if (v.type == VAL_STR) return val_int(strlen(v.str_ptr->data));
    if (v.type == VAL_BYTES) return val_int(v.bytes_ptr->length);
    if (v.type == VAL_LIST) return val_int(v.list_ptr->length);
    if (v.type == VAL_DICT) return val_int(v.dict_ptr->length);
    return val_int(0);
}

int val_truthy(Value v) {
    if (v.type == VAL_NIL) return 0;
    if (v.type == VAL_BOOL || v.type == VAL_INT) return v.int_val != 0;
    if (v.type == VAL_FLOAT) return v.float_val != 0.0;
    if (v.type == VAL_STR) return v.str_ptr->data[0] != '\0';
    if (v.type == VAL_BYTES) return v.bytes_ptr->length > 0;
    if (v.type == VAL_LIST) return v.list_ptr->length > 0;
    if (v.type == VAL_DICT) return v.dict_ptr->length > 0;
    return 1;
}

Value val_floordiv(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT) {
        if (b.int_val == 0) blaze_fail("Division by zero");
        long long q = a.int_val / b.int_val;
        long long r = a.int_val % b.int_val;
        if (r != 0 && ((r < 0) != (b.int_val < 0))) q--;
        return val_int(q);
    }
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    if (bv == 0.0) blaze_fail("Division by zero");
    return val_float(floor(av / bv));
}

Value val_pow(Value a, Value b) {
    if (a.type == VAL_INT && b.type == VAL_INT && b.int_val >= 0) {
        long long res = 1;
        long long base = a.int_val;
        long long exp = b.int_val;
        while (exp > 0) {
            if (exp & 1) res = checked_mul(res, base);
            exp >>= 1;
            if (exp > 0) base = checked_mul(base, base);
        }
        return val_int(res);
    }
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    return val_float(pow(av, bv));
}

Value val_str_from(Value v) {
    if (v.type == VAL_STR) return blaze_retain(v);
    if (v.type == VAL_INT) {
        char buf[32];
        snprintf(buf, sizeof(buf), "%" PRId64, (int64_t)v.int_val);
        return val_str(buf);
    }
    if (v.type == VAL_BOOL) return val_str(v.int_val ? "true" : "false");
    if (v.type == VAL_NIL) return val_str("nil");
    if (v.type == VAL_FLOAT) {
        char buf[64];
        blaze_format_float(v.float_val, buf, sizeof(buf));
        return val_str(buf);
    }
    if (v.type == VAL_OBJECT) {
        if (strcmp(v.obj_ptr->class_name, "Error") == 0) {
            for (int i = 0; i < v.obj_ptr->length; i++) {
                if (strcmp(v.obj_ptr->fields[i].name, "message") == 0 && v.obj_ptr->fields[i].val.type == VAL_STR) {
                    return blaze_retain(v.obj_ptr->fields[i].val);
                }
            }
        }
        char buf[128];
        snprintf(buf, sizeof(buf), "<%s object>", v.obj_ptr->class_name);
        return val_str(buf);
    }
    return val_str("<value>");
}

Value val_to_int(Value v) {
    if (v.type == VAL_INT || v.type == VAL_BOOL) return val_int(v.int_val);
    if (v.type == VAL_FLOAT) return val_int((long long)v.float_val);
    if (v.type == VAL_STR) return val_int(strtoll(v.str_ptr->data, NULL, 10));
    blaze_fail("Cannot convert to int");
    return val_int(0);
}

Value val_to_float(Value v) {
    if (v.type == VAL_FLOAT) return v;
    if (v.type == VAL_INT || v.type == VAL_BOOL) return val_float((double)v.int_val);
    if (v.type == VAL_STR) return val_float(strtod(v.str_ptr->data, NULL));
    blaze_fail("Cannot convert to float");
    return val_float(0.0);
}

Value val_abs(Value v) {
    if (v.type == VAL_INT) return val_int(v.int_val < 0 ? -v.int_val : v.int_val);
    if (v.type == VAL_FLOAT) return val_float(fabs(v.float_val));
    return v;
}

Value val_range(Value limit) {
    Value list = val_list();
    if (limit.type == VAL_INT) {
        for (long long i = 0; i < limit.int_val; i++) {
            list_append(&list, val_int(i));
        }
    }
    return list;
}

Value val_range_step(Value start, Value stop, Value step) {
    Value list = val_list();
    if (start.type != VAL_INT || stop.type != VAL_INT || step.type != VAL_INT || step.int_val == 0) {
        return list;
    }
    if (step.int_val > 0) {
        for (long long i = start.int_val; i < stop.int_val; i += step.int_val) {
            list_append(&list, val_int(i));
        }
    } else {
        for (long long i = start.int_val; i > stop.int_val; i += step.int_val) {
            list_append(&list, val_int(i));
        }
    }
    return list;
}

void val_dict_set(Value d, Value key, Value val) {
    if (d.type != VAL_DICT || !d.dict_ptr) return;
    BlazeDict* dp = d.dict_ptr;
    for (int i = 0; i < dp->length; i++) {
        if (val_eq(dp->entries[i].key, key).int_val) {
            blaze_release(dp->entries[i].val);
            dp->entries[i].val = blaze_retain(val);
            return;
        }
    }
    if (dp->length >= dp->capacity) {
        dp->capacity *= 2;
        dp->entries = realloc(dp->entries, sizeof(DictEntry) * dp->capacity);
    }
    dp->entries[dp->length].key = blaze_retain(key);
    dp->entries[dp->length].val = blaze_retain(val);
    dp->length++;
}

Value val_dict_of(int count, ...) {
    Value d = val_dict();
    va_list args;
    va_start(args, count);
    for (int i = 0; i < count; i++) {
        Value k = va_arg(args, Value);
        Value v = va_arg(args, Value);
        val_dict_set(d, k, v);
        blaze_release(k);
        blaze_release(v);
    }
    va_end(args);
    return d;
}

Value val_getprop(Value obj, const char* name) {
    if (obj.type != VAL_OBJECT || !obj.obj_ptr) blaze_fail("Property access on non-object");
    BlazeObj* op = obj.obj_ptr;
    for (int i = 0; i < op->length; i++) {
        if (strcmp(op->fields[i].name, name) == 0) {
            return blaze_retain(op->fields[i].val);
        }
    }
    blaze_fail("AttributeError: field not found");
    return val_nil();
}

void val_setprop(Value obj, const char* name, Value val) {
    if (obj.type != VAL_OBJECT || !obj.obj_ptr) blaze_fail("Property assignment on non-object");
    BlazeObj* op = obj.obj_ptr;
    for (int i = 0; i < op->length; i++) {
        if (strcmp(op->fields[i].name, name) == 0) {
            blaze_release(op->fields[i].val);
            op->fields[i].val = blaze_retain(val);
            return;
        }
    }
    if (op->length >= op->capacity) {
        op->capacity *= 2;
        op->fields = realloc(op->fields, sizeof(FieldEntry) * op->capacity);
    }
    op->fields[op->length].name = val_strdup(name);
    op->fields[op->length].val = blaze_retain(val);
    op->length++;
}

Value val_index(Value container, Value index) {
    if (container.type == VAL_DICT && container.dict_ptr) {
        BlazeDict* dp = container.dict_ptr;
        for (int i = 0; i < dp->length; i++) {
            if (val_eq(dp->entries[i].key, index).int_val) {
                return blaze_retain(dp->entries[i].val);
            }
        }
        blaze_fail("KeyError: key not found");
        return val_nil();
    }
    if (index.type != VAL_INT) blaze_fail("Index must be an integer");
    if (container.type == VAL_LIST && container.list_ptr) {
        long long idx = index.int_val;
        if (idx < 0) idx += container.list_ptr->length;
        if (idx < 0 || idx >= container.list_ptr->length) blaze_fail("List index out of range");
        return blaze_retain(container.list_ptr->items[idx]);
    }
    if (container.type == VAL_STR && container.str_ptr) {
        long long len = (long long)strlen(container.str_ptr->data);
        long long idx = index.int_val;
        if (idx < 0) idx += len;
        if (idx < 0 || idx >= len) blaze_fail("String index out of range");
        char buf[2] = { container.str_ptr->data[idx], '\0' };
        return val_str(buf);
    }
    if (container.type == VAL_BYTES && container.bytes_ptr) {
        long long len = container.bytes_ptr->length;
        long long idx = index.int_val;
        if (idx < 0) idx += len;
        if (idx < 0 || idx >= len) blaze_fail("Bytes index out of range");
        return val_int(container.bytes_ptr->data[idx]);
    }
    blaze_fail("Object is not indexable");
    return val_nil();
}

void val_setindex(Value container, Value index, Value val) {
    if (container.type == VAL_DICT) {
        val_dict_set(container, index, val);
        return;
    }
    if (container.type == VAL_LIST && container.list_ptr) {
        if (index.type != VAL_INT) blaze_fail("Index must be an integer");
        long long idx = index.int_val;
        if (idx < 0) idx += container.list_ptr->length;
        if (idx < 0 || idx >= container.list_ptr->length) blaze_fail("List index out of range");
        blaze_release(container.list_ptr->items[idx]);
        container.list_ptr->items[idx] = blaze_retain(val);
        return;
    }
    blaze_fail("Object does not support item assignment");
}

int val_iter_len(Value v) {
    if (v.type == VAL_LIST && v.list_ptr) return v.list_ptr->length;
    if (v.type == VAL_DICT && v.dict_ptr) return v.dict_ptr->length;
    if (v.type == VAL_BYTES && v.bytes_ptr) return v.bytes_ptr->length;
    if (v.type == VAL_STR && v.str_ptr) return (int)strlen(v.str_ptr->data);
    return 0;
}

Value val_iter_get(Value v, int idx) {
    if (v.type == VAL_LIST && v.list_ptr) return blaze_retain(v.list_ptr->items[idx]);
    if (v.type == VAL_DICT && v.dict_ptr) return blaze_retain(v.dict_ptr->entries[idx].key);
    if (v.type == VAL_BYTES && v.bytes_ptr) return val_int(v.bytes_ptr->data[idx]);
    if (v.type == VAL_STR && v.str_ptr) {
        char buf[2] = { v.str_ptr->data[idx], '\0' };
        return val_str(buf);
    }
    return val_nil();
}

Value blaze_str_method(Value obj, const char* name, int argc, Value* argv, int* handled);

Value val_builtin_method(Value obj, const char* name, int argc, Value* argv) {
    if (obj.type == VAL_LIST && obj.list_ptr) {
        if (strcmp(name, "append") == 0 && argc == 1) {
            list_append(&obj, blaze_retain(argv[0]));
            return val_nil();
        }
        if (strcmp(name, "pop") == 0 && argc <= 1) {
            if (obj.list_ptr->length == 0) blaze_fail("IndexError: pop from empty list");
            long long idx = (argc == 1 && argv[0].type == VAL_INT) ? argv[0].int_val : (obj.list_ptr->length - 1);
            if (idx < 0) idx += obj.list_ptr->length;
            if (idx < 0 || idx >= obj.list_ptr->length) blaze_fail("IndexError: pop index out of range");
            Value item = obj.list_ptr->items[idx];
            for (int i = (int)idx; i + 1 < obj.list_ptr->length; i++) obj.list_ptr->items[i] = obj.list_ptr->items[i + 1];
            obj.list_ptr->length--;
            return item;
        }
        if (strcmp(name, "clear") == 0 && argc == 0) {
            for (int i = 0; i < obj.list_ptr->length; i++) blaze_release(obj.list_ptr->items[i]);
            obj.list_ptr->length = 0;
            return val_nil();
        }
        if (strcmp(name, "extend") == 0 && argc == 1) {
            int n = val_iter_len(argv[0]);
            for (int i = 0; i < n; i++) list_append(&obj, val_iter_get(argv[0], i));
            return val_nil();
        }
    }
    if (obj.type == VAL_DICT && obj.dict_ptr) {
        if (strcmp(name, "get") == 0 && (argc == 1 || argc == 2)) {
            for (int i = 0; i < obj.dict_ptr->length; i++) {
                if (val_eq(obj.dict_ptr->entries[i].key, argv[0]).int_val) {
                    return blaze_retain(obj.dict_ptr->entries[i].val);
                }
            }
            return argc == 2 ? blaze_retain(argv[1]) : val_nil();
        }
        if (strcmp(name, "keys") == 0 && argc == 0) {
            Value out = val_list();
            for (int i = 0; i < obj.dict_ptr->length; i++) list_append(&out, blaze_retain(obj.dict_ptr->entries[i].key));
            return out;
        }
        if (strcmp(name, "values") == 0 && argc == 0) {
            Value out = val_list();
            for (int i = 0; i < obj.dict_ptr->length; i++) list_append(&out, blaze_retain(obj.dict_ptr->entries[i].val));
            return out;
        }
        if (strcmp(name, "items") == 0 && argc == 0) {
            Value out = val_list();
            for (int i = 0; i < obj.dict_ptr->length; i++) {
                Value pair = val_list();
                list_append(&pair, blaze_retain(obj.dict_ptr->entries[i].key));
                list_append(&pair, blaze_retain(obj.dict_ptr->entries[i].val));
                list_append(&out, pair);
            }
            return out;
        }
        if (strcmp(name, "pop") == 0 && (argc == 1 || argc == 2)) {
            for (int i = 0; i < obj.dict_ptr->length; i++) {
                if (val_eq(obj.dict_ptr->entries[i].key, argv[0]).int_val) {
                    Value found = obj.dict_ptr->entries[i].val;
                    blaze_release(obj.dict_ptr->entries[i].key);
                    for (int j = i; j + 1 < obj.dict_ptr->length; j++) {
                        obj.dict_ptr->entries[j] = obj.dict_ptr->entries[j + 1];
                    }
                    obj.dict_ptr->length--;
                    return found;
                }
            }
            if (argc == 2) return blaze_retain(argv[1]);
            blaze_fail("KeyError: key not found in dict.pop()");
            return val_nil();
        }
    }
    if (obj.type == VAL_STR && obj.str_ptr) {
        int handled = 0;
        Value res = blaze_str_method(obj, name, argc, argv, &handled);
        if (handled) return res;
    }
    if (obj.type == VAL_BYTES && obj.bytes_ptr && strcmp(name, "decode") == 0 && argc <= 1) {
        char* tmp = malloc((size_t)obj.bytes_ptr->length + 1);
        if (obj.bytes_ptr->length > 0) memcpy(tmp, obj.bytes_ptr->data, (size_t)obj.bytes_ptr->length);
        tmp[obj.bytes_ptr->length] = '\0';
        Value r = val_str(tmp);
        free(tmp);
        return r;
    }
    blaze_fail("AttributeError: unknown method");
    return val_nil();
}
"#;

/// Every name a body binds, in first-assignment order.
///
/// Blaze scopes a variable to its function, C to the enclosing braces. Emitting
/// `Value var_x = ...` where the assignment sits would put a variable first
/// assigned inside an `if` out of scope at the closing brace, and would declare
/// it twice if two sibling blocks both assign it. Hoisting every declaration to
/// the top of the C function makes the two scoping rules agree.
fn bound_names(stmts: &[Statement], out: &mut Vec<String>) {
    let add = |name: &String, out: &mut Vec<String>| {
        if !out.contains(name) {
            out.push(name.clone());
        }
    };
    for stmt in stmts {
        match &stmt.node {
            StatementNode::Assignment { names, .. } => {
                for name in names {
                    add(name, out);
                }
            }
            StatementNode::ForBlock {
                loop_variable, body, ..
            } => {
                add(loop_variable, out);
                bound_names(body, out);
            }
            StatementNode::IfBlock {
                body, else_body, ..
            } => {
                bound_names(body, out);
                if let Some(else_body) = else_body {
                    bound_names(else_body, out);
                }
            }
            StatementNode::WhileBlock { body, .. } | StatementNode::Unsafe { body } => {
                bound_names(body, out);
            }
            StatementNode::TryCatch {
                try_body,
                catches,
                finally_body,
            } => {
                bound_names(try_body, out);
                for c in catches {
                    add(&c.name, out);
                    bound_names(&c.body, out);
                }
                if let Some(fb) = finally_body {
                    bound_names(fb, out);
                }
            }
            // Nothing else in the supported subset binds a name.
            _ => {}
        }
    }
}

fn collect_stmt_globals(stmt: &Statement, out: &mut HashSet<String>) {
    match &stmt.node {
        StatementNode::Global(names) => out.extend(names.iter().cloned()),
        StatementNode::IfBlock { body, else_body, .. } => {
            for s in body { collect_stmt_globals(s, out); }
            if let Some(eb) = else_body {
                for s in eb { collect_stmt_globals(s, out); }
            }
        }
        StatementNode::WhileBlock { body, .. }
        | StatementNode::ForBlock { body, .. }
        | StatementNode::Unsafe { body } => {
            for s in body { collect_stmt_globals(s, out); }
        }
        StatementNode::TryCatch { try_body, catches, finally_body } => {
            for s in try_body { collect_stmt_globals(s, out); }
            for c in catches {
                for s in &c.body { collect_stmt_globals(s, out); }
            }
            if let Some(fb) = finally_body {
                for s in fb { collect_stmt_globals(s, out); }
            }
        }
        _ => {}
    }
}

/// Render a cooked Blaze string as a C string literal. Blaze values no longer
/// carry their delimiters, so the escaping has to be reapplied here.
fn parse_range_call(expr: &Expr) -> Option<(&Expr, Option<&Expr>, Option<&Expr>)> {
    if let Expr::Call {
        callee,
        arguments,
        keywords,
    } = expr
    {
        if keywords.is_empty() && matches!(&**callee, Expr::Variable(n) if n == "range") {
            return match arguments.as_slice() {
                [a] => Some((a, None, None)),
                [a, b] => Some((a, Some(b), None)),
                [a, b, c] => Some((a, Some(b), Some(c))),
                _ => None,
            };
        }
    }
    None
}

fn hosted_to_i64(expr_code: &str) -> String {
    format!(
        "({{ Value _rv = ({}); _rv.type == VAL_INT ? _rv.int_val : val_to_int(_rv).int_val; }})",
        expr_code
    )
}

fn is_unboxed_scalar_type(ty: &BlazeType) -> bool {
    matches!(
        ty,
        BlazeType::I8
            | BlazeType::I16
            | BlazeType::I32
            | BlazeType::I64
            | BlazeType::Int
            | BlazeType::U8
            | BlazeType::U16
            | BlazeType::U32
            | BlazeType::U64
            | BlazeType::Usize
            | BlazeType::Isize
            | BlazeType::F32
            | BlazeType::F64
            | BlazeType::Float
            | BlazeType::Bool
    )
}

fn is_unboxed_param_type(ty: &BlazeType) -> bool {
    is_unboxed_scalar_type(ty)
        || matches!(
            ty,
            BlazeType::Array(inner, _) | BlazeType::Slice(inner) | BlazeType::Ptr { inner, .. }
                if is_unboxed_scalar_type(inner)
        )
}

fn unbox_c_expr(vc: &str, ty: Option<&BlazeType>) -> String {
    match ty {
        Some(BlazeType::Bool) => format!("((bool)val_truthy({}))", vc),
        Some(BlazeType::F32 | BlazeType::F64 | BlazeType::Float) => {
            format!(
                "(({vc}.type == VAL_FLOAT ? {vc}.float_val : (double){vc}.int_val))",
                vc = vc
            )
        }
        Some(t) => format!("(({})({}.int_val))", freestanding_c_type(t), vc),
        None => format!("({}.int_val)", vc),
    }
}

fn box_c_expr(call: &str, ret_ty: &BlazeType) -> String {
    match ret_ty {
        BlazeType::Nil => format!("({}, val_nil())", call),
        BlazeType::Bool => format!("val_bool({})", call),
        BlazeType::F32 | BlazeType::F64 | BlazeType::Float => {
            format!("val_float((double)({}))", call)
        }
        _ => format!("val_int((long long)({}))", call),
    }
}

fn is_unboxed_signature_eligible(func: &FunctionDef, module_strict: bool) -> bool {
    let has_strict_dec = func
        .decorators
        .iter()
        .all(|d| matches!(d, Expr::Variable(n) if n == "strict"))
        && !func.decorators.is_empty();
    if !(module_strict || has_strict_dec) {
        return false;
    }
    if func.is_async
        || func.kwarg.is_some()
        || func.vararg.is_some()
        || func.params.iter().any(|p| p.default.is_some())
    {
        return false;
    }
    if func.params.iter().any(|p| !is_unboxed_param_type(&p.ty)) {
        return false;
    }
    match &func.return_type {
        None | Some(BlazeType::Nil) => true,
        Some(rt) => is_unboxed_scalar_type(rt),
    }
}

fn collect_unboxed_inferred_slices(
    stmts: &[Statement],
    seen: &mut HashSet<String>,
    out: &mut Vec<BlazeType>,
) {
    for stmt in stmts {
        match &stmt.node {
            StatementNode::Assignment { types, values, .. } => {
                for (i, v) in values.iter().enumerate() {
                    if types.get(i).and_then(|t| t.as_ref()).is_none()
                        && (matches!(
                            v,
                            Expr::Comprehension {
                                kind: CompKind::List,
                                ..
                            }
                        ) || matches!(
                            v,
                            Expr::BinaryOp {
                                left,
                                operator: Operator::Mul,
                                right,
                            } if matches!(&**left, Expr::List(_)) || matches!(&**right, Expr::List(_))
                        ))
                    {
                        collect_slices_in_type(
                            &BlazeType::Slice(Box::new(BlazeType::I64)),
                            seen,
                            out,
                        );
                    }
                }
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_unboxed_inferred_slices(body, seen, out);
                if let Some(eb) = else_body {
                    collect_unboxed_inferred_slices(eb, seen, out);
                }
            }
            StatementNode::WhileBlock { body, .. }
            | StatementNode::ForBlock { body, .. }
            | StatementNode::Unsafe { body } => {
                collect_unboxed_inferred_slices(body, seen, out);
            }
            _ => {}
        }
    }
}

fn stmts_are_unboxed_strict(
    stmts: &[Statement],
    unboxed_funcs: &HashSet<String>,
    global_vars: &HashSet<String>,
    extern_returns: &HashMap<String, BlazeType>,
) -> bool {
    let mut locals = HashSet::new();
    stmts_check_unboxed(stmts, unboxed_funcs, global_vars, extern_returns, &mut locals)
}

fn stmts_check_unboxed(
    stmts: &[Statement],
    unboxed_funcs: &HashSet<String>,
    global_vars: &HashSet<String>,
    extern_returns: &HashMap<String, BlazeType>,
    locals: &mut HashSet<String>,
) -> bool {
    for stmt in stmts {
        match &stmt.node {
            StatementNode::Assignment {
                names,
                types,
                values,
                star,
            } => {
                if star.is_some() || names.len() != values.len() {
                    return false;
                }
                for ((n, t_opt), v) in names.iter().zip(types.iter()).zip(values.iter()) {
                    if global_vars.contains(n) && !locals.contains(n) {
                        return false;
                    }
                    locals.insert(n.clone());
                    let is_slice_init = match t_opt {
                        Some(BlazeType::Slice(inner)) if is_unboxed_scalar_type(inner) => {
                            expr_is_unboxed_slice_init(v, unboxed_funcs, global_vars, extern_returns, locals)
                                || expr_is_unboxed_strict(v, unboxed_funcs, global_vars, extern_returns, locals)
                        }
                        Some(BlazeType::Array(inner, len)) if is_unboxed_scalar_type(inner) => {
                            let is_arr_lit = matches!(
                                v,
                                Expr::List(items)
                                    if items.len() == *len
                                        && items.iter().all(|it| {
                                            expr_is_unboxed_strict(
                                                it,
                                                unboxed_funcs,
                                                global_vars,
                                                extern_returns,
                                                locals,
                                            )
                                        })
                            );
                            is_arr_lit
                                || expr_is_unboxed_strict(v, unboxed_funcs, global_vars, extern_returns, locals)
                        }
                        Some(t) if is_unboxed_scalar_type(t) => {
                            expr_is_unboxed_strict(v, unboxed_funcs, global_vars, extern_returns, locals)
                        }
                        None => {
                            expr_is_unboxed_slice_init(v, unboxed_funcs, global_vars, extern_returns, locals)
                                || expr_is_unboxed_strict(v, unboxed_funcs, global_vars, extern_returns, locals)
                        }
                        _ => false,
                    };
                    if !is_slice_init {
                        return false;
                    }
                }
            }
            StatementNode::SetIndex {
                target,
                index,
                value,
            } => {
                if !expr_is_unboxed_strict(target, unboxed_funcs, global_vars, extern_returns, locals)
                    || !expr_is_unboxed_strict(index, unboxed_funcs, global_vars, extern_returns, locals)
                    || !expr_is_unboxed_strict(value, unboxed_funcs, global_vars, extern_returns, locals)
                {
                    return false;
                }
            }
            StatementNode::CompoundAssign {
                target,
                operator,
                value,
            } => {
                if !matches!(
                    operator,
                    Operator::Add
                        | Operator::Sub
                        | Operator::Mul
                        | Operator::Div
                        | Operator::FloorDiv
                        | Operator::Mod
                        | Operator::BitAnd
                        | Operator::BitOr
                        | Operator::BitXor
                        | Operator::Shl
                        | Operator::Shr
                ) {
                    return false;
                }
                if !expr_is_unboxed_strict(target, unboxed_funcs, global_vars, extern_returns, locals)
                    || !expr_is_unboxed_strict(value, unboxed_funcs, global_vars, extern_returns, locals)
                {
                    return false;
                }
            }
            StatementNode::ExprStatement(e) => {
                if !expr_is_unboxed_strict(e, unboxed_funcs, global_vars, extern_returns, locals) {
                    return false;
                }
            }
            StatementNode::IfBlock {
                condition,
                body,
                else_body,
            } => {
                if !expr_is_unboxed_strict(condition, unboxed_funcs, global_vars, extern_returns, locals)
                    || !stmts_check_unboxed(body, unboxed_funcs, global_vars, extern_returns, locals)
                {
                    return false;
                }
                if let Some(eb) = else_body {
                    if !stmts_check_unboxed(eb, unboxed_funcs, global_vars, extern_returns, locals) {
                        return false;
                    }
                }
            }
            StatementNode::WhileBlock { condition, body } => {
                if !expr_is_unboxed_strict(condition, unboxed_funcs, global_vars, extern_returns, locals)
                    || !stmts_check_unboxed(body, unboxed_funcs, global_vars, extern_returns, locals)
                {
                    return false;
                }
            }
            StatementNode::ForBlock {
                loop_variable,
                iterable,
                body,
            } => {
                if global_vars.contains(loop_variable) && !locals.contains(loop_variable) {
                    return false;
                }
                let ok_iter = match parse_range_call(iterable) {
                    Some((a0, a1, a2)) => {
                        expr_is_unboxed_strict(a0, unboxed_funcs, global_vars, extern_returns, locals)
                            && a1.is_none_or(|e| expr_is_unboxed_strict(e, unboxed_funcs, global_vars, extern_returns, locals))
                            && a2.is_none_or(|e| expr_is_unboxed_strict(e, unboxed_funcs, global_vars, extern_returns, locals))
                    }
                    None => expr_is_unboxed_strict(iterable, unboxed_funcs, global_vars, extern_returns, locals),
                };
                if !ok_iter {
                    return false;
                }
                locals.insert(loop_variable.clone());
                if !stmts_check_unboxed(body, unboxed_funcs, global_vars, extern_returns, locals) {
                    return false;
                }
            }
            StatementNode::Return(opt) => {
                if let Some(e) = opt {
                    if !expr_is_unboxed_strict(e, unboxed_funcs, global_vars, extern_returns, locals) {
                        return false;
                    }
                }
            }
            StatementNode::Break | StatementNode::Continue => {}
            StatementNode::Unsafe { body } => {
                if !stmts_check_unboxed(body, unboxed_funcs, global_vars, extern_returns, locals) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn expr_is_unboxed_slice_init(
    expr: &Expr,
    unboxed_funcs: &HashSet<String>,
    global_vars: &HashSet<String>,
    extern_returns: &HashMap<String, BlazeType>,
    locals: &HashSet<String>,
) -> bool {
    match expr {
        Expr::Comprehension {
            kind: CompKind::List,
            element,
            variable,
            iterable,
            condition: None,
            unpack,
            ..
        } if unpack.is_empty() => {
            if let Some((a0, a1, a2)) = parse_range_call(iterable) {
                let mut inner_locals = locals.clone();
                inner_locals.insert(variable.clone());
                expr_is_unboxed_strict(a0, unboxed_funcs, global_vars, extern_returns, locals)
                    && a1.is_none_or(|e| expr_is_unboxed_strict(e, unboxed_funcs, global_vars, extern_returns, locals))
                    && a2.is_none_or(|e| expr_is_unboxed_strict(e, unboxed_funcs, global_vars, extern_returns, locals))
                    && expr_is_unboxed_strict(element, unboxed_funcs, global_vars, extern_returns, &inner_locals)
            } else {
                false
            }
        }
        Expr::BinaryOp {
            left,
            operator: Operator::Mul,
            right,
        } => {
            let (list_opt, count_expr) = if matches!(&**left, Expr::List(_)) {
                (Some(&**left), &**right)
            } else if matches!(&**right, Expr::List(_)) {
                (Some(&**right), &**left)
            } else {
                (None, &**right)
            };
            if let Some(Expr::List(items)) = list_opt {
                !items.is_empty()
                    && items.iter().all(|it| expr_is_unboxed_strict(it, unboxed_funcs, global_vars, extern_returns, locals))
                    && expr_is_unboxed_strict(count_expr, unboxed_funcs, global_vars, extern_returns, locals)
            } else {
                false
            }
        }
        _ => false,
    }
}

fn expr_is_unboxed_strict(
    expr: &Expr,
    unboxed_funcs: &HashSet<String>,
    global_vars: &HashSet<String>,
    extern_returns: &HashMap<String, BlazeType>,
    locals: &HashSet<String>,
) -> bool {
    match expr {
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) => true,
        Expr::Variable(n) => locals.contains(n) || !global_vars.contains(n),
        Expr::UnaryOp { operator, operand } => {
            matches!(operator, Operator::Neg | Operator::Not | Operator::BitNot)
                && expr_is_unboxed_strict(operand, unboxed_funcs, global_vars, extern_returns, locals)
        }
        Expr::BinaryOp {
            left,
            operator,
            right,
        } => {
            matches!(
                operator,
                Operator::Add
                    | Operator::Sub
                    | Operator::Mul
                    | Operator::Div
                    | Operator::FloorDiv
                    | Operator::Mod
                    | Operator::BitAnd
                    | Operator::BitOr
                    | Operator::BitXor
                    | Operator::Shl
                    | Operator::Shr
                    | Operator::And
                    | Operator::Or
            ) && expr_is_unboxed_strict(left, unboxed_funcs, global_vars, extern_returns, locals)
                && expr_is_unboxed_strict(right, unboxed_funcs, global_vars, extern_returns, locals)
        }
        Expr::Compare { first, rest } if rest.len() == 1 => {
            matches!(
                rest[0].0,
                Operator::Eq
                    | Operator::NotEq
                    | Operator::Lt
                    | Operator::Gt
                    | Operator::LessEq
                    | Operator::GreaterEq
            ) && expr_is_unboxed_strict(first, unboxed_funcs, global_vars, extern_returns, locals)
                && expr_is_unboxed_strict(&rest[0].1, unboxed_funcs, global_vars, extern_returns, locals)
        }
        Expr::Conditional {
            condition,
            then_val,
            else_val,
        } => {
            expr_is_unboxed_strict(condition, unboxed_funcs, global_vars, extern_returns, locals)
                && expr_is_unboxed_strict(then_val, unboxed_funcs, global_vars, extern_returns, locals)
                && expr_is_unboxed_strict(else_val, unboxed_funcs, global_vars, extern_returns, locals)
        }
        Expr::Cast { value, ty } => {
            is_unboxed_scalar_type(ty)
                && expr_is_unboxed_strict(value, unboxed_funcs, global_vars, extern_returns, locals)
        }
        Expr::Index { array, index } => {
            expr_is_unboxed_strict(array, unboxed_funcs, global_vars, extern_returns, locals)
                && expr_is_unboxed_strict(index, unboxed_funcs, global_vars, extern_returns, locals)
        }
        Expr::Call {
            callee,
            arguments,
            keywords,
        } if keywords.is_empty() => {
            if let Expr::Variable(name) = &**callee {
                let allowed = matches!(name.as_str(), "len" | "abs" | "int" | "float" | "bool")
                    || unboxed_funcs.contains(name)
                    || extern_returns.get(name).is_some_and(is_unboxed_scalar_type);
                allowed
                    && arguments
                        .iter()
                        .all(|a| expr_is_unboxed_strict(a, unboxed_funcs, global_vars, extern_returns, locals))
            } else {
                false
            }
        }
        _ => false,
    }
}

fn expr_may_alloc_heap(expr: &Expr) -> bool {
    match expr {
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Compare { .. }
        | Expr::Cast { .. }
        | Expr::UnaryOp { .. } => false,
        Expr::BinaryOp { operator, .. } => matches!(
            operator,
            Operator::Add | Operator::Mul | Operator::And | Operator::Or
        ),
        Expr::Call { callee, .. } => match &**callee {
            Expr::Variable(n) => !matches!(
                n.as_str(),
                "len" | "int" | "float" | "bool" | "abs" | "print" | "c_import" | "link"
            ),
            _ => true,
        },
        _ => true,
    }
}

fn c_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn c_bytes_literal(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 4 + 2);
    out.push('"');
    for &b in bytes {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            // `??(` and friends mean something else in standard C.
            b'?' => out.push_str("\\?"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7E => out.push(b as char),
            _ => out.push_str(&format!("\\{:03o}", b)),
        }
    }
    out.push('"');
    out
}

fn is_link_expr(expr: &Expr) -> Option<&str> {
    if let Expr::Call {
        callee,
        arguments,
        keywords,
    } = expr
    {
        if keywords.is_empty() && arguments.len() == 1 {
            if let Expr::Variable(name) = &**callee {
                if name == "link" {
                    if let Expr::String(lib) = &arguments[0] {
                        return Some(lib.as_str());
                    }
                }
            }
        }
    }
    None
}

fn push_link_lib(lib: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    if !lib.is_empty() && seen.insert(lib.to_string()) {
        out.push(lib.to_string());
    }
}

fn collect_link_libs_stmts(stmts: &[Statement], seen: &mut HashSet<String>, out: &mut Vec<String>) {
    for s in stmts {
        match &s.node {
            StatementNode::Import { module: m, .. } if m == "sqlite" => push_link_lib("sqlite3", seen, out),
            StatementNode::ImportFrom { module, .. } if module == "sqlite" => {
                push_link_lib("sqlite3", seen, out);
            }
            StatementNode::ExprStatement(e) => {
                if let Some(lib) = is_link_expr(e) {
                    push_link_lib(lib, seen, out);
                }
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_link_libs_stmts(body, seen, out);
                if let Some(eb) = else_body {
                    collect_link_libs_stmts(eb, seen, out);
                }
            }
            StatementNode::WhileBlock { body, .. }
            | StatementNode::ForBlock { body, .. }
            | StatementNode::Unsafe { body } => collect_link_libs_stmts(body, seen, out),
            StatementNode::TryCatch {
                try_body,
                catches,
                finally_body,
            } => {
                collect_link_libs_stmts(try_body, seen, out);
                for c in catches {
                    collect_link_libs_stmts(&c.body, seen, out);
                }
                if let Some(fb) = finally_body {
                    collect_link_libs_stmts(fb, seen, out);
                }
            }
            _ => {}
        }
    }
}

/// Collect linker library names required by a native Blaze compilation (`sqlite`, `link("...")`, `@link("...")`).
pub fn collect_native_link_libs(program: &Program) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for f in &program.functions {
        for dec in &f.decorators {
            if let Some(lib) = is_link_expr(dec) {
                if seen.insert(lib.to_string()) {
                    out.push(lib.to_string());
                }
            }
        }
        collect_link_libs_stmts(&f.body, &mut seen, &mut out);
    }
    collect_link_libs_stmts(&program.statements, &mut seen, &mut out);
    out
}

const FREESTANDING_HEADER: &str = "\
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
";

/// `//` rounds down and `%` takes the divisor's sign, as in the VM. C rounds
/// toward zero, so only operands that cannot be negative use its operators.
const ROUNDING_HELPERS: &str = "\
static inline int32_t blaze_floordiv32(int32_t a, int32_t b) { int32_t q = a / b; return (a % b != 0 && (a < 0) != (b < 0)) ? q - 1 : q; }
static inline int64_t blaze_floordiv64(int64_t a, int64_t b) { int64_t q = a / b; return (a % b != 0 && (a < 0) != (b < 0)) ? q - 1 : q; }
static inline int32_t blaze_mod32(int32_t a, int32_t b) { int32_t r = a % b; return (r != 0 && (r < 0) != (b < 0)) ? r + b : r; }
static inline int64_t blaze_mod64(int64_t a, int64_t b) { int64_t r = a % b; return (r != 0 && (r < 0) != (b < 0)) ? r + b : r; }
";
const FLOOR_HELPER: &str = "\
static inline double blaze_floor(double x) { if (!(x > -4503599627370496.0 && x < 4503599627370496.0)) return x; double t = (double)(int64_t)x; return t > x ? t - 1.0 : t; }
";

/// Map a [`BlazeType`] to its freestanding C11 type name.
fn freestanding_c_type(ty: &BlazeType) -> String {
    match ty {
        BlazeType::I8 => "int8_t".to_string(),
        BlazeType::I16 => "int16_t".to_string(),
        BlazeType::I32 => "int32_t".to_string(),
        BlazeType::I64 | BlazeType::Int => "int64_t".to_string(),
        BlazeType::U8 => "uint8_t".to_string(),
        BlazeType::U16 => "uint16_t".to_string(),
        BlazeType::U32 => "uint32_t".to_string(),
        BlazeType::U64 => "uint64_t".to_string(),
        BlazeType::Usize => "size_t".to_string(),
        BlazeType::Isize => "ptrdiff_t".to_string(),
        BlazeType::F32 => "float".to_string(),
        BlazeType::F64 | BlazeType::Float => "double".to_string(),
        BlazeType::Bool => "bool".to_string(),
        BlazeType::Nil => "void".to_string(),
        BlazeType::Ptr { mutable, inner } => {
            let inner_c = if matches!(**inner, BlazeType::Nil) {
                "void".to_string()
            } else {
                freestanding_c_type(inner)
            };
            if *mutable {
                format!("{}*", inner_c)
            } else {
                format!("const {}*", inner_c)
            }
        }
        BlazeType::Array(inner, _) => format!("{}*", freestanding_c_type(inner)),
        BlazeType::Slice(inner) => slice_typedef_name(inner),
        BlazeType::Custom(name) => name.clone(),
        _ => "int64_t".to_string(),
    }
}

fn slice_mangle(ty: &BlazeType) -> String {
    match ty {
        BlazeType::I8 => "i8".to_string(),
        BlazeType::I16 => "i16".to_string(),
        BlazeType::I32 => "i32".to_string(),
        BlazeType::I64 | BlazeType::Int => "i64".to_string(),
        BlazeType::U8 => "u8".to_string(),
        BlazeType::U16 => "u16".to_string(),
        BlazeType::U32 => "u32".to_string(),
        BlazeType::U64 => "u64".to_string(),
        BlazeType::Usize => "usize".to_string(),
        BlazeType::Isize => "isize".to_string(),
        BlazeType::F32 => "f32".to_string(),
        BlazeType::F64 | BlazeType::Float => "f64".to_string(),
        BlazeType::Bool => "bool".to_string(),
        BlazeType::Ptr { mutable, inner } => {
            let prefix = if *mutable { "mutptr_" } else { "ptr_" };
            format!("{}{}", prefix, slice_mangle(inner))
        }
        BlazeType::Array(inner, n) => format!("arr{}_{}", n, slice_mangle(inner)),
        BlazeType::Slice(inner) => format!("slice_{}", slice_mangle(inner)),
        BlazeType::Custom(name) => name.clone(),
        _ => "opaque".to_string(),
    }
}

fn slice_typedef_name(inner: &BlazeType) -> String {
    format!("blaze_slice_{}", slice_mangle(inner))
}

fn slice_typedef(elem: &BlazeType) -> String {
    format!("typedef struct {{ {}* ptr; size_t len; }} {};\n", freestanding_c_type(elem), slice_typedef_name(elem))
}

/// Format a C11 variable declaration `type name` (handling `[T; N]` array syntax).
fn freestanding_var_decl(ty: &BlazeType, name: &str) -> String {
    match ty {
        BlazeType::Array(inner, len) => format!("{} {}[{}]", freestanding_c_type(inner), name, len),
        _ => format!("{} {}", freestanding_c_type(ty), name),
    }
}

/// Zero-initializer for a hoisted freestanding local variable.
fn freestanding_zero_init(ty: &BlazeType) -> &'static str {
    match ty {
        BlazeType::Bool => "false",
        BlazeType::F32 | BlazeType::F64 | BlazeType::Float => "0.0",
        BlazeType::Ptr { .. } => "NULL",
        BlazeType::Array(_, _) | BlazeType::Slice(_) | BlazeType::Custom(_) => "{0}",
        _ => "0",
    }
}

/// Collect all `BlazeType::Slice(inner)` types referenced in signatures or assignments.
fn collect_slices_in_type(ty: &BlazeType, seen: &mut HashSet<String>, out: &mut Vec<BlazeType>) {
    match ty {
        BlazeType::Slice(inner) => {
            collect_slices_in_type(inner, seen, out);
            let name = slice_typedef_name(inner);
            if seen.insert(name) {
                out.push((**inner).clone());
            }
        }
        BlazeType::Array(inner, _) | BlazeType::Ptr { inner, .. } => {
            collect_slices_in_type(inner, seen, out);
        }
        _ => {}
    }
}

fn collect_slices_in_stmts(stmts: &[Statement], seen: &mut HashSet<String>, out: &mut Vec<BlazeType>) {
    for stmt in stmts {
        match &stmt.node {
            StatementNode::Assignment { types, .. } => {
                for ty in types.iter().flatten() {
                    collect_slices_in_type(ty, seen, out);
                }
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_slices_in_stmts(body, seen, out);
                if let Some(eb) = else_body {
                    collect_slices_in_stmts(eb, seen, out);
                }
            }
            StatementNode::WhileBlock { body, .. }
            | StatementNode::ForBlock { body, .. }
            | StatementNode::Unsafe { body } => {
                collect_slices_in_stmts(body, seen, out);
            }
            StatementNode::Match { arms, .. } => {
                for arm in arms {
                    collect_slices_in_stmts(&arm.body, seen, out);
                }
            }
            _ => {}
        }
    }
}

struct FsTypeEnv<'a> {
    structs: &'a HashMap<String, Vec<(String, BlazeType)>>,
    methods: &'a HashMap<String, HashMap<String, (Vec<Param>, BlazeType)>>,
    enums: &'a HashMap<String, Vec<(String, Vec<BlazeType>)>>,
    func_returns: &'a HashMap<String, BlazeType>,
}

fn infer_fs_type(expr: &Expr, known: &HashMap<String, BlazeType>, env: &FsTypeEnv<'_>) -> BlazeType {
    match expr {
        Expr::Bool(_) => BlazeType::Bool,
        Expr::Float(_) => BlazeType::F64,
        Expr::Int(_) => BlazeType::I64,
        Expr::Bytes(_) => BlazeType::Slice(Box::new(BlazeType::U8)),
        Expr::Nil => BlazeType::Ptr {
            mutable: false,
            inner: Box::new(BlazeType::Nil),
        },
        Expr::Variable(name) => known.get(name).cloned().unwrap_or(BlazeType::I64),
        Expr::Compare { .. } => BlazeType::Bool,
        Expr::UnaryOp { operator: Operator::Not, .. } => BlazeType::Bool,
        Expr::UnaryOp { operand, .. } => infer_fs_type(operand, known, env),
        Expr::BinaryOp {
            left,
            operator: Operator::Mul,
            right,
        } if matches!(&**left, Expr::List(_)) || matches!(&**right, Expr::List(_)) => {
            let list_expr = if matches!(&**left, Expr::List(_)) {
                &**left
            } else {
                &**right
            };
            let elem_ty = match list_expr {
                Expr::List(items) if !items.is_empty() => infer_fs_type(&items[0], known, env),
                _ => BlazeType::I64,
            };
            BlazeType::Slice(Box::new(elem_ty))
        }
        Expr::BinaryOp { operator: Operator::And | Operator::Or, .. } => BlazeType::Bool,
        Expr::BinaryOp { left, operator, right } => {
            let (l, r) = (infer_fs_type(left, known, env), infer_fs_type(right, known, env));
            match (l.is_float(), r.is_float()) {
                (true, true) if matches!(**left, Expr::Float(_)) => r,
                (true, _) => l,
                (false, true) => r,
                (false, false) if matches!(operator, Operator::Div) && l.is_int() && r.is_int() => BlazeType::F64,
                _ => l,
            }
        }
        Expr::Conditional { then_val, .. } => infer_fs_type(then_val, known, env),
        Expr::Index { array, .. } => match infer_fs_type(array, known, env) {
            BlazeType::Ptr { inner, .. }
            | BlazeType::Array(inner, _)
            | BlazeType::Slice(inner) => *inner,
            _ => BlazeType::I64,
        },
        Expr::Slice { array, .. } => match infer_fs_type(array, known, env) {
            BlazeType::Array(inner, _) | BlazeType::Slice(inner) | BlazeType::Ptr { inner, .. } => {
                BlazeType::Slice(inner)
            }
            other => other,
        },
        Expr::Instantiate { class_name, .. } => BlazeType::Custom(class_name.clone()),
        Expr::AddressOf { mutable, target } => BlazeType::Ptr {
            mutable: *mutable,
            inner: match (&**target, infer_fs_type(target, known, env)) {
                // An array's address is that of its first element.
                (_, BlazeType::Array(elem, _)) => elem,
                (Expr::Variable(f), _) if !known.contains_key(f) && env.func_returns.contains_key(f) => {
                    Box::new(BlazeType::Nil)
                }
                (_, other) => Box::new(other),
            },
        },
        Expr::Cast { ty, .. } => ty.clone(),
        Expr::PropertyAccess { obj, property } => {
            if let Expr::Variable(ename) = &**obj {
                if env.enums.contains_key(ename) && !known.contains_key(ename) {
                    return BlazeType::Custom(ename.clone());
                }
            }
            let recv = match infer_fs_type(obj, known, env) {
                BlazeType::Ptr { inner, .. } => *inner,
                other => other,
            };
            if let BlazeType::Custom(sname) = recv {
                if env.enums.contains_key(&sname) && property == "tag" {
                    return BlazeType::I32;
                }
                if let Some(fields) = env.structs.get(&sname) {
                    if let Some((_, fty)) = fields.iter().find(|(n, _)| n == property) {
                        return fty.clone();
                    }
                }
            }
            BlazeType::I64
        }
        Expr::Comprehension {
            kind: CompKind::List,
            element,
            variable,
            ..
        } => {
            let mut inner_known = known.clone();
            inner_known.insert(variable.clone(), BlazeType::I64);
            let elem_ty = infer_fs_type(element, &inner_known, env);
            BlazeType::Slice(Box::new(elem_ty))
        }
        Expr::Call { callee, arguments, .. } => match &**callee {
            Expr::Variable(name) => {
                if name == "len" || name == "int" {
                    BlazeType::I64
                } else if name == "inb" {
                    BlazeType::U8
                } else if name == "inw" {
                    BlazeType::U16
                } else if name == "inl" {
                    BlazeType::U32
                } else if name == "float" {
                    BlazeType::F64
                } else if name == "bool" {
                    BlazeType::Bool
                } else if name == "abs" {
                    arguments
                        .first()
                        .map(|a| infer_fs_type(a, known, env))
                        .unwrap_or(BlazeType::I64)
                } else if env.structs.contains_key(name) {
                    BlazeType::Custom(name.clone())
                } else {
                    env.func_returns.get(name).cloned().unwrap_or(BlazeType::I64)
                }
            }
            Expr::PropertyAccess { obj, property } => {
                if let Expr::Variable(ename) = &**obj {
                    if env.enums.contains_key(ename) && !known.contains_key(ename) {
                        return BlazeType::Custom(ename.clone());
                    }
                }
                let recv = match infer_fs_type(obj, known, env) {
                    BlazeType::Ptr { inner, .. } => *inner,
                    other => other,
                };
                if let BlazeType::Custom(sname) = recv {
                    if let Some(m) = env.methods.get(&sname).and_then(|ms| ms.get(property)) {
                        return m.1.clone();
                    }
                }
                BlazeType::I64
            }
            _ => BlazeType::I64,
        },
        _ => BlazeType::I64,
    }
}

fn collect_pattern_bound_names(
    pat: &Pattern,
    subj_ty: &BlazeType,
    env: &FsTypeEnv<'_>,
    local_types: &mut HashMap<String, BlazeType>,
    order: &mut Vec<String>,
) {
    match pat {
        Pattern::Wildcard | Pattern::Literal(_) => {}
        Pattern::Capture(name) => {
            if !order.contains(name) {
                order.push(name.clone());
            }
            local_types.entry(name.clone()).or_insert_with(|| subj_ty.clone());
        }
        Pattern::As(inner, name) => {
            collect_pattern_bound_names(inner, subj_ty, env, local_types, order);
            if !order.contains(name) {
                order.push(name.clone());
            }
            local_types.entry(name.clone()).or_insert_with(|| subj_ty.clone());
        }
        Pattern::Enum { enum_name, variant, args } => {
            let payload_tys = env
                .enums
                .get(enum_name)
                .and_then(|vs| vs.iter().find(|(v, _)| v == variant))
                .map(|(_, tys)| tys.as_slice())
                .unwrap_or(&[]);
            for (i, a) in args.iter().enumerate() {
                let pty = payload_tys.get(i).cloned().unwrap_or(BlazeType::I64);
                collect_pattern_bound_names(a, &pty, env, local_types, order);
            }
        }
        Pattern::Or(alts) => {
            if let Some(first) = alts.first() {
                collect_pattern_bound_names(first, subj_ty, env, local_types, order);
            }
        }
        _ => {}
    }
}

/// Collect `(name, BlazeType)` for every name bound in `stmts`, in first-assignment order.
fn freestanding_bound_names(
    stmts: &[Statement],
    local_types: &mut HashMap<String, BlazeType>,
    order: &mut Vec<String>,
    env: &FsTypeEnv<'_>,
) {
    for stmt in stmts {
        match &stmt.node {
            StatementNode::Assignment { names, types, values, .. } => {
                for (i, name) in names.iter().enumerate() {
                    if !order.contains(name) {
                        order.push(name.clone());
                    }
                    if let Some(Some(ty)) = types.get(i) {
                        local_types.entry(name.clone()).or_insert_with(|| ty.clone());
                    } else if !local_types.contains_key(name) {
                        if let Some(val) = values.get(i) {
                            local_types.insert(name.clone(), infer_fs_type(val, local_types, env));
                        }
                    }
                }
            }
            StatementNode::ForBlock { loop_variable, iterable, body } => {
                if !order.contains(loop_variable) {
                    order.push(loop_variable.clone());
                }
                let elem_ty = match infer_fs_type(iterable, local_types, env) {
                    BlazeType::Array(inner, _) | BlazeType::Slice(inner) => *inner,
                    _ => BlazeType::I64,
                };
                local_types.entry(loop_variable.clone()).or_insert(elem_ty);
                freestanding_bound_names(body, local_types, order, env);
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                freestanding_bound_names(body, local_types, order, env);
                if let Some(eb) = else_body {
                    freestanding_bound_names(eb, local_types, order, env);
                }
            }
            StatementNode::WhileBlock { body, .. } | StatementNode::Unsafe { body } => {
                freestanding_bound_names(body, local_types, order, env);
            }
            StatementNode::Match { subject, arms } => {
                let subj_ty = infer_fs_type(subject, local_types, env);
                for arm in arms {
                    collect_pattern_bound_names(&arm.pattern, &subj_ty, env, local_types, order);
                    freestanding_bound_names(&arm.body, local_types, order, env);
                }
            }
            _ => {}
        }
    }
}

fn effective_param_type(idx: usize, param: &Param, owner: Option<&str>) -> BlazeType {
    match owner {
        Some(sname) if idx == 0 && matches!(param.ty, BlazeType::Any) => BlazeType::Ptr {
            mutable: true,
            inner: Box::new(BlazeType::Custom(sname.to_string())),
        },
        _ => param.ty.clone(),
    }
}

fn format_c_include(header: &str) -> String {
    if header.starts_with('"') || header.starts_with('<') {
        format!("#include {}\n", header)
    } else {
        format!("#include <{}>\n", header)
    }
}

fn is_c_import_expr(expr: &Expr) -> Option<&str> {
    if let Expr::Call {
        callee,
        arguments,
        keywords,
    } = expr
    {
        if keywords.is_empty() && arguments.len() == 1 {
            if let (Expr::Variable(name), Expr::String(header)) = (&**callee, &arguments[0]) {
                if name == "c_import" {
                    return Some(header.as_str());
                }
            }
        }
    }
    None
}

fn collect_c_imports_expr(expr: &Expr, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    if let Some(h) = is_c_import_expr(expr) {
        if seen.insert(h.to_string()) {
            out.push(h.to_string());
        }
        return;
    }
    match expr {
        Expr::UnaryOp { operand, .. } => collect_c_imports_expr(operand, seen, out),
        Expr::BinaryOp { left, right, .. } => {
            collect_c_imports_expr(left, seen, out);
            collect_c_imports_expr(right, seen, out);
        }
        Expr::Compare { first, rest } => {
            collect_c_imports_expr(first, seen, out);
            for (_, op) in rest {
                collect_c_imports_expr(op, seen, out);
            }
        }
        Expr::Call {
            callee, arguments, ..
        } => {
            collect_c_imports_expr(callee, seen, out);
            for arg in arguments {
                collect_c_imports_expr(arg, seen, out);
            }
        }
        Expr::List(items) => {
            for item in items {
                collect_c_imports_expr(item, seen, out);
            }
        }
        Expr::Index { array, index } => {
            collect_c_imports_expr(array, seen, out);
            collect_c_imports_expr(index, seen, out);
        }
        Expr::Conditional {
            condition,
            then_val,
            else_val,
        } => {
            collect_c_imports_expr(condition, seen, out);
            collect_c_imports_expr(then_val, seen, out);
            collect_c_imports_expr(else_val, seen, out);
        }
        _ => {}
    }
}

fn collect_c_imports_stmts(stmts: &[Statement], seen: &mut HashSet<String>, out: &mut Vec<String>) {
    for stmt in stmts {
        match &stmt.node {
            StatementNode::Assignment { values, .. } => {
                for v in values {
                    collect_c_imports_expr(v, seen, out);
                }
            }
            StatementNode::ExprStatement(e) => collect_c_imports_expr(e, seen, out),
            StatementNode::IfBlock {
                condition,
                body,
                else_body,
            } => {
                collect_c_imports_expr(condition, seen, out);
                collect_c_imports_stmts(body, seen, out);
                if let Some(eb) = else_body {
                    collect_c_imports_stmts(eb, seen, out);
                }
            }
            StatementNode::WhileBlock { condition, body } => {
                collect_c_imports_expr(condition, seen, out);
                collect_c_imports_stmts(body, seen, out);
            }
            StatementNode::ForBlock { iterable, body, .. } => {
                collect_c_imports_expr(iterable, seen, out);
                collect_c_imports_stmts(body, seen, out);
            }
            StatementNode::Return(Some(e)) => collect_c_imports_expr(e, seen, out),
            StatementNode::Unsafe { body } => collect_c_imports_stmts(body, seen, out),
            StatementNode::Match { subject, arms } => {
                collect_c_imports_expr(subject, seen, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        collect_c_imports_expr(g, seen, out);
                    }
                    collect_c_imports_stmts(&arm.body, seen, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_c_imports(functions: &[FunctionDef], statements: &[Statement]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for f in functions {
        collect_c_imports_stmts(&f.body, &mut seen, &mut out);
    }
    collect_c_imports_stmts(statements, &mut seen, &mut out);
    out
}

fn collect_c_imports_all(
    structs: &[StructDef],
    functions: &[FunctionDef],
    statements: &[Statement],
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in structs {
        for m in &s.methods {
            for dec in &m.decorators {
                collect_c_imports_expr(dec, &mut seen, &mut out);
            }
            collect_c_imports_stmts(&m.body, &mut seen, &mut out);
        }
    }
    for f in functions {
        for dec in &f.decorators {
            collect_c_imports_expr(dec, &mut seen, &mut out);
        }
        collect_c_imports_stmts(&f.body, &mut seen, &mut out);
    }
    collect_c_imports_stmts(statements, &mut seen, &mut out);
    out
}

fn collect_hosted_modules_stmts(stmts: &[Statement], out: &mut HashSet<String>) {
    for s in stmts {
        match &s.node {
            StatementNode::Import { module: m, .. } => {
                out.insert(m.clone());
            }
            StatementNode::ImportFrom { module, .. } => {
                out.insert(module.clone());
            }
            StatementNode::IfBlock { body, else_body, .. } => {
                collect_hosted_modules_stmts(body, out);
                if let Some(eb) = else_body {
                    collect_hosted_modules_stmts(eb, out);
                }
            }
            StatementNode::WhileBlock { body, .. }
            | StatementNode::ForBlock { body, .. }
            | StatementNode::Unsafe { body } => collect_hosted_modules_stmts(body, out),
            StatementNode::TryCatch {
                try_body,
                catches,
                finally_body,
            } => {
                collect_hosted_modules_stmts(try_body, out);
                for c in catches {
                    collect_hosted_modules_stmts(&c.body, out);
                }
                if let Some(fb) = finally_body {
                    collect_hosted_modules_stmts(fb, out);
                }
            }
            _ => {}
        }
    }
}

fn collect_hosted_modules(functions: &[FunctionDef], statements: &[Statement]) -> HashSet<String> {
    let mut out = HashSet::new();
    for f in functions {
        collect_hosted_modules_stmts(&f.body, &mut out);
    }
    collect_hosted_modules_stmts(statements, &mut out);
    out
}

pub struct Codegen {
    output: String,
    indent_level: usize,
    declared_vars: std::collections::HashSet<String>,
    local_types: HashMap<String, BlazeType>,
    known_structs: HashSet<String>,
    hosted_classes: HashSet<String>,
    hosted_modules: HashSet<String>,
    async_funcs: HashSet<String>,
    imported_fns: HashMap<String, String>,
    shadow_vars: HashSet<String>,
    in_async_fn: bool,
    async_try_frames: Vec<(usize, bool, bool)>,
    coro_next_state: usize,
    coro_value_fields: Vec<String>,
    coro_int_fields: Vec<String>,
    coro_i64_fields: Vec<String>,
    struct_fields: HashMap<String, Vec<(String, BlazeType)>>,
    struct_methods: HashMap<String, HashMap<String, (Vec<Param>, BlazeType)>>,
    known_enums: HashMap<String, Vec<(String, Vec<BlazeType>)>>,
    extern_params: HashMap<String, Vec<BlazeType>>,
    extern_returns: HashMap<String, BlazeType>,
    func_returns: HashMap<String, BlazeType>,
    global_types: HashMap<String, BlazeType>,
    global_vars: HashSet<String>,
    temp_counter: usize,
    try_frames: Vec<(usize, bool)>,
    stmt_has_tmp: bool,
    local_owned_vars: Vec<String>,
    strict_mode: bool,
    unboxed_funcs: HashMap<String, (Vec<Param>, BlazeType)>,
    in_unboxed_hosted: bool,
    in_unsafe: bool,
    owned_slices: Vec<String>,
    /// Slice types that only expressions mention, so no declaration names them.
    extra_slices: Vec<BlazeType>,
    /// Inside a global's initial value, where C allows no typed literals.
    in_static_init: bool,
    /// Assembly names of functions renamed by `@export("...")`.
    symbols: HashMap<String, String>,
    mode: CodegenMode,
}

impl Default for Codegen {
    fn default() -> Self {
        Self::new()
    }
}

impl Codegen {
    pub fn new() -> Self {
        Self::with_mode(CodegenMode::Hosted)
    }

    pub fn new_freestanding() -> Self {
        Self::with_mode(CodegenMode::Freestanding)
    }

    pub fn with_mode(mode: CodegenMode) -> Self {
        Self {
            output: String::new(),
            indent_level: 0,
            declared_vars: std::collections::HashSet::new(),
            local_types: HashMap::new(),
            known_structs: HashSet::new(),
            hosted_classes: HashSet::new(),
            hosted_modules: HashSet::new(),
            async_funcs: HashSet::new(),
            imported_fns: HashMap::new(),
            shadow_vars: HashSet::new(),
            in_async_fn: false,
            async_try_frames: Vec::new(),
            coro_next_state: 1,
            coro_value_fields: Vec::new(),
            coro_int_fields: Vec::new(),
            coro_i64_fields: Vec::new(),
            struct_fields: HashMap::new(),
            struct_methods: HashMap::new(),
            known_enums: HashMap::new(),
            extern_params: HashMap::new(),
            extern_returns: HashMap::new(),
            func_returns: HashMap::new(),
            global_types: HashMap::new(),
            global_vars: HashSet::new(),
            temp_counter: 0,
            try_frames: Vec::new(),
            stmt_has_tmp: false,
            local_owned_vars: Vec::new(),
            strict_mode: false,
            unboxed_funcs: HashMap::new(),
            in_unboxed_hosted: false,
            in_unsafe: false,
            owned_slices: Vec::new(),
            extra_slices: Vec::new(),
            in_static_init: false,
            symbols: HashMap::new(),
            mode,
        }
    }

    pub fn set_strict(&mut self, strict: bool) {
        self.strict_mode = strict;
    }

    fn indent(&self) -> String {
        "    ".repeat(self.indent_level)
    }

    /// Lower a full [`Program`] (including `structs`, `enums`, `globals`, `externs`) to C.
    pub fn transpile_program(&mut self, program: &Program) -> String {
        if self.mode == CodegenMode::Freestanding {
            return self.transpile_freestanding_program(program);
        }
        self.extern_params = program
            .externs
            .iter()
            .map(|e| (e.name.clone(), e.params.iter().map(|p| p.ty.clone()).collect()))
            .collect();
        self.extern_returns = program
            .externs
            .iter()
            .map(|e| {
                (
                    e.name.clone(),
                    e.return_type.clone().unwrap_or(BlazeType::Nil),
                )
            })
            .collect();
        let mut classes = program.classes.clone();
        for s in &program.structs {
            let mut methods = s.methods.clone();
            if !methods.iter().any(|m| m.name == "init") {
                let mut params = vec![Param {
                    name: "self".to_string(),
                    ty: BlazeType::Any,
                    default: None,
                }];
                let mut body = Vec::new();
                for (fname, fty) in &s.fields {
                    params.push(Param {
                        name: fname.clone(),
                        ty: fty.clone(),
                        default: None,
                    });
                    body.push(Statement {
                        node: StatementNode::SetProperty {
                            obj: Expr::Variable("self".to_string()),
                            property: fname.clone(),
                            value: Expr::Variable(fname.clone()),
                        },
                        span: s.span.clone(),
                    });
                }
                methods.push(FunctionDef {
                    name: "init".to_string(),
                    decorators: Vec::new(),
                    params,
                    kwonly: 0,
                    vararg: None,
                    kwarg: None,
                    return_type: None,
                    body,
                    is_async: false,
                    span: s.span.clone(),
                });
            }
            classes.push(ClassDef {
                name: s.name.clone(),
                extends: Vec::new(),
                fields: Vec::new(),
                methods,
                decorators: Vec::new(),
                annotated: s
                    .fields
                    .iter()
                    .map(|(n, t)| (n.clone(), t.clone(), None))
                    .collect(),
                span: s.span.clone(),
            });
        }
        self.hosted_classes = classes.iter().map(|c| c.name.clone()).collect();
        let mut stmts = Vec::with_capacity(program.globals.len() + program.enums.len() + program.statements.len());
        for g in &program.globals {
            stmts.push(Statement {
                node: StatementNode::Assignment {
                    names: vec![g.name.clone()],
                    types: vec![Some(g.ty.clone())],
                    values: vec![g.value.clone()],
                    star: None,
                },
                span: g.span.clone(),
            });
        }
        for e in &program.enums {
            let mut entries = Vec::new();
            for (idx, (vname, _)) in e.variants.iter().enumerate() {
                entries.push((Expr::String(vname.clone()), Expr::Int(idx as i64)));
            }
            stmts.push(Statement {
                node: StatementNode::Assignment {
                    names: vec![e.name.clone()],
                    types: vec![None],
                    values: vec![Expr::Dict(entries)],
                    star: None,
                },
                span: e.span.clone(),
            });
        }
        stmts.extend(program.statements.iter().cloned());
        self.transpile(&program.functions, &classes, &stmts)
    }

    fn var_ref(&self, name: &str) -> String {
        if self.in_async_fn
            && !self.hosted_modules.contains(name)
            && !self.shadow_vars.contains(name)
            && !self.global_vars.contains(name)
        {
            format!("f->var_{}", name)
        } else {
            format!("var_{}", name)
        }
    }

    fn emit_hosted_function(&mut self, c_name: &str, func: &FunctionDef) {
        if func.is_async {
            self.emit_hosted_async_function(func);
            return;
        }
        self.in_async_fn = false;
        self.declared_vars.clear();
        self.try_frames.clear();
        self.local_owned_vars.clear();
        for m in &self.hosted_modules {
            self.declared_vars.insert(m.clone());
        }
        let own = crate::kernel_rules::own_names(&func.body);
        for gv in self.global_vars.iter().filter(|gv| !own.contains(*gv)) {
            self.declared_vars.insert(gv.clone());
        }
        for p in &func.params {
            self.declared_vars.insert(p.name.clone());
        }
        self.output.push_str(&format!("Value {}(", c_name));
        for (i, p) in func.params.iter().enumerate() {
            if i > 0 {
                self.output.push_str(", ");
            }
            self.output.push_str(&format!("Value var_{}", p.name));
        }
        self.output.push_str(") {\n");
        self.indent_level += 1;
        let mut assigned_in_body = HashSet::new();
        crate::names::bind_all(&func.body, &mut assigned_in_body);
        for p in &func.params {
            if assigned_in_body.contains(&p.name) {
                self.output.push_str(&format!(
                    "{}var_{} = blaze_retain(var_{});\n",
                    self.indent(),
                    p.name,
                    p.name
                ));
                self.local_owned_vars.push(p.name.clone());
            }
        }
        self.hoist_declarations(&func.body);
        let fn_exc_seq = if !self.local_owned_vars.is_empty() {
            let seq = self.temp_counter;
            self.temp_counter += 1;
            let ptrs = self
                .local_owned_vars
                .iter()
                .map(|lv| format!("&var_{}", lv))
                .collect::<Vec<_>>()
                .join(", ");
            self.output.push_str(&format!(
                "{}Value* _cv_{}[] = {{ {} }};\n",
                self.indent(), seq, ptrs
            ));
            self.output.push_str(&format!(
                "{}BlazeExcFrame exc_frame_{}; exc_frame_{}.prev = blaze_exc_top; exc_frame_{}.tmp_mark = blaze_tmp_mark(); exc_frame_{}.is_cleanup = 1; exc_frame_{}.cleanup_vars = _cv_{}; exc_frame_{}.n_cleanup_vars = {}; blaze_exc_top = &exc_frame_{};\n",
                self.indent(), seq, seq, seq, seq, seq, seq, seq, self.local_owned_vars.len(), seq
            ));
            self.try_frames.push((seq, true));
            Some(seq)
        } else {
            None
        };
        for stmt in &func.body {
            self.transpile_statement(stmt);
        }
        let locals_to_release = std::mem::take(&mut self.local_owned_vars);
        if let Some(seq) = fn_exc_seq {
            self.try_frames.pop();
            self.output.push_str(&format!("{}blaze_tmp_drain(exc_frame_{}.tmp_mark);\n", self.indent(), seq));
            self.output.push_str(&format!("{}blaze_exc_top = exc_frame_{}.prev;\n", self.indent(), seq));
        }
        for lv in &locals_to_release {
            self.output.push_str(&format!("{}blaze_release(var_{});\n", self.indent(), lv));
        }
        self.output.push_str(&format!("{}return val_nil();\n", self.indent()));
        self.indent_level -= 1;
        self.output.push_str("}\n\n");
    }

    fn emit_hosted_async_function(&mut self, func: &FunctionDef) {
        self.in_async_fn = true;
        self.async_try_frames.clear();
        self.coro_next_state = 1;
        self.coro_value_fields.clear();
        self.coro_int_fields.clear();
        self.coro_i64_fields.clear();
        self.declared_vars.clear();
        for m in &self.hosted_modules {
            self.declared_vars.insert(m.clone());
        }
        let all_globals = self.global_vars.clone();
        let own = crate::kernel_rules::own_names(&func.body);
        self.global_vars.retain(|gv| !own.contains(gv));
        for gv in &self.global_vars {
            self.declared_vars.insert(gv.clone());
        }
        for p in &func.params {
            if self.declared_vars.insert(p.name.clone()) {
                self.coro_value_fields.push(format!("var_{}", p.name));
            }
        }
        let mut bound = Vec::new();
        bound_names(&func.body, &mut bound);
        for b in bound {
            if !self.global_vars.contains(&b) && self.declared_vars.insert(b.clone()) {
                self.coro_value_fields.push(format!("var_{}", b));
            }
        }

        let saved_output = std::mem::take(&mut self.output);
        let saved_indent = self.indent_level;
        self.indent_level = 3;
        for stmt in &func.body {
            self.transpile_statement(stmt);
        }
        let body_buf = std::mem::replace(&mut self.output, saved_output);
        self.indent_level = saved_indent;
        self.in_async_fn = false;
        self.global_vars = all_globals;

        let frame_name = format!("CoroFrame_{}", func.name);
        self.output.push_str(&format!("typedef struct {} {{\n    BlazeCoro base;\n", frame_name));
        for vf in &self.coro_value_fields {
            self.output.push_str(&format!("    Value {};\n", vf));
        }
        for itf in &self.coro_int_fields {
            self.output.push_str(&format!("    int {};\n", itf));
        }
        for i64f in &self.coro_i64_fields {
            self.output.push_str(&format!("    long long {};\n", i64f));
        }
        self.output.push_str(&format!("}} {};\n\n", frame_name));

        self.output.push_str(&format!("static void coro_cleanup_{}(BlazeCoro* bc) {{\n", func.name));
        self.output.push_str(&format!("    {}* f = ({}*)bc;\n", frame_name, frame_name));
        for vf in &self.coro_value_fields {
            self.output.push_str(&format!("    blaze_release(f->{});\n", vf));
        }
        self.output.push_str("}\n\n");

        self.output.push_str(&format!(
            "static int coro_step_{}(BlazeCoro* bc, int is_err, Value send_val, BlazeAioReq* out_req) {{\n",
            func.name
        ));
        self.output.push_str(&format!("    {}* f = ({}*)bc;\n", frame_name, frame_name));
        self.output.push_str("    BlazeExcFrame step_exc;\n");
        self.output.push_str("    step_exc.prev = blaze_exc_top;\n");
        self.output.push_str("    step_exc.tmp_mark = blaze_tmp_mark();\n");
        self.output.push_str("    step_exc.is_cleanup = 0; step_exc.cleanup_vars = NULL; step_exc.n_cleanup_vars = 0;\n");
        self.output.push_str("    blaze_exc_top = &step_exc;\n");
        self.output.push_str("    if (setjmp(step_exc.env) != 0) {\n");
        self.output.push_str("        is_err = 1;\n");
        self.output.push_str("        send_val = blaze_exc_value;\n");
        self.output.push_str("    }\n");
        self.output.push_str("    while (1) {\n");
        self.output.push_str("        if (is_err) {\n");
        self.output.push_str("            is_err = 0;\n");
        self.output.push_str("            if (f->base.catch_top > 0) {\n");
        self.output.push_str("                blaze_release(f->base.exc_val);\n");
        self.output.push_str("                f->base.exc_val = blaze_retain(send_val);\n");
        self.output.push_str("                f->base.state = f->base.catch_states[--f->base.catch_top];\n");
        self.output.push_str("                blaze_exc_top = &step_exc;\n");
        self.output.push_str("                continue;\n");
        self.output.push_str("            }\n");
        self.output.push_str("            blaze_exc_top = step_exc.prev;\n");
        self.output.push_str("            blaze_release(f->base.error);\n");
        self.output.push_str("            f->base.error = blaze_retain(send_val);\n");
        self.output.push_str("            return BLAZE_STEP_ERR;\n");
        self.output.push_str("        }\n");
        self.output.push_str("        switch (f->base.state) {\n");
        self.output.push_str("            case 0:\n");
        self.output.push_str(&body_buf);
        self.output.push_str("            blaze_release(f->base.result);\n");
        self.output.push_str("            f->base.result = val_nil();\n");
        self.output.push_str("            blaze_exc_top = step_exc.prev;\n");
        self.output.push_str("            return BLAZE_STEP_DONE;\n");
        self.output.push_str("        }\n");
        self.output.push_str("    }\n");
        self.output.push_str("}\n\n");

        self.output.push_str(&format!("Value async_{}(", func.name));
        for (i, p) in func.params.iter().enumerate() {
            if i > 0 {
                self.output.push_str(", ");
            }
            self.output.push_str(&format!("Value var_{}", p.name));
        }
        self.output.push_str(") {\n");
        self.output.push_str(&format!("    {}* f = calloc(1, sizeof({}));\n", frame_name, frame_name));
        self.output.push_str("    f->base.rc = 1;\n");
        self.output.push_str(&format!("    f->base.step = coro_step_{};\n", func.name));
        self.output.push_str(&format!("    f->base.cleanup = coro_cleanup_{};\n", func.name));
        for p in &func.params {
            self.output.push_str(&format!("    f->var_{} = blaze_retain(var_{});\n", p.name, p.name));
        }
        self.output.push_str("    Value cv; cv.type = VAL_CORO; cv.coro_ptr = (BlazeCoro*)f; return cv;\n");
        self.output.push_str("}\n\n");
    }

    fn split_awaits_expr(&mut self, expr: &Expr, awaits: &mut Vec<(String, Expr)>) -> Expr {
        match expr {
            Expr::Await(inner) => {
                let lowered = self.split_awaits_expr(inner, awaits);
                let seq = self.temp_counter;
                self.temp_counter += 1;
                let tname = format!("await_{}", seq);
                self.coro_value_fields.push(format!("var_{}", tname));
                awaits.push((tname.clone(), lowered));
                Expr::Variable(tname)
            }
            Expr::UnaryOp { operator, operand } => Expr::UnaryOp {
                operator: operator.clone(),
                operand: Box::new(self.split_awaits_expr(operand, awaits)),
            },
            Expr::BinaryOp { left, operator, right } => Expr::BinaryOp {
                left: Box::new(self.split_awaits_expr(left, awaits)),
                operator: operator.clone(),
                right: Box::new(self.split_awaits_expr(right, awaits)),
            },
            Expr::Compare { first, rest } => Expr::Compare {
                first: Box::new(self.split_awaits_expr(first, awaits)),
                rest: rest
                    .iter()
                    .map(|(op, e)| (op.clone(), self.split_awaits_expr(e, awaits)))
                    .collect(),
            },
            Expr::Conditional { condition, then_val, else_val } => Expr::Conditional {
                condition: Box::new(self.split_awaits_expr(condition, awaits)),
                then_val: Box::new(self.split_awaits_expr(then_val, awaits)),
                else_val: Box::new(self.split_awaits_expr(else_val, awaits)),
            },
            Expr::PropertyAccess { obj, property } => Expr::PropertyAccess {
                obj: Box::new(self.split_awaits_expr(obj, awaits)),
                property: property.clone(),
            },
            Expr::Index { array, index } => Expr::Index {
                array: Box::new(self.split_awaits_expr(array, awaits)),
                index: Box::new(self.split_awaits_expr(index, awaits)),
            },
            Expr::Slice { array, start, end, step } => Expr::Slice {
                array: Box::new(self.split_awaits_expr(array, awaits)),
                start: start.as_ref().map(|e| Box::new(self.split_awaits_expr(e, awaits))),
                end: end.as_ref().map(|e| Box::new(self.split_awaits_expr(e, awaits))),
                step: step.as_ref().map(|e| Box::new(self.split_awaits_expr(e, awaits))),
            },
            Expr::List(items) => Expr::List(
                items.iter().map(|e| self.split_awaits_expr(e, awaits)).collect(),
            ),
            Expr::Dict(entries) => Expr::Dict(
                entries
                    .iter()
                    .map(|(k, v)| {
                        (
                            self.split_awaits_expr(k, awaits),
                            self.split_awaits_expr(v, awaits),
                        )
                    })
                    .collect(),
            ),
            Expr::Call { callee, arguments, keywords } => Expr::Call {
                callee: Box::new(self.split_awaits_expr(callee, awaits)),
                arguments: arguments
                    .iter()
                    .map(|a| self.split_awaits_expr(a, awaits))
                    .collect(),
                keywords: keywords.clone(),
            },
            Expr::Instantiate { class_name, arguments, keywords } => Expr::Instantiate {
                class_name: class_name.clone(),
                arguments: arguments
                    .iter()
                    .map(|a| self.split_awaits_expr(a, awaits))
                    .collect(),
                keywords: keywords.clone(),
            },
            other => other.clone(),
        }
    }

    fn emit_awaits_for_expr(&mut self, expr: &Expr) -> Expr {
        if !self.in_async_fn {
            return expr.clone();
        }
        let mut awaits = Vec::new();
        let rewritten = self.split_awaits_expr(expr, &mut awaits);
        for (tname, req_expr) in awaits {
            self.emit_with_temp_scope(|this| {
                let req_code = this.transpile_owned_expr(&req_expr);
                this.output.push_str(&format!("{}out_req->val = {};\n", this.indent(), req_code));
            });
            let resume_state = self.coro_next_state;
            self.coro_next_state += 1;
            self.output.push_str(&format!("{}f->base.state = {};\n", self.indent(), resume_state));
            self.output.push_str(&format!("{}blaze_exc_top = step_exc.prev;\n", self.indent()));
            self.output.push_str(&format!("{}return BLAZE_STEP_YIELD;\n", self.indent()));
            self.output.push_str(&format!("{}case {}:\n", self.indent(), resume_state));
            self.output.push_str(&format!(
                "{}blaze_release(f->var_{}); f->var_{} = blaze_retain(send_val);\n",
                self.indent(),
                tname,
                tname
            ));
        }
        rewritten
    }

    /// Lower a program to C in the configured [`CodegenMode`].
    ///
    /// Callers must run [`unsupported_constructs`] (or [`unsupported_constructs_for_mode`])
    /// first and refuse to proceed if it reports anything.
    pub fn transpile(&mut self, functions: &[FunctionDef], classes: &[ClassDef], statements: &[Statement]) -> String {
        if self.mode == CodegenMode::Freestanding {
            return self.transpile_freestanding(functions, classes, statements);
        }

        for c in classes {
            self.hosted_classes.insert(c.name.clone());
        }
        self.hosted_modules = collect_hosted_modules(functions, statements);
        self.async_funcs = functions
            .iter()
            .filter(|f| f.is_async)
            .map(|f| f.name.clone())
            .collect();
        self.imported_fns.clear();

        let mut mod_bound = Vec::new();
        bound_names(statements, &mut mod_bound);
        let mut mod_globals = HashSet::new();
        for s in functions.iter().flat_map(|f| f.body.iter()) {
            collect_stmt_globals(s, &mut mod_globals);
        }
        for n in &mod_bound {
            mod_globals.insert(n.clone());
        }
        for m in &self.hosted_modules {
            mod_globals.remove(m);
        }
        self.global_vars = mod_globals;

        self.output.clear();
        self.output.push_str(C_RUNTIME);
        self.output.push_str(crate::c_shims::HOSTED_CORE_SHIMS);
        if self.hosted_modules.contains("json") {
            self.output.push_str(crate::c_shims::JSON_C_SHIM);
        }
        if self.hosted_modules.contains("sqlite") {
            self.output.push_str(crate::c_shims::SQLITE_C_SHIM);
        }
        if self.hosted_modules.contains("aio") || !self.async_funcs.is_empty() {
            self.output.push_str(crate::c_shims::AIO_C_SHIM);
        }
        for h in collect_c_imports(functions, statements) {
            self.output.push_str(&format_c_include(&h));
        }
        self.output.push_str("\n// --- Transpiled Code ---\n\n");
        let mut sorted_mods: Vec<String> = self.hosted_modules.iter().cloned().collect();
        sorted_mods.sort();
        for m in &sorted_mods {
            self.output.push_str(&format!("static Value var_{} = {{ VAL_NIL, {{ 0 }} }};\n", m));
        }
        let mut sorted_globals: Vec<String> = self.global_vars.iter().cloned().collect();
        sorted_globals.sort();
        for gv in &sorted_globals {
            self.output.push_str(&format!("static Value var_{} = {{ VAL_NIL, {{ 0 }} }};\n", gv));
        }
        self.output.push_str("Value blaze_construct(const char* name, int argc, Value* argv);\n");
        self.output.push_str("Value blaze_call_method(Value obj, const char* name, int argc, Value* argv);\n");

        // Lower eligible `# @strict` / `@strict` scalar & slice functions to unboxed C.
        self.unboxed_funcs.clear();
        let mut strict_candidates: HashSet<String> = HashSet::new();
        for f in functions {
            if is_unboxed_signature_eligible(f, self.strict_mode) {
                strict_candidates.insert(f.name.clone());
            }
        }
        loop {
            let prev_len = strict_candidates.len();
            let mut next = HashSet::new();
            for f in functions {
                if strict_candidates.contains(&f.name)
                    && stmts_are_unboxed_strict(&f.body, &strict_candidates, &self.global_vars, &self.extern_returns)
                {
                    next.insert(f.name.clone());
                }
            }
            strict_candidates = next;
            if strict_candidates.len() == prev_len {
                break;
            }
        }
        let mut unboxed_slice_elems: Vec<BlazeType> = Vec::new();
        let mut seen_unboxed_slices: HashSet<String> = HashSet::new();
        for f in functions {
            if strict_candidates.contains(&f.name) {
                let mut ret = f.return_type.clone().unwrap_or(BlazeType::Nil);
                if matches!(ret, BlazeType::Int) {
                    ret = BlazeType::I64;
                } else if matches!(ret, BlazeType::Float) {
                    ret = BlazeType::F64;
                }
                self.unboxed_funcs.insert(f.name.clone(), (f.params.clone(), ret));
                for p in &f.params {
                    collect_slices_in_type(&p.ty, &mut seen_unboxed_slices, &mut unboxed_slice_elems);
                }
                if let Some(rt) = &f.return_type {
                    collect_slices_in_type(rt, &mut seen_unboxed_slices, &mut unboxed_slice_elems);
                }
                collect_slices_in_stmts(&f.body, &mut seen_unboxed_slices, &mut unboxed_slice_elems);
                collect_unboxed_inferred_slices(&f.body, &mut seen_unboxed_slices, &mut unboxed_slice_elems);
            }
        }
        for elem in &unboxed_slice_elems {
            let name = slice_typedef_name(elem);
            let elem_c = freestanding_c_type(elem);
            self.output.push_str(&format!(
                "typedef struct {{ {}* ptr; size_t len; }} {};\n",
                elem_c, name
            ));
        }

        // Forward declare unboxed `# @strict` fast paths and boxed wrappers
        for func in functions {
            if let Some((params, ret)) = self.unboxed_funcs.get(&func.name) {
                let ret_c = freestanding_c_type(ret);
                let p_c = if params.is_empty() {
                    "void".to_string()
                } else {
                    params
                        .iter()
                        .map(|p| freestanding_var_decl(&p.ty, &p.name))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                self.output.push_str(&format!("static {} raw_{}({});\n", ret_c, func.name, p_c));
            }
        }
        for func in functions {
            let prefix = if func.is_async { "async_" } else { "func_" };
            self.output.push_str(&format!("Value {}{}(", prefix, func.name));
            for (i, p) in func.params.iter().enumerate() {
                if i > 0 { self.output.push_str(", "); }
                self.output.push_str(&format!("Value var_{}", p.name));
            }
            self.output.push_str(");\n");
        }
        for c in classes {
            for m in &c.methods {
                self.output.push_str(&format!("Value cls_{}_{}(", c.name, m.name));
                for (i, p) in m.params.iter().enumerate() {
                    if i > 0 { self.output.push_str(", "); }
                    self.output.push_str(&format!("Value var_{}", p.name));
                }
                self.output.push_str(");\n");
            }
        }
        self.output.push('\n');

        // Implement functions and class methods
        for func in functions {
            if self.unboxed_funcs.contains_key(&func.name) {
                self.emit_unboxed_hosted_function(func);
            } else {
                self.emit_hosted_function(&format!("func_{}", func.name), func);
            }
        }
        for c in classes {
            for m in &c.methods {
                self.emit_hosted_function(&format!("cls_{}_{}", c.name, m.name), m);
            }
        }

        // Dynamic constructor and method dispatch helpers
        self.output.push_str("Value blaze_construct(const char* name, int argc, Value* argv) {\n");
        self.output.push_str("    (void)argc; (void)argv;\n");
        self.output.push_str("    Value obj = val_object(name);\n");
        for c in classes {
            self.output.push_str(&format!("    if (strcmp(name, {}) == 0) {{\n", c_string_literal(&c.name)));
            for f in &c.fields {
                if let StatementNode::Assignment { names, values, .. } = &f.node {
                    for (fname, fval) in names.iter().zip(values.iter()) {
                        let code = self.transpile_expr(fval);
                        self.output.push_str(&format!("        val_setprop(obj, {}, {});\n", c_string_literal(fname), code));
                    }
                }
            }
            if let Some(init) = c.methods.iter().find(|m| m.name == "init") {
                let mut call_args = vec!["obj".to_string()];
                for i in 1..init.params.len() {
                    call_args.push(format!("(argc > {} ? argv[{}] : val_nil())", i - 1, i - 1));
                }
                self.output.push_str(&format!(
                    "        blaze_release(cls_{}_init({}));\n",
                    c.name,
                    call_args.join(", ")
                ));
            }
            self.output.push_str("        return obj;\n    }\n");
        }
        self.output.push_str("    return obj;\n}\n\n");

        self.output.push_str("Value blaze_call_method(Value obj, const char* name, int argc, Value* argv) {\n");
        self.output.push_str("    if (obj.type == VAL_OBJECT && obj.obj_ptr) {\n");
        self.output.push_str("        const char* cname = obj.obj_ptr->class_name;\n");
        if self.hosted_modules.contains("json") {
            self.output.push_str("        if (strcmp(cname, \"__mod_json\") == 0) return blaze_mod_json_call(name, argc, argv);\n");
        }
        if self.hosted_modules.contains("sqlite") {
            self.output.push_str("        if (strcmp(cname, \"__mod_sqlite\") == 0) return blaze_mod_sqlite_call(name, argc, argv);\n");
        }
        if self.hosted_modules.contains("aio") || !self.async_funcs.is_empty() {
            self.output.push_str("        if (strcmp(cname, \"__mod_aio\") == 0) return blaze_mod_aio_call(name, argc, argv);\n");
            self.output.push_str("        if (strcmp(cname, \"__chan\") == 0) return blaze_chan_method(obj, name, argc, argv);\n");
        }
        if self.hosted_modules.contains("sys") {
            self.output.push_str("        if (strcmp(cname, \"__mod_sys\") == 0) return blaze_mod_sys_call(name, argc, argv);\n");
        }
        let class_map: HashMap<&str, &ClassDef> = classes.iter().map(|c| (c.name.as_str(), c)).collect();
        for c in classes {
            self.output.push_str(&format!("        if (strcmp(cname, {}) == 0) {{\n", c_string_literal(&c.name)));
            let mut seen_methods = HashSet::new();
            let mut stack = vec![c.name.as_str()];
            let mut visited = HashSet::new();
            while let Some(cur_name) = stack.pop() {
                if !visited.insert(cur_name) {
                    continue;
                }
                if let Some(cur) = class_map.get(cur_name) {
                    for m in &cur.methods {
                        if m.name == "init" || !seen_methods.insert(m.name.clone()) {
                            continue;
                        }
                        let mut call_args = vec!["obj".to_string()];
                        for i in 1..m.params.len() {
                            call_args.push(format!("(argc > {} ? argv[{}] : val_nil())", i - 1, i - 1));
                        }
                        self.output.push_str(&format!(
                            "            if (strcmp(name, {}) == 0) return cls_{}_{}({});\n",
                            c_string_literal(&m.name),
                            cur.name,
                            m.name,
                            call_args.join(", ")
                        ));
                    }
                    for base in cur.extends.iter().rev() {
                        stack.push(base.as_str());
                    }
                }
            }
            self.output.push_str("        }\n");
        }
        self.output.push_str("    }\n");
        self.output.push_str("    return val_builtin_method(obj, name, argc, argv);\n}\n\n");

        // Main execution block
        self.declared_vars.clear();
        self.try_frames.clear();
        self.local_owned_vars.clear();
        for m in &self.hosted_modules {
            self.declared_vars.insert(m.clone());
        }
        for gv in &self.global_vars {
            self.declared_vars.insert(gv.clone());
        }
        self.output.push_str("int main(int argc, char** argv) {\n");
        for m in &sorted_mods {
            self.output.push_str(&format!("    var_{} = val_object(\"__mod_{}\");\n", m, m));
        }
        if self.hosted_modules.contains("sys") {
            self.output.push_str("    {\n        Value _argv = val_list();\n        for (int _ai = 0; _ai < argc; _ai++) list_append(&_argv, val_str(argv[_ai]));\n        val_setprop(var_sys, \"argv\", _argv);\n        blaze_release(_argv);\n#ifdef _WIN32\n        Value _plat = val_str(\"windows\");\n#elif defined(__APPLE__)\n        Value _plat = val_str(\"macos\");\n#else\n        Value _plat = val_str(\"linux\");\n#endif\n        val_setprop(var_sys, \"platform\", _plat);\n        blaze_release(_plat);\n    }\n");
        } else {
            self.output.push_str("    (void)argc; (void)argv;\n");
        }
        self.indent_level += 1;
        self.hoist_declarations(statements);
        self.local_owned_vars.clear();
        for stmt in statements {
            self.transpile_statement(stmt);
        }
        let mut release_names: Vec<String> = self.declared_vars.iter().cloned().collect();
        release_names.sort();
        for name in release_names {
            self.output.push_str(&format!("    blaze_release(var_{});\n", name));
        }
        self.output.push_str("    free(blaze_tmp_buf); blaze_tmp_buf = NULL; blaze_tmp_len = 0; blaze_tmp_cap = 0;\n");
        self.output.push_str("    return 0;\n");
        self.output.push_str("}\n");

        self.output.clone()
    }

    /// Lower a program to pure freestanding C11 (`<stdint.h>`, `<stdbool.h>`,
    /// `<stddef.h>` — no `stdio.h`/`stdlib.h` or dynamic `Value` boxing).
    pub fn transpile_freestanding(
        &mut self,
        functions: &[FunctionDef],
        _classes: &[ClassDef],
        statements: &[Statement],
    ) -> String {
        self.transpile_freestanding_parts(&[], &[], &[], &[], functions, statements)
    }

    /// Lower a full [`Program`] (including `structs`, `enums`, `globals`, `externs`) to pure freestanding C11.
    pub fn transpile_freestanding_program(&mut self, program: &Program) -> String {
        self.transpile_freestanding_parts(
            &program.structs,
            &program.enums,
            &program.globals,
            &program.externs,
            &program.functions,
            &program.statements,
        )
    }

    fn transpile_freestanding_parts(
        &mut self,
        structs: &[StructDef],
        enums: &[EnumDef],
        globals: &[GlobalDecl],
        externs: &[ExternFn],
        functions: &[FunctionDef],
        statements: &[Statement],
    ) -> String {
        self.mode = CodegenMode::Freestanding;
        self.output.clear();
        self.known_structs = structs.iter().map(|s| s.name.clone()).collect();
        self.struct_fields = structs
            .iter()
            .map(|s| (s.name.clone(), s.fields.clone()))
            .collect();
        self.global_types = globals
            .iter()
            .map(|g| (g.name.clone(), g.ty.clone()))
            .collect();
        self.extern_params = externs
            .iter()
            .map(|e| (e.name.clone(), e.params.iter().map(|p| p.ty.clone()).collect()))
            .collect();
        self.struct_methods.clear();
        for s in structs {
            let mut m_map = HashMap::new();
            for m in &s.methods {
                let mut params = m.params.clone();
                if let Some(first) = params.first_mut() {
                    if matches!(first.ty, BlazeType::Any) {
                        first.ty = BlazeType::Ptr {
                            mutable: true,
                            inner: Box::new(BlazeType::Custom(s.name.clone())),
                        };
                    }
                }
                let ret = m.return_type.clone().unwrap_or(BlazeType::Nil);
                m_map.insert(m.name.clone(), (params, ret));
            }
            self.struct_methods.insert(s.name.clone(), m_map);
        }
        self.known_enums = enums
            .iter()
            .map(|e| (e.name.clone(), e.variants.clone()))
            .collect();
        self.func_returns = functions
            .iter()
            .map(|f| (f.name.clone(), f.return_type.clone().unwrap_or(BlazeType::Nil)))
            .chain(externs.iter().map(|e| {
                (e.name.clone(), e.return_type.clone().unwrap_or(BlazeType::Nil))
            }))
            .collect();

        self.symbols = functions.iter().filter_map(|f| Some((f.name.clone(), export_name(f)?))).collect();

        self.output.push_str(FREESTANDING_HEADER);
        self.output.push_str(
            "#if defined(__x86_64__) || defined(__i386__)\n\
             static inline void blaze_outb(uint16_t port, uint8_t val) { __asm__ volatile(\"outb %0, %1\" : : \"a\"(val), \"Nd\"(port)); }\n\
             static inline uint8_t blaze_inb(uint16_t port) { uint8_t ret; __asm__ volatile(\"inb %1, %0\" : \"=a\"(ret) : \"Nd\"(port)); return ret; }\n\
             static inline void blaze_outw(uint16_t port, uint16_t val) { __asm__ volatile(\"outw %0, %1\" : : \"a\"(val), \"Nd\"(port)); }\n\
             static inline uint16_t blaze_inw(uint16_t port) { uint16_t ret; __asm__ volatile(\"inw %1, %0\" : \"=a\"(ret) : \"Nd\"(port)); return ret; }\n\
             static inline void blaze_outl(uint16_t port, uint32_t val) { __asm__ volatile(\"outl %0, %1\" : : \"a\"(val), \"Nd\"(port)); }\n\
             static inline uint32_t blaze_inl(uint16_t port) { uint32_t ret; __asm__ volatile(\"inl %1, %0\" : \"=a\"(ret) : \"Nd\"(port)); return ret; }\n\
             #endif\n",
        );
        self.output.push_str(ROUNDING_HELPERS);
        for h in collect_c_imports_all(structs, functions, statements) {
            self.output.push_str(&format_c_include(&h));
        }
        self.output.push('\n');

        // Emit typedef struct for every StructDef (with @packed / @align(N)).
        for s in structs {
            let mut struct_attrs = Vec::new();
            if s.is_packed {
                struct_attrs.push("packed".to_string());
            }
            if let Some(align) = s.align {
                struct_attrs.push(format!("aligned({})", align));
            }
            let attr_str = if struct_attrs.is_empty() {
                String::new()
            } else {
                format!(" __attribute__(({}))", struct_attrs.join(", "))
            };
            self.output.push_str(&format!("typedef struct{} {{\n", attr_str));
            if s.fields.is_empty() {
                self.output.push_str("    uint8_t _empty;\n");
            } else {
                for (fname, fty) in &s.fields {
                    self.output.push_str(&format!("    {};\n", freestanding_var_decl(fty, fname)));
                }
            }
            self.output.push_str(&format!("}} {};\n\n", s.name));
        }

        // Emit C tagged union for every EnumDef.
        for e in enums {
            self.output.push_str("typedef enum {\n");
            for (i, (vname, _)) in e.variants.iter().enumerate() {
                let comma = if i + 1 < e.variants.len() { "," } else { "" };
                self.output.push_str(&format!("    {}_{}{}\n", e.name, vname, comma));
            }
            self.output.push_str(&format!("}} {}_Tag;\n\n", e.name));

            self.output.push_str(&format!("typedef struct {{\n    {}_Tag tag;\n    union {{\n", e.name));
            let has_payload = e.variants.iter().any(|(_, fields)| !fields.is_empty());
            if !has_payload {
                self.output.push_str("        uint8_t _unit;\n");
            } else {
                for (vname, fields) in &e.variants {
                    if fields.is_empty() {
                        continue;
                    }
                    let field_decls = fields
                        .iter()
                        .enumerate()
                        .map(|(idx, fty)| format!("{};", freestanding_var_decl(fty, &format!("f{}", idx))))
                        .collect::<Vec<_>>()
                        .join(" ");
                    self.output.push_str(&format!("        struct {{ {} }} {};\n", field_decls, vname));
                }
            }
            self.output.push_str(&format!("    }} data;\n}} {};\n\n", e.name));
        }

        // Emit typedefs for any Slice(T) types referenced in the program.
        let mut seen_slices = HashSet::new();
        let mut slice_elems = Vec::new();
        for s in structs {
            for (_, fty) in &s.fields {
                collect_slices_in_type(fty, &mut seen_slices, &mut slice_elems);
            }
            for m in &s.methods {
                for p in &m.params {
                    collect_slices_in_type(&p.ty, &mut seen_slices, &mut slice_elems);
                }
                if let Some(rt) = &m.return_type {
                    collect_slices_in_type(rt, &mut seen_slices, &mut slice_elems);
                }
                collect_slices_in_stmts(&m.body, &mut seen_slices, &mut slice_elems);
            }
        }
        for e in enums {
            for (_, fields) in &e.variants {
                for fty in fields {
                    collect_slices_in_type(fty, &mut seen_slices, &mut slice_elems);
                }
            }
        }
        for g in globals {
            collect_slices_in_type(&g.ty, &mut seen_slices, &mut slice_elems);
        }
        for func in functions {
            for p in &func.params {
                collect_slices_in_type(&p.ty, &mut seen_slices, &mut slice_elems);
            }
            if let Some(rt) = &func.return_type {
                collect_slices_in_type(rt, &mut seen_slices, &mut slice_elems);
            }
            collect_slices_in_stmts(&func.body, &mut seen_slices, &mut slice_elems);
        }
        collect_slices_in_stmts(statements, &mut seen_slices, &mut slice_elems);
        if !slice_elems.is_empty() {
            for elem in &slice_elems {
                self.output.push_str(&slice_typedef(elem));
            }
            self.output.push('\n');
        }

        let slices_at = self.output.len();

        // Emit module-level `const` / `static` globals
        if !globals.is_empty() {
            self.declared_vars.clear();
            self.local_types = self.global_types.clone();
            let methods = structs.iter().flat_map(|s| &s.methods);
            let asm_words = crate::kernel_rules::asm_words(functions.iter().chain(methods).map(|f| f.body.as_slice()));
            for g in globals {
                // Assembly may write it, so its value must never be assumed.
                let used = if asm_words.contains(&g.name) { "__attribute__((used)) " } else { "" };
                let qual = if g.is_const || !g.is_mut { "static const " } else { "static " };
                let qual = format!("{used}{qual}");
                let decl = freestanding_var_decl(&g.ty, &g.name);
                self.in_static_init = true;
                let init = match (&g.ty, &g.value) {
                    (BlazeType::Array(_, n), Expr::Bytes(b)) if b.len() == *n => {
                        let codes: Vec<String> = b.iter().map(|c| c.to_string()).collect();
                        format!("{{ {} }}", codes.join(", "))
                    }
                    _ => self.transpile_freestanding_expr(&g.value),
                };
                self.in_static_init = false;
                self.output.push_str(&format!("{}{} = {};\n", qual, decl, init));
            }
            self.output.push('\n');
        }

        // Forward declare struct methods and top-level functions
        let mut has_decls = false;
        for s in structs {
            for m in &s.methods {
                let sig = self.freestanding_signature(m, Some(&s.name));
                self.output.push_str(&sig);
                self.output.push_str(";\n");
                has_decls = true;
            }
        }
        for g in globals {
            collect_slices_in_type(&g.ty, &mut seen_slices, &mut slice_elems);
        }
        for func in functions {
            let sig = self.freestanding_signature(func, None);
            self.output.push_str(&sig);
            self.output.push_str(";\n");
            has_decls = true;
        }
        if has_decls {
            self.output.push('\n');
        }

        // Implement struct methods and top-level functions
        for s in structs {
            for m in &s.methods {
                self.emit_freestanding_function(m, Some(&s.name));
            }
        }
        for g in globals {
            collect_slices_in_type(&g.ty, &mut seen_slices, &mut slice_elems);
        }
        for func in functions {
            self.emit_freestanding_function(func, None);
        }

        // Emit `main` only when non-decorator top-level statements exist and no `main` function was defined.
        let known_funcs: HashSet<String> = functions.iter().map(|f| f.name.clone()).collect();
        let top_stmts: Vec<&Statement> = statements
            .iter()
            .filter(|s| !is_freestanding_decorator_desugar(s, &known_funcs))
            .collect();
        if !top_stmts.is_empty() && !functions.iter().any(|f| f.name == "main") {
            self.declared_vars.clear();
            self.local_types.clear();
            for (gname, gty) in &self.global_types {
                self.declared_vars.insert(gname.clone());
                self.local_types.insert(gname.clone(), gty.clone());
            }
            self.output.push_str("int main(void) {\n");
            self.indent_level += 1;
            let owned_top: Vec<Statement> = top_stmts.iter().map(|s| (*s).clone()).collect();
            self.hoist_freestanding_declarations(&owned_top);
            for stmt in &top_stmts {
                self.transpile_freestanding_statement(stmt);
            }
            self.output.push_str("    return 0;\n");
            self.indent_level -= 1;
            self.output.push_str("}\n");
        }

        // Slices made on the spot (`b"..."`, `p[0:n]`) still need their type.
        let mut missing = Vec::new();
        for ty in std::mem::take(&mut self.extra_slices) {
            collect_slices_in_type(&ty, &mut seen_slices, &mut missing);
        }
        let typedefs: String = missing.iter().map(slice_typedef).collect();
        self.output.insert_str(slices_at, &typedefs);
        // Only when used, so a kernel without fractions has none in its C at all.
        if self.output.contains("blaze_floor(") {
            self.output.insert_str(slices_at, FLOOR_HELPER);
        }

        self.output.clone()
    }

    fn emit_freestanding_function(&mut self, func: &FunctionDef, owner: Option<&str>) {
        let own = crate::kernel_rules::own_names(&func.body);
        self.declared_vars.clear();
        self.local_types.clear();
        for (gname, gty) in &self.global_types {
            if own.contains(gname) {
                continue;
            }
            self.declared_vars.insert(gname.clone());
            self.local_types.insert(gname.clone(), gty.clone());
        }
        for (idx, p) in func.params.iter().enumerate() {
            let ty = effective_param_type(idx, p, owner);
            self.declared_vars.insert(p.name.clone());
            self.local_types.insert(p.name.clone(), ty);
        }
        let sig = self.freestanding_signature(func, owner);
        self.output.push_str(&sig);
        self.output.push_str(" {\n");
        self.indent_level += 1;
        self.hoist_freestanding_declarations(&func.body);
        for stmt in &func.body {
            self.transpile_freestanding_statement(stmt);
        }
        let is_void = matches!(func.return_type, None | Some(BlazeType::Nil)) || is_naked(func);
        if !is_void && !matches!(func.body.last().map(|s| &s.node), Some(StatementNode::Return(_))) {
            let ret_ty = func.return_type.as_ref().unwrap();
            self.output.push_str(&format!(
                "{}return {};\n",
                self.indent(),
                freestanding_zero_init(ret_ty)
            ));
        }
        self.indent_level -= 1;
        self.output.push_str("}\n\n");
    }

    fn infer_fs(&self, expr: &Expr) -> BlazeType {
        let env = FsTypeEnv {
            structs: &self.struct_fields,
            methods: &self.struct_methods,
            enums: &self.known_enums,
            func_returns: &self.func_returns,
        };
        infer_fs_type(expr, &self.local_types, &env)
    }

    fn freestanding_signature(&self, func: &FunctionDef, owner: Option<&str>) -> String {
        let mut attrs = Vec::new();
        let mut is_extern = false;
        let mut sym_name = match owner {
            Some(sname) => format!("{}_{}", sname, func.name),
            None => func.name.clone(),
        };

        for dec in &func.decorators {
            match dec {
                Expr::Variable(name) if name == "naked" => {
                    attrs.push("__attribute__((naked, noinline, used))".to_string());
                }
                Expr::Variable(name) if name == "interrupt" => {
                    attrs.push("__attribute__((interrupt))".to_string());
                }
                Expr::Call { callee, arguments, .. } => {
                    if let Expr::Variable(name) = &**callee {
                        if let Some(Expr::String(s)) = arguments.first() {
                            if name == "section" {
                                attrs.push(format!("__attribute__((section({})))", c_string_literal(s)));
                            } else if name == "export" {
                                is_extern = true;
                                sym_name = s.clone();
                            } else if name == "wasm_export" {
                                attrs.push(format!(
                                    "#ifdef __wasm__\n__attribute__((export_name({})))\n#endif\n",
                                    c_string_literal(s)
                                ));
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        let ret = func
            .return_type
            .as_ref()
            .map_or_else(|| "void".to_string(), freestanding_c_type);
        let params = if func.params.is_empty() {
            "void".to_string()
        } else {
            func.params
                .iter()
                .enumerate()
                .map(|(idx, p)| {
                    let ty = effective_param_type(idx, p, owner);
                    freestanding_var_decl(&ty, &p.name)
                })
                .collect::<Vec<_>>()
                .join(", ")
        };

        let mut prefix = String::new();
        if is_extern {
            prefix.push_str("extern ");
        }
        if !attrs.is_empty() {
            prefix.push_str(&attrs.join(" "));
            prefix.push(' ');
        }
        format!("{}{} {}({})", prefix, ret, sym_name, params)
    }

    fn hoist_freestanding_declarations(&mut self, body: &[Statement]) {
        let mut order = Vec::new();
        let mut types = self.local_types.clone();
        let env = FsTypeEnv {
            structs: &self.struct_fields,
            methods: &self.struct_methods,
            enums: &self.known_enums,
            func_returns: &self.func_returns,
        };
        freestanding_bound_names(body, &mut types, &mut order, &env);
        for name in order {
            if self.declared_vars.insert(name.clone()) {
                let ty = types.get(&name).cloned().unwrap_or(BlazeType::I64);
                self.extra_slices.push(ty.clone());
                self.local_types.insert(name.clone(), ty.clone());
                let decl = freestanding_var_decl(&ty, &name);
                let init = freestanding_zero_init(&ty);
                self.output
                    .push_str(&format!("{}{} = {};\n", self.indent(), decl, init));
            }
        }
    }

    /// Declare every name the body binds, at the top of the current C function.
    /// Parameters are already in scope, so they are skipped. Afterwards every
    /// assignment is a plain store — see [`bound_names`] for why.
    fn hoist_declarations(&mut self, body: &[Statement]) {
        let mut names = Vec::new();
        bound_names(body, &mut names);
        for name in names {
            if self.declared_vars.insert(name.clone()) {
                self.output
                    .push_str(&format!("{}Value var_{} = val_nil();\n", self.indent(), name));
                if !self.in_async_fn {
                    self.local_owned_vars.push(name);
                }
            }
        }
    }

    fn transpile_statement(&mut self, stmt: &Statement) {
        match &stmt.node {
            StatementNode::Assignment { names, values, .. } => {
                if names.len() == 1 && values.len() == 1 {
                    let name = &names[0];
                    let v_expr = self.emit_awaits_for_expr(&values[0]);
                    self.emit_with_temp_scope(|this| {
                        let value_code = this.transpile_owned_expr(&v_expr);
                        let seq = this.temp_counter;
                        this.temp_counter += 1;
                        let rhs_tmp = format!("rhs_{}", seq);
                        let vref = this.var_ref(name);
                        this.output.push_str(&format!("{}Value {} = {};\n", this.indent(), rhs_tmp, value_code));
                        this.output.push_str(&format!("{}blaze_release({});\n", this.indent(), vref));
                        this.output.push_str(&format!("{}{} = {};\n", this.indent(), vref, rhs_tmp));
                    });
                } else if values.len() == 1 && names.len() > 1 {
                    let v_expr = self.emit_awaits_for_expr(&values[0]);
                    self.emit_with_temp_scope(|this| {
                        let seq_code = this.transpile_owned_expr(&v_expr);
                        let seq = this.temp_counter;
                        this.temp_counter += 1;
                        let unp = format!("unp_{}", seq);
                        this.output.push_str(&format!("{}Value {} = {};\n", this.indent(), unp, seq_code));
                        for (i, name) in names.iter().enumerate() {
                            let vref = this.var_ref(name);
                            this.output.push_str(&format!("{}blaze_release({});\n", this.indent(), vref));
                            this.output.push_str(&format!(
                                "{}{} = val_iter_get({}, {});\n",
                                this.indent(),
                                vref,
                                unp,
                                i
                            ));
                        }
                        this.output.push_str(&format!("{}blaze_release({});\n", this.indent(), unp));
                    });
                } else {
                    // Stage every value in a temporary first, so `a, b = b, a` swaps.
                    let base = self.temp_counter;
                    self.temp_counter += names.len();
                    let lowered: Vec<Expr> =
                        values.iter().map(|v| self.emit_awaits_for_expr(v)).collect();
                    self.emit_with_temp_scope(|this| {
                        for (i, value) in lowered.iter().enumerate() {
                            let value_code = this.transpile_owned_expr(value);
                            this.output.push_str(&format!("{}Value tmp_{} = {};\n", this.indent(), base + i, value_code));
                        }
                        for (i, name) in names.iter().enumerate() {
                            let vref = this.var_ref(name);
                            this.output.push_str(&format!("{}blaze_release({});\n", this.indent(), vref));
                            this.output.push_str(&format!("{}{} = tmp_{};\n", this.indent(), vref, base + i));
                        }
                    });
                }
            }
            StatementNode::ExprStatement(expr) => {
                if is_c_import_expr(expr).is_some() || is_link_expr(expr).is_some() {
                    return;
                }
                let lowered = self.emit_awaits_for_expr(expr);
                self.emit_with_temp_scope(|this| {
                    if expr_may_alloc_heap(&lowered) && !matches!(lowered, Expr::Variable(_)) {
                        let seq = this.temp_counter;
                        this.temp_counter += 1;
                        let expr_code = this.transpile_owned_expr(&lowered);
                        this.output.push_str(&format!("{}Value _disc_{} = {};\n", this.indent(), seq, expr_code));
                        this.output.push_str(&format!("{}blaze_release(_disc_{});\n", this.indent(), seq));
                    } else {
                        let expr_code = this.transpile_expr(&lowered);
                        this.output.push_str(&format!("{}{};\n", this.indent(), expr_code));
                    }
                });
            }
            StatementNode::SetIndex { target, index, value } => {
                let lt = self.emit_awaits_for_expr(target);
                let li = self.emit_awaits_for_expr(index);
                let lv = self.emit_awaits_for_expr(value);
                self.emit_with_temp_scope(|this| {
                    let t = this.transpile_subexpr_temp(&lt);
                    let idx = this.transpile_subexpr_temp(&li);
                    let v = this.transpile_subexpr_temp(&lv);
                    this.output.push_str(&format!("{}val_setindex({}, {}, {});\n", this.indent(), t, idx, v));
                });
            }
            StatementNode::SetProperty { obj, property, value } => {
                let lo = self.emit_awaits_for_expr(obj);
                let lv = self.emit_awaits_for_expr(value);
                self.emit_with_temp_scope(|this| {
                    let o = this.transpile_subexpr_temp(&lo);
                    let v = this.transpile_subexpr_temp(&lv);
                    this.output.push_str(&format!(
                        "{}val_setprop({}, {}, {});\n",
                        this.indent(),
                        o,
                        c_string_literal(property),
                        v
                    ));
                });
            }
            StatementNode::CompoundAssign { target, operator, value } => {
                let lrhs = self.emit_awaits_for_expr(value);
                let op_fn = match operator {
                    Operator::Add => "val_add",
                    Operator::Sub => "val_sub",
                    Operator::Mul => "val_mul",
                    Operator::Div => "val_div",
                    Operator::FloorDiv => "val_floordiv",
                    Operator::Mod => "val_mod",
                    Operator::Pow => "val_pow",
                    Operator::BitAnd => "val_bitand",
                    Operator::BitOr => "val_bitor",
                    Operator::BitXor => "val_bitxor",
                    Operator::Shl => "val_shl",
                    Operator::Shr => "val_shr",
                    _ => "val_add",
                };
                match target {
                    Expr::Variable(name) => {
                        self.emit_with_temp_scope(|this| {
                            let rhs = this.transpile_subexpr_temp(&lrhs);
                            let seq = this.temp_counter;
                            this.temp_counter += 1;
                            let tmp = format!("ca_{}", seq);
                            let vref = this.var_ref(name);
                            this.output.push_str(&format!(
                                "{}Value {} = {}({}, {});\n",
                                this.indent(),
                                tmp,
                                op_fn,
                                vref,
                                rhs
                            ));
                            this.output.push_str(&format!("{}blaze_release({});\n", this.indent(), vref));
                            this.output.push_str(&format!("{}{} = {};\n", this.indent(), vref, tmp));
                        });
                    }
                    Expr::PropertyAccess { obj, property } => {
                        self.emit_with_temp_scope(|this| {
                            let rhs = this.transpile_subexpr_temp(&lrhs);
                            let seq = this.temp_counter;
                            this.temp_counter += 1;
                            let obj_tmp = format!("obj_{}", seq);
                            let cur_tmp = format!("cur_{}", seq);
                            let next_tmp = format!("next_{}", seq);
                            let o = this.transpile_subexpr_temp(obj);
                            this.output.push_str(&format!("{}Value {} = {};\n", this.indent(), obj_tmp, o));
                            this.output.push_str(&format!(
                                "{}Value {} = val_getprop({}, {});\n",
                                this.indent(),
                                cur_tmp,
                                obj_tmp,
                                c_string_literal(property)
                            ));
                            this.output.push_str(&format!(
                                "{}Value {} = {}({}, {});\n",
                                this.indent(),
                                next_tmp,
                                op_fn,
                                cur_tmp,
                                rhs
                            ));
                            this.output.push_str(&format!(
                                "{}val_setprop({}, {}, {});\n",
                                this.indent(),
                                obj_tmp,
                                c_string_literal(property),
                                next_tmp
                            ));
                            this.output.push_str(&format!("{}blaze_release({});\n", this.indent(), cur_tmp));
                            this.output.push_str(&format!("{}blaze_release({});\n", this.indent(), next_tmp));
                        });
                    }
                    // `d[k] += 1`: container, index, current value, then the
                    // right-hand side, as Python evaluates them. This arm was
                    // missing and the statement compiled to nothing.
                    Expr::Index { array, index } => {
                        self.emit_with_temp_scope(|this| {
                            let seq = this.temp_counter;
                            this.temp_counter += 1;
                            let obj_tmp = format!("obj_{}", seq);
                            let idx_tmp = format!("idx_{}", seq);
                            let cur_tmp = format!("cur_{}", seq);
                            let next_tmp = format!("next_{}", seq);
                            let o = this.transpile_subexpr_temp(array);
                            this.output.push_str(&format!("{}Value {} = {};\n", this.indent(), obj_tmp, o));
                            let i = this.transpile_subexpr_temp(index);
                            this.output.push_str(&format!("{}Value {} = {};\n", this.indent(), idx_tmp, i));
                            this.output.push_str(&format!(
                                "{}Value {} = val_index({}, {});\n",
                                this.indent(),
                                cur_tmp,
                                obj_tmp,
                                idx_tmp
                            ));
                            let rhs = this.transpile_subexpr_temp(&lrhs);
                            this.output.push_str(&format!(
                                "{}Value {} = {}({}, {});\n",
                                this.indent(),
                                next_tmp,
                                op_fn,
                                cur_tmp,
                                rhs
                            ));
                            this.output.push_str(&format!(
                                "{}val_setindex({}, {}, {});\n",
                                this.indent(),
                                obj_tmp,
                                idx_tmp,
                                next_tmp
                            ));
                            this.output.push_str(&format!("{}blaze_release({});\n", this.indent(), cur_tmp));
                            this.output.push_str(&format!("{}blaze_release({});\n", this.indent(), next_tmp));
                        });
                    }
                    // `unsupported_constructs` refuses every other target.
                    _ => unreachable!("compound assignment target not refused up front"),
                }
            }
            StatementNode::IfBlock { condition, body, else_body } => {
                let lc = self.emit_awaits_for_expr(condition);
                let cseq = self.temp_counter;
                self.temp_counter += 1;
                self.emit_with_temp_scope(|this| {
                    let cond_code = this.transpile_subexpr_temp(&lc);
                    this.output.push_str(&format!("{}int _if_{} = val_truthy({});\n", this.indent(), cseq, cond_code));
                });
                self.output.push_str(&format!("{}if (_if_{}) {{\n", self.indent(), cseq));
                self.indent_level += 1;
                for sub_stmt in body {
                    self.transpile_statement(sub_stmt);
                }
                self.indent_level -= 1;
                self.output.push_str(&format!("{}}}", self.indent()));
                if let Some(else_stmt) = else_body {
                    self.output.push_str(" else {\n");
                    self.indent_level += 1;
                    for sub_stmt in else_stmt {
                        self.transpile_statement(sub_stmt);
                    }
                    self.indent_level -= 1;
                    self.output.push_str(&format!("{}}}\n", self.indent()));
                } else {
                    self.output.push('\n');
                }
            }
            StatementNode::WhileBlock { condition, body } => {
                self.output.push_str(&format!("{}while (1) {{\n", self.indent()));
                self.indent_level += 1;
                let lc = self.emit_awaits_for_expr(condition);
                let cseq = self.temp_counter;
                self.temp_counter += 1;
                self.emit_with_temp_scope(|this| {
                    let cond_code = this.transpile_subexpr_temp(&lc);
                    this.output.push_str(&format!("{}int _wc_{} = val_truthy({});\n", this.indent(), cseq, cond_code));
                });
                self.output.push_str(&format!("{}if (!_wc_{}) break;\n", self.indent(), cseq));
                for sub_stmt in body {
                    self.transpile_statement(sub_stmt);
                }
                self.indent_level -= 1;
                self.output.push_str(&format!("{}}}\n", self.indent()));
            }
            StatementNode::ForBlock { loop_variable, iterable, body } => {
                let lit = self.emit_awaits_for_expr(iterable);
                let seq = self.temp_counter;
                self.temp_counter += 1;
                let vref = self.var_ref(loop_variable);
                if let Some((a0, a1_opt, a2_opt)) = parse_range_call(&lit) {
                    let (start_expr, stop_expr) = match a1_opt {
                        Some(b) => (Some(a0), b),
                        None => (None, a0),
                    };
                    let rstart_var = format!("rstart_{}", seq);
                    let rstop_var = format!("rstop_{}", seq);
                    let rstep_var = format!("rstep_{}", seq);
                    let ri_var = format!("ri_{}", seq);
                    if self.in_async_fn {
                        self.coro_i64_fields.push(rstart_var.clone());
                        self.coro_i64_fields.push(rstop_var.clone());
                        self.coro_i64_fields.push(rstep_var.clone());
                        self.coro_i64_fields.push(ri_var.clone());
                        self.emit_with_temp_scope(|this| {
                            let sc = start_expr.map_or_else(|| "0LL".to_string(), |e| hosted_to_i64(&this.transpile_subexpr_temp(e)));
                            let ec = hosted_to_i64(&this.transpile_subexpr_temp(stop_expr));
                            let stc = a2_opt.map_or_else(|| "1LL".to_string(), |e| hosted_to_i64(&this.transpile_subexpr_temp(e)));
                            this.output.push_str(&format!(
                                "{}f->{} = {}; f->{} = {}; f->{} = {};\n",
                                this.indent(), rstart_var, sc, rstop_var, ec, rstep_var, stc
                            ));
                        });
                        self.output.push_str(&format!(
                            "{}if (f->{} == 0) blaze_fail(\"ValueError: range() arg 3 must not be zero\");\n",
                            self.indent(), rstep_var
                        ));
                        self.output.push_str(&format!(
                            "{}for (f->{} = f->{}; (f->{} > 0 ? f->{} < f->{} : f->{} > f->{}); f->{} += f->{}) {{\n",
                            self.indent(), ri_var, rstart_var, rstep_var, ri_var, rstop_var, ri_var, rstop_var, ri_var, rstep_var
                        ));
                        self.indent_level += 1;
                        self.output.push_str(&format!("{}blaze_release({});\n", self.indent(), vref));
                        self.output.push_str(&format!("{}{} = val_int(f->{});\n", self.indent(), vref, ri_var));
                    } else {
                        self.emit_with_temp_scope(|this| {
                            let sc = start_expr.map_or_else(|| "0LL".to_string(), |e| hosted_to_i64(&this.transpile_subexpr_temp(e)));
                            let ec = hosted_to_i64(&this.transpile_subexpr_temp(stop_expr));
                            let stc = a2_opt.map_or_else(|| "1LL".to_string(), |e| hosted_to_i64(&this.transpile_subexpr_temp(e)));
                            this.output.push_str(&format!(
                                "{}long long {} = {}; long long {} = {}; long long {} = {};\n",
                                this.indent(), rstart_var, sc, rstop_var, ec, rstep_var, stc
                            ));
                        });
                        self.output.push_str(&format!(
                            "{}if ({} == 0) blaze_fail(\"ValueError: range() arg 3 must not be zero\");\n",
                            self.indent(), rstep_var
                        ));
                        self.output.push_str(&format!(
                            "{}for (long long {} = {}; ({} > 0 ? {} < {} : {} > {}); {} += {}) {{\n",
                            self.indent(), ri_var, rstart_var, rstep_var, ri_var, rstop_var, ri_var, rstop_var, ri_var, rstep_var
                        ));
                        self.indent_level += 1;
                        self.output.push_str(&format!("{}blaze_release({});\n", self.indent(), vref));
                        self.output.push_str(&format!("{}{} = val_int({});\n", self.indent(), vref, ri_var));
                    }
                    for sub_stmt in body {
                        self.transpile_statement(sub_stmt);
                    }
                    self.indent_level -= 1;
                    self.output.push_str(&format!("{}}}\n", self.indent()));
                    return;
                }
                let iter_var = format!("iter_{}", seq);
                let idx_var = format!("idx_{}", seq);
                let len_var = format!("len_{}", seq);
                if self.in_async_fn {
                    self.coro_value_fields.push(iter_var.clone());
                    self.coro_int_fields.push(idx_var.clone());
                    self.coro_int_fields.push(len_var.clone());
                    self.emit_with_temp_scope(|this| {
                        let iter_code = this.transpile_owned_expr(&lit);
                        this.output.push_str(&format!("{}blaze_release(f->{}); f->{} = {};\n", this.indent(), iter_var, iter_var, iter_code));
                    });
                    self.output.push_str(&format!("{}f->{} = val_iter_len(f->{});\n", self.indent(), len_var, iter_var));
                    self.output.push_str(&format!(
                        "{}for (f->{} = 0; f->{} < f->{}; f->{}++) {{\n",
                        self.indent(), idx_var, idx_var, len_var, idx_var
                    ));
                    self.indent_level += 1;
                    self.output.push_str(&format!("{}blaze_release({});\n", self.indent(), vref));
                    self.output.push_str(&format!("{}{} = val_iter_get(f->{}, f->{});\n", self.indent(), vref, iter_var, idx_var));
                    for sub_stmt in body {
                        self.transpile_statement(sub_stmt);
                    }
                    self.indent_level -= 1;
                    self.output.push_str(&format!("{}}}\n", self.indent()));
                    self.output.push_str(&format!("{}blaze_release(f->{}); f->{} = val_nil();\n", self.indent(), iter_var, iter_var));
                } else {
                    let loop_tm = format!("_ltm_{}", seq);
                    let iter_owned = format!("_io_{}", seq);
                    self.output.push_str(&format!("{}int {} = blaze_tmp_mark();\n", self.indent(), loop_tm));
                    self.emit_with_temp_scope(|this| {
                        let iter_code = this.transpile_owned_expr(&lit);
                        this.output.push_str(&format!("{}Value {} = {};\n", this.indent(), iter_owned, iter_code));
                    });
                    self.output.push_str(&format!("{}Value {} = blaze_tmp({});\n", self.indent(), iter_var, iter_owned));
                    self.output.push_str(&format!("{}int {} = val_iter_len({});\n", self.indent(), len_var, iter_var));
                    self.output.push_str(&format!("{}for (int {} = 0; {} < {}; {}++) {{\n", self.indent(), idx_var, idx_var, len_var, idx_var));
                    self.indent_level += 1;
                    self.output.push_str(&format!("{}blaze_release({});\n", self.indent(), vref));
                    self.output.push_str(&format!("{}{} = val_iter_get({}, {});\n", self.indent(), vref, iter_var, idx_var));
                    for sub_stmt in body {
                        self.transpile_statement(sub_stmt);
                    }
                    self.indent_level -= 1;
                    self.output.push_str(&format!("{}}}\n", self.indent()));
                    self.output.push_str(&format!("{}blaze_tmp_drain({});\n", self.indent(), loop_tm));
                }
            }
            StatementNode::Return(expr) => {
                let lowered = expr.as_ref().map(|e| self.emit_awaits_for_expr(e));
                if self.in_async_fn {
                    self.emit_with_temp_scope(|this| {
                        let expr_code = match lowered.as_ref() {
                            Some(e) => this.transpile_owned_expr(e),
                            None => "val_nil()".to_string(),
                        };
                        this.output.push_str(&format!("{}blaze_release(f->base.result);\n", this.indent()));
                        this.output.push_str(&format!("{}f->base.result = {};\n", this.indent(), expr_code));
                    });
                    self.emit_async_return_jump();
                } else {
                    let seq = self.temp_counter;
                    self.temp_counter += 1;
                    self.emit_with_temp_scope(|this| {
                        let expr_code = match lowered.as_ref() {
                            Some(e) => this.transpile_owned_expr(e),
                            None => "val_nil()".to_string(),
                        };
                        this.output.push_str(&format!("{}Value ret_{} = {};\n", this.indent(), seq, expr_code));
                    });
                    for lv in &self.local_owned_vars.clone() {
                        self.output.push_str(&format!("{}blaze_release(var_{});\n", self.indent(), lv));
                    }
                    for &(fseq, in_try) in self.try_frames.iter().rev() {
                        if in_try {
                            self.output.push_str(&format!("{}blaze_tmp_drain(exc_frame_{}.tmp_mark);\n", self.indent(), fseq));
                            self.output.push_str(&format!("{}blaze_exc_top = exc_frame_{}.prev;\n", self.indent(), fseq));
                        }
                    }
                    self.output.push_str(&format!("{}return ret_{};\n", self.indent(), seq));
                }
            }
            StatementNode::Throw(opt) => {
                let lowered = opt.as_ref().map(|e| self.emit_awaits_for_expr(e));
                self.emit_with_temp_scope(|this| {
                    let seq = this.temp_counter;
                    this.temp_counter += 1;
                    let err_code = match lowered.as_ref() {
                        Some(e) => this.transpile_owned_expr(e),
                        None => {
                            if this.in_async_fn {
                                "blaze_retain(f->base.exc_val)".to_string()
                            } else {
                                "blaze_retain(blaze_exc_value)".to_string()
                            }
                        }
                    };
                    this.output.push_str(&format!("{}Value _thr_{} = {};\n", this.indent(), seq, err_code));
                    if !this.in_async_fn && !this.try_frames.iter().any(|&(_, in_try)| in_try) {
                        for lv in &this.local_owned_vars.clone() {
                            this.output.push_str(&format!("{}blaze_release(var_{});\n", this.indent(), lv));
                        }
                    }
                    // `blaze_throw` drains frame temps on catch; releasing `_thr` isn't needed on throw
                    this.output.push_str(&format!("{}blaze_throw(_thr_{});\n", this.indent(), seq));
                });
            }
            StatementNode::Assert(cond, msg) => {
                let lc = self.emit_awaits_for_expr(cond);
                let lm = msg.as_ref().map(|e| self.emit_awaits_for_expr(e));
                self.emit_with_temp_scope(|this| {
                    let c = this.transpile_subexpr_temp(&lc);
                    let m = lm
                        .as_ref()
                        .map(|e| this.transpile_subexpr_temp(e))
                        .unwrap_or_else(|| "blaze_tmp(val_str(\"AssertionError\"))".to_string());
                    this.output.push_str(&format!(
                        "{}if (!val_truthy({})) blaze_throw(blaze_retain({}));\n",
                        this.indent(),
                        c,
                        m
                    ));
                });
            }
            StatementNode::TryCatch {
                try_body,
                catches,
                finally_body,
            } => {
                    if self.in_async_fn {
                    let seq = self.temp_counter;
                    self.temp_counter += 1;
                    let catch_state = self.coro_next_state;
                    self.coro_next_state += 1;
                    if finally_body.is_some() {
                        let unc = format!("exc_uncaught_{}", seq);
                        let pend = format!("exc_pending_{}", seq);
                        let rpend = format!("ret_pending_{}", seq);
                        self.coro_value_fields.push(unc.clone());
                        self.coro_int_fields.push(pend.clone());
                        self.coro_int_fields.push(rpend.clone());
                        self.shadow_vars.insert(unc);
                        self.shadow_vars.insert(pend);
                        self.shadow_vars.insert(rpend);
                        self.output.push_str(&format!(
                            "{}f->exc_pending_{} = 0; f->ret_pending_{} = 0; f->exc_uncaught_{} = val_nil();\n",
                            self.indent(), seq, seq, seq
                        ));
                    }
                    self.output.push_str(&format!(
                        "{}f->base.catch_states[f->base.catch_top++] = {};\n",
                        self.indent(), catch_state
                    ));
                    let has_fin = finally_body.is_some();
                    self.async_try_frames.push((seq, true, has_fin));
                    for s in try_body {
                        self.transpile_statement(s);
                    }
                    if let Some(top) = self.async_try_frames.last_mut() {
                        top.1 = false;
                    }
                    self.output.push_str(&format!("{}f->base.catch_top--;\n", self.indent()));
                    self.output.push_str(&format!("{}goto _try_end_{};\n", self.indent(), seq));
                    self.output.push_str(&format!("{}case {}:\n", self.indent(), catch_state));
                    self.output.push_str(&format!("{}if (0) {{}} else {{\n", self.indent()));
                    self.indent_level += 1;
                    let mut has_catch_all = false;
                    for (ci, c) in catches.iter().enumerate() {
                        let prefix = if ci == 0 { "if" } else { "else if" };
                        let cond = if c.types.is_empty() {
                            has_catch_all = true;
                            "1".to_string()
                        } else {
                            let args = c.types.iter().map(|t| c_string_literal(t)).collect::<Vec<_>>().join(", ");
                            format!("blaze_exc_matches(f->base.exc_val, {}, {})", c.types.len(), args)
                        };
                        self.output.push_str(&format!("{}{} ({}) {{\n", self.indent(), prefix, cond));
                        self.indent_level += 1;
                        let cname_ref = self.var_ref(&c.name);
                        self.output.push_str(&format!("{}blaze_release({});\n", self.indent(), cname_ref));
                        self.output.push_str(&format!("{}{} = blaze_retain(f->base.exc_val);\n", self.indent(), cname_ref));
                        for cs in &c.body {
                            self.transpile_statement(cs);
                        }
                        self.indent_level -= 1;
                        self.output.push_str(&format!("{}}}\n", self.indent()));
                    }
                    if !has_catch_all {
                        let pref = if catches.is_empty() { "" } else { "else " };
                        if has_fin {
                            self.output.push_str(&format!("{}{} {{ f->exc_uncaught_{} = blaze_retain(f->base.exc_val); f->exc_pending_{} = 1; }}\n", self.indent(), pref, seq, seq));
                        } else {
                            self.output.push_str(&format!("{}{}blaze_throw(blaze_retain(f->base.exc_val));\n", self.indent(), pref));
                        }
                    }
                    self.indent_level -= 1;
                    self.output.push_str(&format!("{}}}\n", self.indent()));
                    self.output.push_str(&format!("{}_try_end_{}:;\n", self.indent(), seq));
                    self.async_try_frames.pop();
                    if let Some(fb) = finally_body {
                        for fs in fb {
                            self.transpile_statement(fs);
                        }
                        self.output.push_str(&format!("{}if (f->exc_pending_{}) blaze_throw(f->exc_uncaught_{});\n", self.indent(), seq, seq));
                        self.output.push_str(&format!("{}if (f->ret_pending_{}) {{\n", self.indent(), seq));
                        self.indent_level += 1;
                        self.output.push_str(&format!("{}f->ret_pending_{} = 0;\n", self.indent(), seq));
                        self.emit_async_return_jump();
                        self.indent_level -= 1;
                        self.output.push_str(&format!("{}}}\n", self.indent()));
                    }
                    return;
                }
                let seq = self.temp_counter;
                self.temp_counter += 1;
                self.output.push_str(&format!(
                    "{}BlazeExcFrame exc_frame_{}; exc_frame_{}.prev = blaze_exc_top; exc_frame_{}.tmp_mark = blaze_tmp_mark(); exc_frame_{}.is_cleanup = 0; exc_frame_{}.cleanup_vars = NULL; exc_frame_{}.n_cleanup_vars = 0; blaze_exc_top = &exc_frame_{};\n",
                    self.indent(), seq, seq, seq, seq, seq, seq, seq
                ));
                self.output.push_str(&format!(
                    "{}int exc_caught_{} = 1; Value exc_uncaught_{} = val_nil();\n",
                    self.indent(), seq, seq
                ));
                self.output.push_str(&format!("{}if (setjmp(exc_frame_{}.env) == 0) {{\n", self.indent(), seq));
                self.indent_level += 1;
                self.try_frames.push((seq, true));
                for s in try_body {
                    self.transpile_statement(s);
                }
                self.try_frames.pop();
                self.output.push_str(&format!("{}blaze_exc_top = exc_frame_{}.prev;\n", self.indent(), seq));
                self.indent_level -= 1;
                self.output.push_str(&format!("{}}} else {{\n", self.indent()));
                self.indent_level += 1;
                self.output.push_str(&format!("{}Value thrown_{} = blaze_retain(blaze_exc_value);\n", self.indent(), seq));
                self.output.push_str(&format!("{}exc_caught_{} = 0;\n", self.indent(), seq));
                for (ci, c) in catches.iter().enumerate() {
                    let prefix = if ci == 0 { "if" } else { "else if" };
                    let cond = if c.types.is_empty() {
                        "1".to_string()
                    } else {
                        let args = c.types.iter().map(|t| c_string_literal(t)).collect::<Vec<_>>().join(", ");
                        format!("blaze_exc_matches(thrown_{}, {}, {})", seq, c.types.len(), args)
                    };
                    self.output.push_str(&format!("{}{} ({}) {{\n", self.indent(), prefix, cond));
                    self.indent_level += 1;
                    self.output.push_str(&format!("{}exc_caught_{} = 1;\n", self.indent(), seq));
                    self.output.push_str(&format!("{}blaze_release(var_{});\n", self.indent(), c.name));
                    self.output.push_str(&format!("{}var_{} = blaze_retain(thrown_{});\n", self.indent(), c.name, seq));
                    for cs in &c.body {
                        self.transpile_statement(cs);
                    }
                    self.indent_level -= 1;
                    self.output.push_str(&format!("{}}}\n", self.indent()));
                }
                self.output.push_str(&format!(
                    "{}if (!exc_caught_{}) exc_uncaught_{} = blaze_retain(thrown_{});\n",
                    self.indent(), seq, seq, seq
                ));
                self.output.push_str(&format!("{}blaze_release(thrown_{});\n", self.indent(), seq));
                self.indent_level -= 1;
                self.output.push_str(&format!("{}}}\n", self.indent()));
                if let Some(fb) = finally_body {
                    for fs in fb {
                        self.transpile_statement(fs);
                    }
                }
                self.output.push_str(&format!(
                    "{}if (!exc_caught_{}) blaze_throw(exc_uncaught_{});\n",
                    self.indent(), seq, seq
                ));
            }
            StatementNode::Break => {
                self.output.push_str(&format!("{}break;\n", self.indent()));
            }
            StatementNode::Continue => {
                self.output.push_str(&format!("{}continue;\n", self.indent()));
            }
            StatementNode::Import { module: m, .. } => {
                if self.hosted_modules.contains(m) {
                    self.output.push_str(&format!(
                        "{}if (var_{}.type != VAL_OBJECT) {{ blaze_release(var_{}); var_{} = val_object(\"__mod_{}\"); }}\n",
                        self.indent(),
                        m,
                        m,
                        m,
                        m
                    ));
                }
            }
            StatementNode::ImportFrom { module, names, .. } => {
                for n in names {
                    self.imported_fns.insert(n.clone(), module.clone());
                }
            }
            StatementNode::Unsafe { body } => {
                let prev = self.in_unsafe;
                self.in_unsafe = true;
                for sub_stmt in body {
                    self.transpile_statement(sub_stmt);
                }
                self.in_unsafe = prev;
            }
            _ => {}
        }
    }

    fn transpile_freestanding_statement(&mut self, stmt: &Statement) {
        match &stmt.node {
            StatementNode::Assignment { names, values, .. } => {
                if names.len() == 1 {
                    let name = &names[0];
                    let target_ty = self.local_types.get(name).cloned();
                    match target_ty {
                        Some(BlazeType::Array(_, len)) => {
                            if let Expr::List(items) = &values[0] {
                                for (i, item) in items.iter().enumerate() {
                                    let ic = self.transpile_freestanding_expr(item);
                                    self.output.push_str(&format!(
                                        "{}{}[{}] = {};\n",
                                        self.indent(),
                                        name,
                                        i,
                                        ic
                                    ));
                                }
                            } else if let Some((items, count)) = crate::kernel_rules::repeated_list(&values[0]) {
                                let seq = self.temp_counter;
                                self.temp_counter += 1;
                                for (i, item) in items.iter().enumerate() {
                                    let ic = self.transpile_freestanding_expr(item);
                                    self.output.push_str(&format!(
                                        "{}for (size_t _rk_{seq} = 0; _rk_{seq} < {count}; _rk_{seq}++) {{ {name}[_rk_{seq} * {} + {i}] = {ic}; }}
",
                                        self.indent(),
                                        items.len(),
                                    ));
                                }
                            } else {
                                let rhs = self.transpile_freestanding_expr(&values[0]);
                                let seq = self.temp_counter;
                                self.temp_counter += 1;
                                let idx = format!("cp_{}", seq);
                                self.output.push_str(&format!(
                                    "{}for (size_t {} = 0; {} < {}; {}++) {{ {}[{}] = ({})[{}]; }}\n",
                                    self.indent(),
                                    idx,
                                    idx,
                                    len,
                                    idx,
                                    name,
                                    idx,
                                    rhs,
                                    idx
                                ));
                            }
                        }
                        Some(BlazeType::Slice(ref inner)) => {
                            let sname = slice_typedef_name(inner);
                            let elem_c = freestanding_c_type(inner);
                            if self.in_unboxed_hosted {
                                if let Expr::Comprehension {
                                    kind: CompKind::List,
                                    element,
                                    variable,
                                    iterable,
                                    condition: None,
                                    ..
                                } = &values[0]
                                {
                                    if let Some((a0, a1_opt, a2_opt)) = parse_range_call(iterable) {
                                        let (start_expr, stop_expr) = match a1_opt {
                                            Some(b) => (Some(a0), b),
                                            None => (None, a0),
                                        };
                                        let seq = self.temp_counter;
                                        self.temp_counter += 1;
                                        let sc = start_expr.map_or_else(|| "0LL".to_string(), |e| self.transpile_freestanding_expr(e));
                                        let ec = self.transpile_freestanding_expr(stop_expr);
                                        let stc = a2_opt.map_or_else(|| "1LL".to_string(), |e| self.transpile_freestanding_expr(e));
                                        self.output.push_str(&format!(
                                            "{}int64_t _rs_{} = {}; int64_t _re_{} = {}; int64_t _rst_{} = {};\n",
                                            self.indent(), seq, sc, seq, ec, seq, stc
                                        ));
                                        self.output.push_str(&format!(
                                            "{}size_t _slen_{} = 0;\n",
                                            self.indent(), seq
                                        ));
                                        self.output.push_str(&format!(
                                            "{}if (_rst_{} > 0 && _re_{} > _rs_{}) _slen_{} = (size_t)((_re_{} - _rs_{} + _rst_{} - 1) / _rst_{});\n",
                                            self.indent(), seq, seq, seq, seq, seq, seq, seq, seq
                                        ));
                                        self.output.push_str(&format!(
                                            "{}else if (_rst_{} < 0 && _rs_{} > _re_{}) _slen_{} = (size_t)((_rs_{} - _re_{} - _rst_{} - 1) / (-_rst_{}));\n",
                                            self.indent(), seq, seq, seq, seq, seq, seq, seq, seq
                                        ));
                                        self.output.push_str(&format!(
                                            "{}free({}.ptr); {}* _sp_{} = malloc(sizeof({}) * (_slen_{} ? _slen_{} : 1));\n",
                                            self.indent(), name, elem_c, seq, elem_c, seq, seq
                                        ));
                                        let prev_ty = self.local_types.insert(variable.clone(), BlazeType::I64);
                                        let elem_code = self.transpile_freestanding_expr(element);
                                        match prev_ty {
                                            Some(old) => { self.local_types.insert(variable.clone(), old); }
                                            None => { self.local_types.remove(variable); }
                                        }
                                        let var_decl = if variable != "_" {
                                            format!("int64_t {} = _ri_{}; ", variable, seq)
                                        } else {
                                            String::new()
                                        };
                                        self.output.push_str(&format!(
                                            "{}size_t _si_{} = 0; for (int64_t _ri_{} = _rs_{}; _si_{} < _slen_{}; _ri_{} += _rst_{}) {{ {}_sp_{}[_si_{}++] = ({})({}); }}\n",
                                            self.indent(), seq, seq, seq, seq, seq, seq, seq, var_decl, seq, seq, elem_c, elem_code
                                        ));
                                        self.output.push_str(&format!(
                                            "{}{} = ({}){{ .ptr = _sp_{}, .len = _slen_{} }};\n",
                                            self.indent(), name, sname, seq, seq
                                        ));
                                        if !self.owned_slices.contains(name) {
                                            self.owned_slices.push(name.clone());
                                        }
                                        return;
                                    }
                                }
                                if let Expr::BinaryOp { left, operator: Operator::Mul, right } = &values[0] {
                                    let (list_opt, count_expr) = if matches!(&**left, Expr::List(_)) {
                                        (Some(&**left), &**right)
                                    } else if matches!(&**right, Expr::List(_)) {
                                        (Some(&**right), &**left)
                                    } else {
                                        (None, &**right)
                                    };
                                    if let Some(Expr::List(items)) = list_opt {
                                        let seq = self.temp_counter;
                                        self.temp_counter += 1;
                                        let cnt_c = self.transpile_freestanding_expr(count_expr);
                                        self.output.push_str(&format!(
                                            "{}int64_t _rc_{} = {}; size_t _slen_{} = _rc_{} > 0 ? (size_t)_rc_{} * {} : 0;\n",
                                            self.indent(), seq, cnt_c, seq, seq, seq, items.len()
                                        ));
                                        self.output.push_str(&format!(
                                            "{}free({}.ptr); {}* _sp_{} = malloc(sizeof({}) * (_slen_{} ? _slen_{} : 1));\n",
                                            self.indent(), name, elem_c, seq, elem_c, seq, seq
                                        ));
                                        let item_codes: Vec<String> = items
                                            .iter()
                                            .map(|it| format!("({})({})", elem_c, self.transpile_freestanding_expr(it)))
                                            .collect();
                                        self.output.push_str(&format!(
                                            "{}for (int64_t _rk_{} = 0; _rk_{} < _rc_{}; _rk_{}++) {{\n",
                                            self.indent(), seq, seq, seq, seq
                                        ));
                                        self.indent_level += 1;
                                        for (j, ic) in item_codes.iter().enumerate() {
                                            self.output.push_str(&format!(
                                                "{}_sp_{}[(size_t)_rk_{} * {} + {}] = {};\n",
                                                self.indent(), seq, seq, items.len(), j, ic
                                            ));
                                        }
                                        self.indent_level -= 1;
                                        self.output.push_str(&format!("{}}}\n", self.indent()));
                                        self.output.push_str(&format!(
                                            "{}{} = ({}){{ .ptr = _sp_{}, .len = _slen_{} }};\n",
                                            self.indent(), name, sname, seq, seq
                                        ));
                                        if !self.owned_slices.contains(name) {
                                            self.owned_slices.push(name.clone());
                                        }
                                        return;
                                    }
                                }
                            }
                            if let Expr::List(items) = &values[0] {
                                if items.is_empty() {
                                    self.output.push_str(&format!(
                                        "{}{} = ({}){{ .ptr = NULL, .len = 0 }};\n",
                                        self.indent(),
                                        name,
                                        sname
                                    ));
                                } else {
                                    let elems = items
                                        .iter()
                                        .map(|e| self.transpile_freestanding_expr(e))
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    self.output.push_str(&format!(
                                        "{}{} = ({}){{ .ptr = ({}[]){{ {} }}, .len = {} }};\n",
                                        self.indent(),
                                        name,
                                        sname,
                                        elem_c,
                                        elems,
                                        items.len()
                                    ));
                                }
                            } else if let BlazeType::Array(_, len) = self.infer_fs(&values[0]) {
                                let rhs = self.transpile_freestanding_expr(&values[0]);
                                self.output.push_str(&format!(
                                    "{}{} = ({}){{ .ptr = {}, .len = {} }};\n",
                                    self.indent(),
                                    name,
                                    sname,
                                    rhs,
                                    len
                                ));
                            } else {
                                let value_code = self.transpile_freestanding_expr(&values[0]);
                                self.output.push_str(&format!("{}{} = {};\n", self.indent(), name, value_code));
                            }
                        }
                        _ => {
                            let value_code = self.transpile_freestanding_expr(&values[0]);
                            self.output.push_str(&format!("{}{} = {};\n", self.indent(), name, value_code));
                        }
                    }
                } else {
                    let base = self.temp_counter;
                    self.temp_counter += names.len();
                    for (i, value) in values.iter().enumerate() {
                        let ty = self
                            .local_types
                            .get(&names[i])
                            .cloned()
                            .unwrap_or_else(|| self.infer_fs(value));
                        let value_code = self.transpile_freestanding_expr(value);
                        let tmp_name = format!("tmp_{}", base + i);
                        let decl = freestanding_var_decl(&ty, &tmp_name);
                        self.output.push_str(&format!("{}{} = {};\n", self.indent(), decl, value_code));
                    }
                    for (i, name) in names.iter().enumerate() {
                        self.output.push_str(&format!("{}{} = tmp_{};\n", self.indent(), name, base + i));
                    }
                }
            }
            StatementNode::SetIndex { target, index, value } => {
                let target_ty = self.infer_fs(target);
                let target_code = self.transpile_freestanding_expr(target);
                let index_code = self.transpile_freestanding_expr(index);
                let value_code = self.transpile_freestanding_expr(value);
                let checked_idx = |len_expr: String| {
                    if self.in_unboxed_hosted && !self.in_unsafe {
                        format!("blaze_check_idx((long long)({}), {})", index_code, len_expr)
                    } else {
                        index_code.clone()
                    }
                };
                let lhs = match target_ty {
                    BlazeType::Slice(_) => {
                        let idx = checked_idx(format!("({}).len", target_code));
                        format!("{}.ptr[{}]", target_code, idx)
                    }
                    BlazeType::Array(_, len) => {
                        let idx = checked_idx(format!("{}", len));
                        format!("{}[{}]", target_code, idx)
                    }
                    _ => format!("{}[{}]", target_code, index_code),
                };
                self.output.push_str(&format!(
                    "{}{} = {};\n",
                    self.indent(),
                    lhs,
                    value_code
                ));
            }
            StatementNode::SetProperty { obj, property, value } => {
                let obj_code = self.transpile_freestanding_expr(obj);
                let value_code = self.transpile_freestanding_expr(value);
                let op = if matches!(self.infer_fs(obj), BlazeType::Ptr { .. }) {
                    "->"
                } else {
                    "."
                };
                self.output.push_str(&format!(
                    "{}{}{}{} = {};\n",
                    self.indent(),
                    obj_code,
                    op,
                    property,
                    value_code
                ));
            }
            StatementNode::CompoundAssign { target, operator, value } => {
                let target_code = self.transpile_freestanding_expr(target);
                let value_code = self.transpile_freestanding_expr(value);
                if matches!(operator, Operator::FloorDiv | Operator::Mod) {
                    let target_ty = self.infer_fs(target);
                    let rounded = self.division(operator, (target, &target_code), (value, &value_code));
                    self.output.push_str(&format!(
                        "{}{} = ({}){};\n",
                        self.indent(),
                        target_code,
                        freestanding_c_type(&target_ty),
                        rounded
                    ));
                    return;
                }
                let op_str = match operator {
                    Operator::Add => "+=",
                    Operator::Sub => "-=",
                    Operator::Mul => "*=",
                    Operator::Div => "/=",
                    Operator::Mod => "%=",
                    Operator::BitAnd => "&=",
                    Operator::BitOr => "|=",
                    Operator::BitXor => "^=",
                    Operator::Shl => "<<=",
                    Operator::Shr => ">>=",
                    _ => "=",
                };
                self.output.push_str(&format!(
                    "{}{} {} {};\n",
                    self.indent(),
                    target_code,
                    op_str,
                    value_code
                ));
            }
            StatementNode::ExprStatement(expr) => {
                if is_c_import_expr(expr).is_some() {
                    return;
                }
                let expr_code = self.transpile_freestanding_expr(expr);
                self.output.push_str(&format!("{}{};\n", self.indent(), expr_code));
            }
            StatementNode::IfBlock { condition, body, else_body } => {
                let cond_code = self.transpile_freestanding_expr(condition);
                self.output.push_str(&format!("{}if ({}) {{\n", self.indent(), cond_code));
                self.indent_level += 1;
                for sub_stmt in body {
                    self.transpile_freestanding_statement(sub_stmt);
                }
                self.indent_level -= 1;
                self.output.push_str(&format!("{}}}", self.indent()));
                if let Some(else_stmt) = else_body {
                    self.output.push_str(" else {\n");
                    self.indent_level += 1;
                    for sub_stmt in else_stmt {
                        self.transpile_freestanding_statement(sub_stmt);
                    }
                    self.indent_level -= 1;
                    self.output.push_str(&format!("{}}}\n", self.indent()));
                } else {
                    self.output.push('\n');
                }
            }
            StatementNode::WhileBlock { condition, body } => {
                let cond_code = self.transpile_freestanding_expr(condition);
                self.output.push_str(&format!("{}while ({}) {{\n", self.indent(), cond_code));
                self.indent_level += 1;
                for sub_stmt in body {
                    self.transpile_freestanding_statement(sub_stmt);
                }
                self.indent_level -= 1;
                self.output.push_str(&format!("{}}}\n", self.indent()));
            }
            StatementNode::ForBlock { loop_variable, iterable, body } => {
                if let Some((a0, a1_opt, a2_opt)) = parse_range_call(iterable) {
                    let (start_expr, stop_expr) = match a1_opt {
                        Some(b) => (Some(a0), b),
                        None => (None, a0),
                    };
                    let seq = self.temp_counter;
                    self.temp_counter += 1;
                    let start_var = format!("rstart_{}", seq);
                    let limit_var = format!("limit_{}", seq);
                    let step_var = format!("rstep_{}", seq);
                    let sc = start_expr.map_or_else(|| "0".to_string(), |e| self.transpile_freestanding_expr(e));
                    let ec = self.transpile_freestanding_expr(stop_expr);
                    let stc = a2_opt.map_or_else(|| "1".to_string(), |e| self.transpile_freestanding_expr(e));
                    self.output.push_str(&format!(
                        "{}int64_t {} = {}; int64_t {} = {}; int64_t {} = {};\n",
                        self.indent(), start_var, sc, limit_var, ec, step_var, stc
                    ));
                    self.output.push_str(&format!(
                        "{}for ({} = {}; ({} > 0 ? {} < {} : {} > {}); {} += {}) {{\n",
                        self.indent(),
                        loop_variable,
                        start_var,
                        step_var,
                        loop_variable,
                        limit_var,
                        loop_variable,
                        limit_var,
                        loop_variable,
                        step_var
                    ));
                    self.indent_level += 1;
                    for sub_stmt in body {
                        self.transpile_freestanding_statement(sub_stmt);
                    }
                    self.indent_level -= 1;
                    self.output.push_str(&format!("{}}}\n", self.indent()));
                    return;
                }
                // Fallback for fixed array or slice iteration
                let iter_ty = self.infer_fs(iterable);
                let iter_code = self.transpile_freestanding_expr(iterable);
                let seq = self.temp_counter;
                self.temp_counter += 1;
                let idx_var = format!("idx_{}", seq);
                match iter_ty {
                    BlazeType::Array(_, len) => {
                        self.output.push_str(&format!(
                            "{}for (size_t {} = 0; {} < {}; {}++) {{\n",
                            self.indent(),
                            idx_var,
                            idx_var,
                            len,
                            idx_var
                        ));
                        self.indent_level += 1;
                        self.output.push_str(&format!(
                            "{}{} = {}[{}];\n",
                            self.indent(),
                            loop_variable,
                            iter_code,
                            idx_var
                        ));
                    }
                    _ => {
                        self.output.push_str(&format!(
                            "{}for (size_t {} = 0; {} < {}.len; {}++) {{\n",
                            self.indent(),
                            idx_var,
                            idx_var,
                            iter_code,
                            idx_var
                        ));
                        self.indent_level += 1;
                        self.output.push_str(&format!(
                            "{}{} = {}.ptr[{}];\n",
                            self.indent(),
                            loop_variable,
                            iter_code,
                            idx_var
                        ));
                    }
                }
                for sub_stmt in body {
                    self.transpile_freestanding_statement(sub_stmt);
                }
                self.indent_level -= 1;
                self.output.push_str(&format!("{}}}\n", self.indent()));
            }
            StatementNode::Return(expr) => {
                match expr {
                    Some(e) => {
                        let expr_code = self.transpile_freestanding_expr(e);
                        if self.owned_slices.is_empty() {
                            self.output.push_str(&format!("{}return {};\n", self.indent(), expr_code));
                        } else {
                            let seq = self.temp_counter;
                            self.temp_counter += 1;
                            let rty = freestanding_c_type(&self.infer_fs(e));
                            self.output.push_str(&format!("{}{} _ret_{} = {};\n", self.indent(), rty, seq, expr_code));
                            for sname in &self.owned_slices {
                                self.output.push_str(&format!("{}free({}.ptr);\n", self.indent(), sname));
                            }
                            self.output.push_str(&format!("{}return _ret_{};\n", self.indent(), seq));
                        }
                    }
                    None => {
                        for sname in &self.owned_slices {
                            self.output.push_str(&format!("{}free({}.ptr);\n", self.indent(), sname));
                        }
                        self.output.push_str(&format!("{}return;\n", self.indent()));
                    }
                }
            }
            StatementNode::Break => {
                self.output.push_str(&format!("{}break;\n", self.indent()));
            }
            StatementNode::Continue => {
                self.output.push_str(&format!("{}continue;\n", self.indent()));
            }
            StatementNode::Unsafe { body } => {
                let prev = self.in_unsafe;
                self.in_unsafe = true;
                for sub_stmt in body {
                    self.transpile_freestanding_statement(sub_stmt);
                }
                self.in_unsafe = prev;
            }
            StatementNode::Match { subject, arms } => {
                let subj_ty = self.infer_fs(subject);
                let subj_code = self.transpile_freestanding_expr(subject);
                let seq = self.temp_counter;
                self.temp_counter += 1;
                let subj_var = format!("match_subj_{}", seq);
                let done_var = format!("match_done_{}", seq);
                let decl = freestanding_var_decl(&subj_ty, &subj_var);
                self.output.push_str(&format!("{}{} = {};\n", self.indent(), decl, subj_code));
                self.output.push_str(&format!("{}bool {} = false;\n", self.indent(), done_var));
                for arm in arms {
                    let (cond, binds) = self.freestanding_pattern_match(&arm.pattern, &subj_var);
                    self.output.push_str(&format!(
                        "{}if (!{} && ({})) {{\n",
                        self.indent(),
                        done_var,
                        cond
                    ));
                    self.indent_level += 1;
                    for (bname, bexpr) in binds {
                        self.output.push_str(&format!("{}{} = {};\n", self.indent(), bname, bexpr));
                    }
                    if let Some(guard) = &arm.guard {
                        let guard_code = self.transpile_freestanding_expr(guard);
                        self.output.push_str(&format!("{}if ({}) {{\n", self.indent(), guard_code));
                        self.indent_level += 1;
                        self.output.push_str(&format!("{}{} = true;\n", self.indent(), done_var));
                        for sub in &arm.body {
                            self.transpile_freestanding_statement(sub);
                        }
                        self.indent_level -= 1;
                        self.output.push_str(&format!("{}}}\n", self.indent()));
                    } else {
                        self.output.push_str(&format!("{}{} = true;\n", self.indent(), done_var));
                        for sub in &arm.body {
                            self.transpile_freestanding_statement(sub);
                        }
                    }
                    self.indent_level -= 1;
                    self.output.push_str(&format!("{}}}\n", self.indent()));
                }
            }
            _ => {}
        }
    }

    fn freestanding_pattern_match(
        &mut self,
        pat: &Pattern,
        subj_expr: &str,
    ) -> (String, Vec<(String, String)>) {
        match pat {
            Pattern::Wildcard => ("true".to_string(), Vec::new()),
            Pattern::Capture(name) => ("true".to_string(), vec![(name.clone(), subj_expr.to_string())]),
            Pattern::Literal(e) => {
                let lit = self.transpile_freestanding_expr(e);
                (format!("({} == {})", subj_expr, lit), Vec::new())
            }
            Pattern::As(inner, name) => {
                let (cond, mut binds) = self.freestanding_pattern_match(inner, subj_expr);
                binds.push((name.clone(), subj_expr.to_string()));
                (cond, binds)
            }
            Pattern::Enum { enum_name, variant, args } => {
                let mut conds = vec![format!("({}.tag == {}_{})", subj_expr, enum_name, variant)];
                let mut binds = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    let field_expr = format!("{}.data.{}.f{}", subj_expr, variant, i);
                    let (sc, sb) = self.freestanding_pattern_match(a, &field_expr);
                    if sc != "true" {
                        conds.push(sc);
                    }
                    binds.extend(sb);
                }
                (conds.join(" && "), binds)
            }
            Pattern::Or(alts) => {
                let mut conds = Vec::new();
                for alt in alts {
                    let (c, _) = self.freestanding_pattern_match(alt, subj_expr);
                    conds.push(format!("({})", c));
                }
                let binds = alts
                    .first()
                    .map(|a| self.freestanding_pattern_match(a, subj_expr).1)
                    .unwrap_or_default();
                (conds.join(" || "), binds)
            }
            _ => ("false".to_string(), Vec::new()),
        }
    }

    fn transpile_expr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Int(x) => format!("val_int({})", x),
            Expr::Bool(b) => format!("val_bool({})", i32::from(*b)),
            Expr::Nil => "val_nil()".to_string(),
            Expr::Float(x) => format!("val_float({})", c_float_literal(*x)),
            Expr::String(s) => format!("val_str({})", c_string_literal(s)),
            Expr::Bytes(b) => format!(
                "val_bytes((const unsigned char*){}, {})",
                c_bytes_literal(b),
                b.len()
            ),
            Expr::Variable(name) => self.var_ref(name),
            Expr::Cast { value, ty } => {
                let vc = self.transpile_subexpr_temp(value);
                match ty {
                    BlazeType::U8 => format!("val_bitand({}, val_int(0xFF))", vc),
                    BlazeType::U16 => format!("val_bitand({}, val_int(0xFFFF))", vc),
                    BlazeType::U32 => format!("val_bitand({}, val_int(0xFFFFFFFFLL))", vc),
                    BlazeType::Bool => format!("val_bool(val_truthy({}))", vc),
                    _ => vc,
                }
            }
            Expr::UnaryOp { operator, operand } => {
                let operand_code = self.transpile_subexpr_temp(operand);
                match operator {
                    Operator::Neg => format!("val_neg({})", operand_code),
                    Operator::Not => format!("val_not({})", operand_code),
                    Operator::BitNot => format!("val_bitnot({})", operand_code),
                    _ => "val_nil()".to_string(),
                }
            }
            Expr::BinaryOp { left, operator, right } => {
                if matches!(operator, Operator::And | Operator::Or) {
                    let left_code = self.transpile_expr(left);
                    let right_code = self.transpile_expr(right);
                    return match operator {
                        Operator::And => format!(
                            "({{ Value _l = ({}); val_truthy(_l) ? ({}) : _l; }})",
                            left_code, right_code
                        ),
                        _ => format!(
                            "({{ Value _l = ({}); val_truthy(_l) ? _l : ({}); }})",
                            left_code, right_code
                        ),
                    };
                }
                let left_code = self.transpile_subexpr_temp(left);
                let right_code = self.transpile_subexpr_temp(right);
                match operator {
                    Operator::Add => format!("val_add({}, {})", left_code, right_code),
                    Operator::Sub => format!("val_sub({}, {})", left_code, right_code),
                    Operator::Mul => format!("val_mul({}, {})", left_code, right_code),
                    Operator::Div => format!("val_div({}, {})", left_code, right_code),
                    Operator::FloorDiv => format!("val_floordiv({}, {})", left_code, right_code),
                    Operator::Mod => format!("val_mod({}, {})", left_code, right_code),
                    Operator::Pow => format!("val_pow({}, {})", left_code, right_code),
                    Operator::BitAnd => format!("val_bitand({}, {})", left_code, right_code),
                    Operator::BitOr => format!("val_bitor({}, {})", left_code, right_code),
                    Operator::BitXor => format!("val_bitxor({}, {})", left_code, right_code),
                    Operator::Shl => format!("val_shl({}, {})", left_code, right_code),
                    Operator::Shr => format!("val_shr({}, {})", left_code, right_code),
                    _ => "val_nil()".to_string(),
                }
            }
            Expr::Conditional { condition, then_val, else_val } => {
                let c = self.transpile_subexpr_temp(condition);
                let t = self.transpile_expr(then_val);
                let e = self.transpile_expr(else_val);
                format!("(val_truthy({}) ? ({}) : ({}))", c, t, e)
            }
            Expr::PropertyAccess { obj, property } => {
                let o = self.transpile_subexpr_temp(obj);
                format!("val_getprop({}, {})", o, c_string_literal(property))
            }
            Expr::Instantiate { class_name, arguments, keywords } if keywords.is_empty() => {
                if arguments.is_empty() {
                    format!("blaze_construct({}, 0, NULL)", c_string_literal(class_name))
                } else {
                    let args = arguments.iter().map(|a| self.transpile_subexpr_temp(a)).collect::<Vec<_>>().join(", ");
                    format!(
                        "blaze_construct({}, {}, (Value[]){{ {} }})",
                        c_string_literal(class_name),
                        arguments.len(),
                        args
                    )
                }
            }
            // Every comparison — even a lone `a < b` — parses as a chain, so
            // this is the only path that reaches the `val_lt` family. Chains of
            // two or more are rejected by `unsupported_constructs`.
            Expr::Compare { first, rest } if rest.len() == 1 => {
                let (operator, right) = &rest[0];
                let left_code = self.transpile_subexpr_temp(first);
                let right_code = self.transpile_subexpr_temp(right);
                match operator {
                    Operator::Eq => format!("val_eq({}, {})", left_code, right_code),
                    Operator::Lt => format!("val_lt({}, {})", left_code, right_code),
                    Operator::Gt => format!("val_gt({}, {})", left_code, right_code),
                    Operator::NotEq => format!("val_not(val_eq({}, {}))", left_code, right_code),
                    Operator::LessEq => format!("val_not(val_gt({}, {}))", left_code, right_code),
                    Operator::GreaterEq => format!("val_not(val_lt({}, {}))", left_code, right_code),
                    Operator::In => format!("val_in({}, {})", left_code, right_code),
                    Operator::NotIn => format!("val_not(val_in({}, {}))", left_code, right_code),
                    _ => "val_nil()".to_string(),
                }
            }
            // Keyword arguments are rejected by `unsupported_constructs`, so a
            // call reaching here always has none.
            Expr::Call { callee, arguments, keywords } if keywords.is_empty() => {
                if let Expr::Variable(ref name) = **callee {
                    if name == "print" {
                        // Every argument before any output (see blaze_print_begin).
                        let mut print_code = String::from("blaze_print_begin(), ");
                        for arg in arguments {
                            let arg_code = self.transpile_subexpr_temp(arg);
                            print_code.push_str(&format!("blaze_print_arg({}), ", arg_code));
                        }
                        print_code.push_str("blaze_print_end()");
                        return format!("({})", print_code);
                    } else if name == "len" {
                        let arg_code = self.transpile_subexpr_temp(&arguments[0]);
                        return format!("val_len({})", arg_code);
                    } else if name == "str" {
                        let arg_code = self.transpile_subexpr_temp(&arguments[0]);
                        return format!("val_str_from({})", arg_code);
                    } else if name == "int" {
                        let arg_code = self.transpile_subexpr_temp(&arguments[0]);
                        return format!("val_to_int({})", arg_code);
                    } else if name == "float" {
                        let arg_code = self.transpile_subexpr_temp(&arguments[0]);
                        return format!("val_to_float({})", arg_code);
                    } else if name == "bool" {
                        let arg_code = self.transpile_subexpr_temp(&arguments[0]);
                        return format!("val_bool(val_truthy({}))", arg_code);
                    } else if name == "bytes" {
                        let arg_code = self.transpile_subexpr_temp(&arguments[0]);
                        return format!("val_bytes_from({})", arg_code);
                    } else if name == "abs" {
                        let arg_code = self.transpile_subexpr_temp(&arguments[0]);
                        return format!("val_abs({})", arg_code);
                    } else if name == "range" {
                        return match arguments.len() {
                            1 => format!("val_range({})", self.transpile_subexpr_temp(&arguments[0])),
                            2 => format!(
                                "val_range_step({}, {}, val_int(1))",
                                self.transpile_subexpr_temp(&arguments[0]),
                                self.transpile_subexpr_temp(&arguments[1])
                            ),
                            _ => format!(
                                "val_range_step({}, {}, {})",
                                self.transpile_subexpr_temp(&arguments[0]),
                                self.transpile_subexpr_temp(&arguments[1]),
                                self.transpile_subexpr_temp(&arguments[2])
                            ),
                        };
                    } else if name == "c_import" || name == "link" {
                        return "val_nil()".to_string();
                    } else if self.hosted_classes.contains(name) {
                        if arguments.is_empty() {
                            return format!("blaze_construct({}, 0, NULL)", c_string_literal(name));
                        }
                        let args = arguments.iter().map(|a| self.transpile_subexpr_temp(a)).collect::<Vec<_>>().join(", ");
                        return format!(
                            "blaze_construct({}, {}, (Value[]){{ {} }})",
                            c_string_literal(name),
                            arguments.len(),
                            args
                        );
                    } else if let Some(module) = self.imported_fns.get(name).cloned() {
                        if arguments.is_empty() {
                            return format!(
                                "blaze_mod_{}_call({}, 0, NULL)",
                                module,
                                c_string_literal(name)
                            );
                        }
                        let args = arguments
                            .iter()
                            .map(|a| self.transpile_subexpr_temp(a))
                            .collect::<Vec<_>>()
                            .join(", ");
                        return format!(
                            "blaze_mod_{}_call({}, {}, (Value[]){{ {} }})",
                            module,
                            c_string_literal(name),
                            arguments.len(),
                            args
                        );
                    } else if let Some(ptys) = self.extern_params.get(name).cloned() {
                        let c_args = arguments
                            .iter()
                            .enumerate()
                            .map(|(i, a)| {
                                let vc = self.transpile_subexpr_temp(a);
                                match ptys.get(i) {
                                    Some(BlazeType::Float | BlazeType::F32 | BlazeType::F64) => {
                                        format!("({}).float_val", vc)
                                    }
                                    Some(BlazeType::Str) => format!(
                                        "({{ Value _sv = ({}); _sv.type == VAL_STR && _sv.str_ptr ? _sv.str_ptr->data : \"\"; }})",
                                        vc
                                    ),
                                    Some(BlazeType::Bytes) => format!(
                                        "({{ Value _bv = ({}); _bv.type == VAL_BYTES && _bv.bytes_ptr ? (const unsigned char*)_bv.bytes_ptr->data : (_bv.type == VAL_STR && _bv.str_ptr ? (const unsigned char*)_bv.str_ptr->data : (const unsigned char*)NULL); }})",
                                        vc
                                    ),
                                    Some(BlazeType::Ptr { inner, .. }) => {
                                        if matches!(**inner, BlazeType::U8 | BlazeType::I8) {
                                            format!(
                                                "({{ Value _pv = ({}); _pv.type == VAL_STR && _pv.str_ptr ? (void*)_pv.str_ptr->data : (_pv.type == VAL_BYTES && _pv.bytes_ptr ? (void*)_pv.bytes_ptr->data : (void*)(uintptr_t)_pv.int_val); }})",
                                                vc
                                            )
                                        } else {
                                            format!("(void*)(uintptr_t)(({}).int_val)", vc)
                                        }
                                    }
                                    _ => format!("({}).int_val", vc),
                                }
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        let call = format!("{}({})", name, c_args);
                        return match self.extern_returns.get(name) {
                            Some(BlazeType::Nil) | None => format!("({}, val_nil())", call),
                            Some(BlazeType::Bool) => format!("val_bool({})", call),
                            Some(BlazeType::Float | BlazeType::F32 | BlazeType::F64) => {
                                format!("val_float({})", call)
                            }
                            Some(BlazeType::Str) => format!("val_str({})", call),
                            Some(BlazeType::Ptr { .. }) => {
                                format!("val_int((long long)(uintptr_t)({}))", call)
                            }
                            _ => format!("val_int({})", call),
                        };
                    } else if let Some((params, ret)) = self.unboxed_funcs.get(name).cloned() {
                        if params.iter().all(|p| is_unboxed_scalar_type(&p.ty)) {
                            let c_args = arguments
                                .iter()
                                .enumerate()
                                .map(|(i, a)| {
                                    let vc = self.transpile_subexpr_temp(a);
                                    let pty = params.get(i).map(|p| &p.ty);
                                    unbox_c_expr(&vc, pty)
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            let call = format!("raw_{}({})", name, c_args);
                            return box_c_expr(&call, &ret);
                        }
                        let mut arg_list = String::new();
                        for (i, arg) in arguments.iter().enumerate() {
                            if i > 0 { arg_list.push_str(", "); }
                            arg_list.push_str(&self.transpile_subexpr_temp(arg));
                        }
                        return format!("func_{}({})", name, arg_list);
                    } else {
                        let mut arg_list = String::new();
                        for (i, arg) in arguments.iter().enumerate() {
                            if i > 0 { arg_list.push_str(", "); }
                            arg_list.push_str(&self.transpile_subexpr_temp(arg));
                        }
                        let prefix = if self.async_funcs.contains(name) {
                            "async_"
                        } else {
                            "func_"
                        };
                        return format!("{}{}({})", prefix, name, arg_list);
                    }
                } else if let Expr::PropertyAccess { obj, property } = &**callee {
                    let obj_code = self.transpile_subexpr_temp(obj);
                    if arguments.is_empty() {
                        return format!(
                            "blaze_call_method({}, {}, 0, NULL)",
                            obj_code,
                            c_string_literal(property)
                        );
                    }
                    let args = arguments.iter().map(|a| self.transpile_subexpr_temp(a)).collect::<Vec<_>>().join(", ");
                    return format!(
                        "blaze_call_method({}, {}, {}, (Value[]){{ {} }})",
                        obj_code,
                        c_string_literal(property),
                        arguments.len(),
                        args
                    );
                }
                "val_nil()".to_string()
            }
            Expr::Dict(entries) => {
                if entries.is_empty() {
                    "val_dict()".to_string()
                } else {
                    let pairs = entries
                        .iter()
                        .map(|(k, v)| {
                            let kc = self.transpile_owned_expr(k);
                            let vc = self.transpile_owned_expr(v);
                            format!("{}, {}", kc, vc)
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("val_dict_of({}, {})", entries.len(), pairs)
                }
            }
            Expr::List(items) => {
                if items.is_empty() {
                    "val_list()".to_string()
                } else {
                    let elems = items
                        .iter()
                        .map(|item| self.transpile_owned_expr(item))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("val_list_of({}, {})", items.len(), elems)
                }
            }
            Expr::Index { array, index } => {
                let arr_code = self.transpile_subexpr_temp(array);
                let idx_code = self.transpile_subexpr_temp(index);
                format!("val_index({}, {})", arr_code, idx_code)
            }
            Expr::Slice { array, start, end, step } => {
                let arr_code = self.transpile_subexpr_temp(array);
                let start_code = start
                    .as_ref()
                    .map_or_else(|| "val_nil()".to_string(), |s| self.transpile_subexpr_temp(s));
                let end_code = end
                    .as_ref()
                    .map_or_else(|| "val_nil()".to_string(), |e| self.transpile_subexpr_temp(e));
                let step_code = step
                    .as_ref()
                    .map_or_else(|| "val_int(1)".to_string(), |st| self.transpile_subexpr_temp(st));
                format!(
                    "val_slice({}, {}, {}, {})",
                    arr_code, start_code, end_code, step_code
                )
            }
            Expr::Comprehension {
                kind: CompKind::List,
                element,
                variable,
                iterable,
                condition,
                ..
            } => {
                let seq = self.temp_counter;
                self.temp_counter += 1;
                if let Some((a0, a1_opt, a2_opt)) = parse_range_call(iterable) {
                    let (start_expr, stop_expr) = match a1_opt {
                        Some(b) => (Some(a0), b),
                        None => (None, a0),
                    };
                    let sc = start_expr.map_or_else(|| "0LL".to_string(), |e| hosted_to_i64(&self.transpile_subexpr_temp(e)));
                    let ec = hosted_to_i64(&self.transpile_subexpr_temp(stop_expr));
                    let stc = a2_opt.map_or_else(|| "1LL".to_string(), |e| hosted_to_i64(&self.transpile_subexpr_temp(e)));
                    let was_shadowed = !self.shadow_vars.insert(variable.clone());
                    let cond_code = condition
                        .as_ref()
                        .map(|c| format!("val_truthy({})", self.transpile_subexpr_temp(c)));
                    let elem_code = self.transpile_owned_expr(element);
                    if !was_shadowed {
                        self.shadow_vars.remove(variable);
                    }
                    let push_stmt = match cond_code {
                        Some(c) => format!("if ({}) list_append(&_comp_{}, {});", c, seq, elem_code),
                        None => format!("list_append(&_comp_{}, {});", seq, elem_code),
                    };
                    return format!(
                        "({{ Value _comp_{} = val_list(); long long _rs_{} = {}; long long _re_{} = {}; long long _rst_{} = {}; if (_rst_{} == 0) blaze_fail(\"ValueError: range() arg 3 must not be zero\"); for (long long _ri_{} = _rs_{}; (_rst_{} > 0 ? _ri_{} < _re_{} : _ri_{} > _re_{}); _ri_{} += _rst_{}) {{ int _ctm_{} = blaze_tmp_mark(); Value var_{} = val_int(_ri_{}); {} blaze_tmp_drain(_ctm_{}); }} _comp_{}; }})",
                        seq, seq, sc, seq, ec, seq, stc, seq, seq, seq, seq, seq, seq, seq, seq, seq, seq, seq, variable, seq, push_stmt, seq, seq
                    );
                }
                let it_code = self.transpile_owned_expr(iterable);
                let was_shadowed = !self.shadow_vars.insert(variable.clone());
                let cond_code = condition
                    .as_ref()
                    .map(|c| format!("val_truthy({})", self.transpile_subexpr_temp(c)));
                let elem_code = self.transpile_owned_expr(element);
                if !was_shadowed {
                    self.shadow_vars.remove(variable);
                }
                let push_stmt = match cond_code {
                    Some(c) => format!("if ({}) list_append(&_comp_{}, {});", c, seq, elem_code),
                    None => format!("list_append(&_comp_{}, {});", seq, elem_code),
                };
                format!(
                    "({{ Value _comp_{} = val_list(); Value _citer_{} = {}; int _clen_{} = val_iter_len(_citer_{}); for (int _ci_{} = 0; _ci_{} < _clen_{}; _ci_{}++) {{ int _ctm_{} = blaze_tmp_mark(); Value var_{} = val_iter_get(_citer_{}, _ci_{}); {} blaze_release(var_{}); blaze_tmp_drain(_ctm_{}); }} blaze_release(_citer_{}); _comp_{}; }})",
                    seq, seq, it_code, seq, seq, seq, seq, seq, seq, seq, variable, seq, seq, push_stmt, variable, seq, seq, seq
                )
            }
            _ => "val_nil()".to_string(),
        }
    }

    /// Transpile an expression whose result will take/transfer an owning reference
    /// (retained variables, and retaining only the chosen branch of `Conditional` / `and` / `or`).
    fn emit_async_return_jump(&mut self) {
        if let Some(pos) = self.async_try_frames.iter().rposition(|f| f.2) {
            let drop_catches = self.async_try_frames[pos..]
                .iter()
                .filter(|f| f.1)
                .count();
            if drop_catches > 0 {
                self.output.push_str(&format!("{}f->base.catch_top -= {};\n", self.indent(), drop_catches));
            }
            let target_seq = self.async_try_frames[pos].0;
            self.output.push_str(&format!("{}f->ret_pending_{} = 1;\n", self.indent(), target_seq));
            self.output.push_str(&format!("{}goto _try_end_{};\n", self.indent(), target_seq));
        } else {
            let drop_catches = self.async_try_frames.iter().filter(|f| f.1).count();
            if drop_catches > 0 {
                self.output.push_str(&format!("{}f->base.catch_top -= {};\n", self.indent(), drop_catches));
            }
            self.output.push_str(&format!("{}blaze_exc_top = step_exc.prev;\n", self.indent()));
            self.output.push_str(&format!("{}return BLAZE_STEP_DONE;\n", self.indent()));
        }
    }

    fn emit_with_temp_scope(&mut self, f: impl FnOnce(&mut Self)) {
        let saved = self.stmt_has_tmp;
        self.stmt_has_tmp = false;
        let insert_idx = self.output.len();
        f(self);
        if self.stmt_has_tmp {
            let seq = self.temp_counter;
            self.temp_counter += 1;
            let indent = self.indent();
            let mark_line = format!("{}int _tm_{} = blaze_tmp_mark();\n", indent, seq);
            self.output.insert_str(insert_idx, &mark_line);
            self.output
                .push_str(&format!("{}blaze_tmp_drain(_tm_{});\n", indent, seq));
        }
        self.stmt_has_tmp = saved;
    }

    fn transpile_subexpr_temp(&mut self, expr: &Expr) -> String {
        if matches!(expr, Expr::Variable(_)) || !expr_may_alloc_heap(expr) {
            self.transpile_expr(expr)
        } else {
            self.stmt_has_tmp = true;
            format!("blaze_tmp({})", self.transpile_owned_expr(expr))
        }
    }

    fn emit_unboxed_hosted_function(&mut self, func: &FunctionDef) {
        self.in_async_fn = false;
        self.in_unboxed_hosted = true;
        self.in_unsafe = false;
        self.owned_slices.clear();
        self.declared_vars.clear();
        self.local_types.clear();
        let ret_ty = self
            .unboxed_funcs
            .get(&func.name)
            .map(|(_, r)| r.clone())
            .unwrap_or(BlazeType::Nil);
        let ret_c = freestanding_c_type(&ret_ty);
        let p_c = if func.params.is_empty() {
            "void".to_string()
        } else {
            func.params
                .iter()
                .map(|p| {
                    self.declared_vars.insert(p.name.clone());
                    self.local_types.insert(p.name.clone(), p.ty.clone());
                    freestanding_var_decl(&p.ty, &p.name)
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        self.output
            .push_str(&format!("static {} raw_{}({}) {{\n", ret_c, func.name, p_c));
        self.indent_level += 1;
        self.hoist_freestanding_declarations(&func.body);
        for stmt in &func.body {
            self.transpile_freestanding_statement(stmt);
        }
        let is_void = matches!(ret_ty, BlazeType::Nil);
        if is_void {
            for sname in &self.owned_slices {
                self.output
                    .push_str(&format!("{}free({}.ptr);\n", self.indent(), sname));
            }
        } else if !matches!(
            func.body.last().map(|s| &s.node),
            Some(StatementNode::Return(_))
        ) {
            for sname in &self.owned_slices {
                self.output
                    .push_str(&format!("{}free({}.ptr);\n", self.indent(), sname));
            }
            self.output.push_str(&format!(
                "{}return {};\n",
                self.indent(),
                freestanding_zero_init(&ret_ty)
            ));
        }
        self.indent_level -= 1;
        self.output.push_str("}\n\n");
        self.in_unboxed_hosted = false;
        self.in_unsafe = false;
        let slices_done = std::mem::take(&mut self.owned_slices);
        let _ = slices_done;

        // Emit thin boxed `Value func_<name>(...)` wrapper so any dynamic caller works seamlessly.
        self.output.push_str(&format!("Value func_{}(", func.name));
        for (i, p) in func.params.iter().enumerate() {
            if i > 0 {
                self.output.push_str(", ");
            }
            self.output.push_str(&format!("Value var_{}", p.name));
        }
        self.output.push_str(") {\n");
        if func.params.iter().all(|p| is_unboxed_scalar_type(&p.ty)) {
            let args = func
                .params
                .iter()
                .map(|p| unbox_c_expr(&format!("var_{}", p.name), Some(&p.ty)))
                .collect::<Vec<_>>()
                .join(", ");
            let call = format!("raw_{}({})", func.name, args);
            self.output
                .push_str(&format!("    return {};\n", box_c_expr(&call, &ret_ty)));
        } else {
            let mut call_args = Vec::with_capacity(func.params.len());
            for p in &func.params {
                match &p.ty {
                    t if is_unboxed_scalar_type(t) => {
                        call_args.push(unbox_c_expr(&format!("var_{}", p.name), Some(t)));
                    }
                    BlazeType::Array(inner, len) => {
                        let elem_c = freestanding_c_type(inner);
                        let aname = format!("_arr_{}", p.name);
                        self.output.push_str(&format!(
                            "    {} {}[{}] = {{0}};\n",
                            elem_c, aname, len
                        ));
                        let elem_unbox = unbox_c_expr(
                            &format!("var_{}.list_ptr->items[_i]", p.name),
                            Some(inner),
                        );
                        self.output.push_str(&format!(
                            "    if (var_{}.type == VAL_LIST && var_{}.list_ptr) {{\n        for (size_t _i = 0; _i < var_{}.list_ptr->length && _i < (size_t){}; _i++) {}[_i] = {};\n    }}\n",
                            p.name, p.name, p.name, len, aname, elem_unbox
                        ));
                        call_args.push(aname);
                    }
                    BlazeType::Slice(inner) => {
                        let sname = slice_typedef_name(inner);
                        let elem_c = freestanding_c_type(inner);
                        let slname = format!("_sl_{}", p.name);
                        let ownname = format!("_own_{}", p.name);
                        self.output.push_str(&format!(
                            "    {} {} = {{ .ptr = NULL, .len = 0 }}; int {} = 0;\n",
                            sname, slname, ownname
                        ));
                        if matches!(inner.as_ref(), BlazeType::U8 | BlazeType::I8) {
                            self.output.push_str(&format!(
                                "    if (var_{}.type == VAL_BYTES && var_{}.bytes_ptr) {{\n        {} = ({}){{ .ptr = ({}*)var_{}.bytes_ptr->data, .len = (size_t)var_{}.bytes_ptr->length }};\n    }} else ",
                                p.name, p.name, slname, sname, elem_c, p.name, p.name
                            ));
                        } else {
                            self.output.push_str("    ");
                        }
                        let elem_unbox = unbox_c_expr(
                            &format!("var_{}.list_ptr->items[_i]", p.name),
                            Some(inner),
                        );
                        self.output.push_str(&format!(
                            "if (var_{}.type == VAL_LIST && var_{}.list_ptr) {{\n        size_t _n = var_{}.list_ptr->length;\n        {}.ptr = malloc(sizeof({}) * (_n ? _n : 1));\n        {}.len = _n; {} = 1;\n        for (size_t _i = 0; _i < _n; _i++) {}.ptr[_i] = {};\n    }}\n",
                            p.name, p.name, p.name, slname, elem_c, slname, ownname, slname, elem_unbox
                        ));
                        call_args.push(slname);
                    }
                    _ => {
                        self.output.push_str(&format!("    (void)var_{};\n", p.name));
                        call_args.push("0".to_string());
                    }
                }
            }
            let call = format!("raw_{}({})", func.name, call_args.join(", "));
            if matches!(ret_ty, BlazeType::Nil) {
                self.output.push_str(&format!("    {};\n", call));
            } else {
                let ret_c = freestanding_c_type(&ret_ty);
                self.output.push_str(&format!("    {} _raw_ret = {};\n", ret_c, call));
            }
            for p in &func.params {
                match &p.ty {
                    BlazeType::Array(inner, len) => {
                        let elem_box = box_c_expr(&format!("_arr_{}[_i]", p.name), inner);
                        self.output.push_str(&format!(
                            "    if (var_{}.type == VAL_LIST && var_{}.list_ptr) {{\n        for (size_t _i = 0; _i < var_{}.list_ptr->length && _i < (size_t){}; _i++) {{ blaze_release(var_{}.list_ptr->items[_i]); var_{}.list_ptr->items[_i] = {}; }}\n    }}\n",
                            p.name, p.name, p.name, len, p.name, p.name, elem_box
                        ));
                    }
                    BlazeType::Slice(inner) => {
                        let elem_box = box_c_expr(&format!("_sl_{}.ptr[_i]", p.name), inner);
                        self.output.push_str(&format!(
                            "    if (_own_{} && var_{}.type == VAL_LIST && var_{}.list_ptr) {{\n        for (size_t _i = 0; _i < _sl_{}.len && _i < var_{}.list_ptr->length; _i++) {{ blaze_release(var_{}.list_ptr->items[_i]); var_{}.list_ptr->items[_i] = {}; }}\n        free(_sl_{}.ptr);\n    }}\n",
                            p.name, p.name, p.name, p.name, p.name, p.name, p.name, elem_box, p.name
                        ));
                    }
                    _ => {}
                }
            }
            if matches!(ret_ty, BlazeType::Nil) {
                self.output.push_str("    return val_nil();\n");
            } else {
                self.output
                    .push_str(&format!("    return {};\n", box_c_expr("_raw_ret", &ret_ty)));
            }
        }
        self.output.push_str("}\n\n");
    }

    fn transpile_owned_expr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Variable(name) => format!("blaze_retain({})", self.var_ref(name)),
            Expr::Conditional {
                condition,
                then_val,
                else_val,
            } => {
                let c = self.transpile_expr(condition);
                let t = self.transpile_owned_expr(then_val);
                let e = self.transpile_owned_expr(else_val);
                format!("(val_truthy({}) ? ({}) : ({}))", c, t, e)
            }
            Expr::BinaryOp {
                left,
                operator: Operator::And,
                right,
            } => {
                let l = self.transpile_owned_expr(left);
                let r = self.transpile_owned_expr(right);
                format!(
                    "({{ Value _l = ({}); val_truthy(_l) ? ({{ blaze_release(_l); ({}); }}) : _l; }})",
                    l, r
                )
            }
            Expr::BinaryOp {
                left,
                operator: Operator::Or,
                right,
            } => {
                let l = self.transpile_owned_expr(left);
                let r = self.transpile_owned_expr(right);
                format!(
                    "({{ Value _l = ({}); val_truthy(_l) ? _l : ({{ blaze_release(_l); ({}); }}); }})",
                    l, r
                )
            }
            _ => self.transpile_expr(expr),
        }
    }

    fn struct_literal(&self, name: &str, args: &str) -> String {
        let args = if args.is_empty() { "0" } else { args };
        if self.in_static_init { format!("{{ {args} }}") } else { format!("({name}){{ {args} }}") }
    }

    /// `/`, `//` and `%` with the VM's results: `/` is always a fraction, `//`
    /// rounds down, and `%` takes the sign of the divisor.
    fn division(&self, op: &Operator, left: (&Expr, &str), right: (&Expr, &str)) -> String {
        let (lt, rt) = (self.infer_fs(left.0), self.infer_fs(right.0));
        let (l, r) = (left.1, right.1);
        let literal = |e: &Expr| crate::kernel_rules::const_int(e);
        let whole = lt.is_int() && rt.is_int();
        if matches!(op, Operator::Div) {
            return if whole { format!("((double)({l}) / (double)({r}))") } else { format!("({l} / {r})") };
        }
        if lt.is_float() || rt.is_float() {
            if matches!(op, Operator::Mod) {
                return format!("({l} % {r})");
            }
            let call = format!("blaze_floor((double)({l}) / (double)({r}))");
            let narrow = [(left.0, &lt), (right.0, &rt)]
                .iter()
                .all(|(e, t)| matches!(t, BlazeType::F32) || matches!(e, Expr::Float(_) | Expr::Int(_)));
            return if narrow { format!("((float){call})") } else { call };
        }
        let never_negative = |e: &Expr, t: &BlazeType| match literal(e) {
            Some(v) => v >= 0,
            None => matches!(t, BlazeType::U8 | BlazeType::U16 | BlazeType::U32 | BlazeType::U64 | BlazeType::Usize),
        };
        // Division by a literal zero stays C's, so the compiler reports it.
        let checked = self.in_unboxed_hosted && literal(right.0).is_none_or(|v| v == 0);
        if !whole || (!checked && never_negative(left.0, &lt) && never_negative(right.0, &rt)) {
            return format!("({l} {} {r})", if matches!(op, Operator::Mod) { "%" } else { "/" });
        }
        let small = |e: &Expr, t: &BlazeType| match literal(e) {
            Some(v) => i32::try_from(v).is_ok(),
            None => matches!(t, BlazeType::I8 | BlazeType::I16 | BlazeType::I32 | BlazeType::U8 | BlazeType::U16),
        };
        let bits = if small(left.0, &lt) && small(right.0, &rt) { 32 } else { 64 };
        let name = match (op, self.in_unboxed_hosted) {
            (Operator::Mod, true) => "blaze_i64_mod".to_string(),
            (_, true) => "blaze_i64_floordiv".to_string(),
            (Operator::Mod, false) => format!("blaze_mod{bits}"),
            (_, false) => format!("blaze_floordiv{bits}"),
        };
        format!("{name}({l}, {r})")
    }

    fn transpile_freestanding_expr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Int(x) => format!("{}", x),
            Expr::Bool(b) => if *b { "true".to_string() } else { "false".to_string() },
            Expr::Nil => "NULL".to_string(),
            Expr::Bytes(b) => {
                self.extra_slices.push(BlazeType::Slice(Box::new(BlazeType::U8)));
                let value = format!("{{ .ptr = (uint8_t*){}, .len = {} }}", c_bytes_literal(b), b.len());
                if self.in_static_init { value } else { format!("(blaze_slice_u8){value}") }
            }
            Expr::Float(x) => c_float_literal(*x),
            Expr::Variable(name) => match self.symbols.get(name) {
                Some(symbol) if !self.local_types.contains_key(name) => symbol.clone(),
                _ => name.clone(),
            },
            Expr::Index { array, index } => {
                let arr_ty = self.infer_fs(array);
                let arr_code = self.transpile_freestanding_expr(array);
                let idx_code = self.transpile_freestanding_expr(index);
                let checked = |len_expr: String| {
                    if self.in_unboxed_hosted && !self.in_unsafe {
                        format!("blaze_check_idx((long long)({}), {})", idx_code, len_expr)
                    } else {
                        idx_code.clone()
                    }
                };
                match arr_ty {
                    BlazeType::Slice(_) => {
                        let idx = checked(format!("({}).len", arr_code));
                        format!("{}.ptr[{}]", arr_code, idx)
                    }
                    BlazeType::Array(_, len) => {
                        let idx = checked(format!("{}", len));
                        format!("{}[{}]", arr_code, idx)
                    }
                    _ => format!("{}[{}]", arr_code, idx_code),
                }
            }
            Expr::Slice { array, start, end, .. } => {
                let arr_ty = self.infer_fs(array);
                let arr_code = self.transpile_freestanding_expr(array);
                let start_code = start
                    .as_ref()
                    .map_or_else(|| "0".to_string(), |s| self.transpile_freestanding_expr(s));
                let slice_ty = self.infer_fs(expr);
                self.extra_slices.push(slice_ty);
                match arr_ty {
                    BlazeType::Ptr { inner, .. } => {
                        // The type checker insists on an end: a bare address has no length.
                        let end_code = end.as_ref().map_or_else(String::new, |e| self.transpile_freestanding_expr(e));
                        format!(
                            "({}){{ .ptr = ({}*)({}) + ({}), .len = (size_t)(({}) - ({})) }}",
                            slice_typedef_name(&inner),
                            freestanding_c_type(&inner),
                            arr_code,
                            start_code,
                            end_code,
                            start_code
                        )
                    }
                    BlazeType::Array(inner, len) => {
                        let sname = slice_typedef_name(&inner);
                        let end_code = end
                            .as_ref()
                            .map_or_else(|| format!("{}", len), |e| self.transpile_freestanding_expr(e));
                        format!(
                            "({}){{ .ptr = ({}) + ({}), .len = (size_t)(({}) - ({})) }}",
                            sname, arr_code, start_code, end_code, start_code
                        )
                    }
                    BlazeType::Slice(inner) => {
                        let sname = slice_typedef_name(&inner);
                        let end_code = end.as_ref().map_or_else(
                            || format!("{}.len", arr_code),
                            |e| self.transpile_freestanding_expr(e),
                        );
                        format!(
                            "({}){{ .ptr = ({}).ptr + ({}), .len = (size_t)(({}) - ({})) }}",
                            sname, arr_code, start_code, end_code, start_code
                        )
                    }
                    _ => "0".to_string(),
                }
            }
            Expr::List(items) => {
                let elems = items
                    .iter()
                    .map(|e| self.transpile_freestanding_expr(e))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{{ {} }}", elems)
            }
            Expr::UnaryOp { operator, operand } => {
                let operand_code = self.transpile_freestanding_expr(operand);
                match operator {
                    Operator::Neg => format!("(-{})", operand_code),
                    Operator::Not => format!("(!{})", operand_code),
                    Operator::BitNot => format!("(~{})", operand_code),
                    _ => "0".to_string(),
                }
            }
            Expr::BinaryOp { left, operator, right } => {
                if let (true, Some((items, count))) = (self.in_static_init, crate::kernel_rules::repeated_list(expr)) {
                    let codes: Vec<String> = items.iter().map(|i| self.transpile_freestanding_expr(i)).collect();
                    return match codes.as_slice() {
                        [zero] if zero == "0" => "{ 0 }".to_string(),
                        [one] => format!("{{ [0 ... {}] = {one} }}", count.saturating_sub(1)),
                        _ => format!("{{ {} }}", vec![codes.join(", "); count].join(", ")),
                    };
                }
                if matches!(operator, Operator::FloorDiv | Operator::Mod) {
                    if let Some(v) = crate::kernel_rules::const_int(expr) {
                        return format!("({})", v);
                    }
                }
                let left_code = self.transpile_freestanding_expr(left);
                let right_code = self.transpile_freestanding_expr(right);
                if matches!(operator, Operator::FloorDiv | Operator::Mod | Operator::Div) {
                    return self.division(operator, (left, &left_code), (right, &right_code));
                }
                let op_str = match operator {
                    Operator::Add => "+",
                    Operator::Sub => "-",
                    Operator::Mul => "*",
                    Operator::Div => "/",
                    Operator::Mod => "%",
                    Operator::BitAnd => "&",
                    Operator::BitOr => "|",
                    Operator::BitXor => "^",
                    Operator::Shl => "<<",
                    Operator::Shr => ">>",
                    Operator::And => "&&",
                    Operator::Or => "||",
                    _ => "+",
                };
                format!("({} {} {})", left_code, op_str, right_code)
            }
            Expr::Compare { first, rest } if rest.len() == 1 => {
                let (operator, right) = &rest[0];
                let left_code = self.transpile_freestanding_expr(first);
                let right_code = self.transpile_freestanding_expr(right);
                let op_str = match operator {
                    Operator::Eq => "==",
                    Operator::NotEq => "!=",
                    Operator::Lt => "<",
                    Operator::Gt => ">",
                    Operator::LessEq => "<=",
                    Operator::GreaterEq => ">=",
                    _ => "==",
                };
                format!("({} {} {})", left_code, op_str, right_code)
            }
            Expr::Conditional { condition, then_val, else_val } => {
                let cond_code = self.transpile_freestanding_expr(condition);
                let then_code = self.transpile_freestanding_expr(then_val);
                let else_code = self.transpile_freestanding_expr(else_val);
                format!("({} ? {} : {})", cond_code, then_code, else_code)
            }
            Expr::PropertyAccess { obj, property } => {
                if let Expr::Variable(ename) = &**obj {
                    if self.known_enums.contains_key(ename) {
                        return format!("({}){{ .tag = {}_{} }}", ename, ename, property);
                    }
                }
                let obj_code = self.transpile_freestanding_expr(obj);
                let op = if matches!(self.infer_fs(obj), BlazeType::Ptr { .. }) {
                    "->"
                } else {
                    "."
                };
                format!("{}{}{}", obj_code, op, property)
            }
            Expr::Instantiate { class_name, arguments, keywords } if keywords.is_empty() => {
                let args = arguments
                    .iter()
                    .map(|a| self.transpile_freestanding_expr(a))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.struct_literal(class_name, &args)
            }
            Expr::Call { callee, arguments, keywords } if keywords.is_empty() => {
                match &**callee {
                    Expr::Variable(name) => {
                        if name == "len" && arguments.len() == 1 {
                            let arg_code = self.transpile_freestanding_expr(&arguments[0]);
                            if let Expr::Variable(vname) = &arguments[0] {
                                if let Some(BlazeType::Array(_, n)) = self.local_types.get(vname) {
                                    return format!("{}", n);
                                }
                            }
                            return format!("((int64_t){}.len)", arg_code);
                        }
                        if self.in_unboxed_hosted {
                            if name == "abs" && arguments.len() == 1 {
                                let aty = self.infer_fs(&arguments[0]);
                                let ac = self.transpile_freestanding_expr(&arguments[0]);
                                if matches!(aty, BlazeType::F32 | BlazeType::F64 | BlazeType::Float) {
                                    return format!("fabs((double)({}))", ac);
                                }
                                return format!("llabs((long long)({}))", ac);
                            }
                            if name == "int" && arguments.len() == 1 {
                                return format!("((int64_t)({}))", self.transpile_freestanding_expr(&arguments[0]));
                            }
                            if name == "float" && arguments.len() == 1 {
                                return format!("((double)({}))", self.transpile_freestanding_expr(&arguments[0]));
                            }
                            if name == "bool" && arguments.len() == 1 {
                                return format!("((bool)({}))", self.transpile_freestanding_expr(&arguments[0]));
                            }
                            if self.unboxed_funcs.contains_key(name) {
                                let args = arguments
                                    .iter()
                                    .map(|a| self.transpile_freestanding_expr(a))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                return format!("raw_{}({})", name, args);
                            }
                        }
                        if name == "asm" && arguments.len() == 1 {
                            if let Expr::String(s) = &arguments[0] {
                                return format!("__asm__ volatile({})", c_string_literal(s));
                            }
                        }
                        if name == "volatile_read" && arguments.len() == 1 {
                            let ptr_code = self.transpile_freestanding_expr(&arguments[0]);
                            return format!("(*(volatile __typeof__(*({})) *)({}))", ptr_code, ptr_code);
                        }
                        if name == "volatile_write" && arguments.len() == 2 {
                            let ptr_code = self.transpile_freestanding_expr(&arguments[0]);
                            let val_code = self.transpile_freestanding_expr(&arguments[1]);
                            return format!(
                                "(*(volatile __typeof__(*({})) *)({}) = ({}))",
                                ptr_code, ptr_code, val_code
                            );
                        }
                        if matches!(name.as_str(), "outb" | "outw" | "outl") && arguments.len() == 2 {
                            let port_code = self.transpile_freestanding_expr(&arguments[0]);
                            let val_code = self.transpile_freestanding_expr(&arguments[1]);
                            return format!("blaze_{}({}, {})", name, port_code, val_code);
                        }
                        if matches!(name.as_str(), "inb" | "inw" | "inl") && arguments.len() == 1 {
                            let port_code = self.transpile_freestanding_expr(&arguments[0]);
                            return format!("blaze_{}({})", name, port_code);
                        }
                        if self.known_structs.contains(name) {
                            let args = arguments
                                .iter()
                                .map(|a| self.transpile_freestanding_expr(a))
                                .collect::<Vec<_>>()
                                .join(", ");
                            return self.struct_literal(name, &args);
                        }
                        let args = arguments
                            .iter()
                            .map(|a| {
                                if let Expr::String(s) = a {
                                    if self.extern_params.contains_key(name) {
                                        return c_string_literal(s);
                                    }
                                }
                                self.transpile_freestanding_expr(a)
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        return format!("{}({})", self.symbols.get(name).unwrap_or(name), args);
                    }
                    Expr::PropertyAccess { obj, property } => {
                        if let Expr::Variable(ename) = &**obj {
                            if self.known_enums.contains_key(ename) {
                                let fields = arguments
                                    .iter()
                                    .enumerate()
                                    .map(|(idx, a)| {
                                        format!(".f{} = {}", idx, self.transpile_freestanding_expr(a))
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                return format!(
                                    "({}){{ .tag = {}_{}, .data = {{ .{} = {{ {} }} }} }}",
                                    ename, ename, property, property, fields
                                );
                            }
                        }
                        let recv_ty = self.infer_fs(obj);
                        let (sname, is_ptr) = match &recv_ty {
                            BlazeType::Ptr { inner, .. } => match &**inner {
                                BlazeType::Custom(n) => (Some(n.clone()), true),
                                _ => (None, true),
                            },
                            BlazeType::Custom(n) => (Some(n.clone()), false),
                            _ => (None, false),
                        };
                        if let Some(sname) = sname {
                            if let Some(m_sig) =
                                self.struct_methods.get(&sname).and_then(|ms| ms.get(property)).cloned()
                            {
                                let obj_code = self.transpile_freestanding_expr(obj);
                                let expects_ptr = matches!(
                                    m_sig.0.first().map(|p| &p.ty),
                                    Some(BlazeType::Ptr { .. })
                                );
                                let recv_arg = match (expects_ptr, is_ptr) {
                                    (true, true) | (false, false) => obj_code,
                                    (true, false) => format!("&({})", obj_code),
                                    (false, true) => format!("*({})", obj_code),
                                };
                                let mut all_args = vec![recv_arg];
                                for a in arguments {
                                    all_args.push(self.transpile_freestanding_expr(a));
                                }
                                return format!("{}_{}({})", sname, property, all_args.join(", "));
                            }
                        }
                    }
                    _ => {}
                }
                "0".to_string()
            }
            Expr::AddressOf { target, .. } => {
                let code = self.transpile_freestanding_expr(target);
                if let BlazeType::Array(elem, _) = self.infer_fs(target) {
                    return format!("(({}*)({}))", freestanding_c_type(&elem), code);
                }
                format!("(&({}))", code)
            }
            Expr::Cast { value, ty } => {
                let src_ty = self.infer_fs(value);
                let val_code = self.transpile_freestanding_expr(value);
                let dst_c = freestanding_c_type(ty);
                let src_is_int = src_ty.is_int() || matches!(src_ty, BlazeType::Bool);
                let dst_is_int = ty.is_int() || matches!(ty, BlazeType::Bool);
                match (&src_ty, ty) {
                    (_, BlazeType::Ptr { .. }) if src_is_int => {
                        format!("(({})(uintptr_t)({}))", dst_c, val_code)
                    }
                    (BlazeType::Ptr { .. }, _) if dst_is_int => {
                        format!("(({})(uintptr_t)({}))", dst_c, val_code)
                    }
                    _ => format!("(({})({}))", dst_c, val_code),
                }
            }
            _ => "0".to_string(),
        }
    }
}

/// Resolve and statically link `import mod` / `from mod import ...` statements
/// for freestanding AOT compilation into a single combined [`Program`].
pub fn link_freestanding_imports(entry: &Path, program: Program) -> Result<Program, String> {
    link_local_imports(entry, program, false)
}

pub fn link_hosted_imports(entry: &Path, program: Program) -> Result<Program, String> {
    link_local_imports(entry, program, true)
}

fn is_stdlib_module_name(m: &str) -> bool {
    crate::stdlib::NATIVE_MODULES.contains(&m)
        || crate::stdlib::EMBEDDED_MODULES.contains(&m)
}

fn link_local_imports(entry: &Path, program: Program, keep_stdlib: bool) -> Result<Program, String> {
    let has_imports = program.statements.iter().any(|s| {
        matches!(
            s.node,
            StatementNode::Import { .. } | StatementNode::ImportFrom { .. }
        )
    });
    if !has_imports {
        return Ok(program);
    }

    struct Linker {
        visiting: HashSet<std::path::PathBuf>,
        loaded: HashMap<std::path::PathBuf, (String, HashSet<String>)>,
        counter: usize,
        keep_stdlib: bool,
        /// Final names of every linked global, so a write to one is recognised.
        globals: HashSet<String>,
        out: Program,
    }

    /// The names a function owns, after refusing any it uses before declaring.
    fn function_locals(f: &FunctionDef, renamed: &HashMap<String, String>) -> Result<HashSet<String>, String> {
        let mut locals = crate::kernel_rules::own_names(&f.body);
        let params: HashSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
        let mut hidden: Vec<&String> =
            locals.iter().filter(|n| renamed.contains_key(*n) && !params.contains(*n)).collect();
        hidden.sort();
        for name in hidden {
            if crate::kernel_rules::used_before_local(&f.body, name).is_some() {
                return Err(format!(
                    "function '{}' uses {}",
                    f.name,
                    crate::kernel_rules::used_before_local_message(name)
                ));
            }
        }
        locals.extend(params);
        Ok(locals)
    }

    impl Linker {
        fn find_module(base_dir: &Path, name: &str) -> Result<std::path::PathBuf, String> {
            let synthetic_importer = base_dir.join("__import__.bl");
            if let Some(found) = crate::pkg_manager::resolve_module_file(name, Some(&synthetic_importer)) {
                return found
                    .canonicalize()
                    .map_err(|e| format!("failed to canonicalize {}: {e}", found.display()));
            }
            Err(format!("freestanding import '{name}' not found from {}", base_dir.display()))
        }

        fn load_module(&mut self, path: &Path) -> Result<(String, HashSet<String>), String> {
            let canon = path
                .canonicalize()
                .map_err(|e| format!("failed to canonicalize {}: {e}", path.display()))?;
            if let Some(done) = self.loaded.get(&canon) {
                return Ok(done.clone());
            }
            if !self.visiting.insert(canon.clone()) {
                return Err(format!("circular import involving {}", canon.display()));
            }

            let src = std::fs::read_to_string(&canon)
                .map_err(|e| format!("failed to read {}: {e}", canon.display()))?;
            let name = canon.display().to_string();
            let prog = crate::parse_program(&src, &name)
                .ok_or_else(|| format!("failed to parse imported module {}", canon.display()))?;

            let prefix = format!("m{}_", self.counter);
            self.counter += 1;
            let dir = canon.parent().unwrap_or_else(|| Path::new("."));
            let exports = self.process_program(dir, prog, Some(&prefix), false)?;

            self.visiting.remove(&canon);
            self.loaded.insert(canon, (prefix.clone(), exports.clone()));
            Ok((prefix, exports))
        }

        fn process_program(
            &mut self,
            dir: &Path,
            prog: Program,
            prefix: Option<&str>,
            keep_statements: bool,
        ) -> Result<HashSet<String>, String> {
            let mut mod_aliases: HashMap<String, (String, HashSet<String>)> = HashMap::new();
            let mut direct_renames: HashMap<String, String> = HashMap::new();

            for stmt in &prog.statements {
                // Modules are linked by their own names here, so an `as` would
                // be silently ignored; refuse it instead.
                match &stmt.node {
                    StatementNode::Import { module, name } if module != name => {
                        return Err(format!("`import {module} as {name}` is not supported by this backend"));
                    }
                    StatementNode::ImportFrom { module, names, members } if names != members => {
                        return Err(format!("`from {module} import ... as ...` is not supported by this backend"));
                    }
                    _ => {}
                }
                match &stmt.node {
                    StatementNode::Import { module: mname, .. } => {
                        if (mname == "web" || (self.keep_stdlib && (is_stdlib_module_name(mname) || Self::find_module(dir, mname).is_err())))
                            && Self::find_module(dir, mname).is_err()
                        {
                            continue;
                        }
                        let mpath = Self::find_module(dir, mname)?;
                        let info = self.load_module(&mpath)?;
                        mod_aliases.insert(mname.clone(), info);
                    }
                    StatementNode::ImportFrom { module, names, .. } => {
                        if (module == "web" || (self.keep_stdlib && (is_stdlib_module_name(module) || Self::find_module(dir, module).is_err())))
                            && Self::find_module(dir, module).is_err()
                        {
                            continue;
                        }
                        let mpath = Self::find_module(dir, module)?;
                        let (mprefix, exports) = self.load_module(&mpath)?;
                        for item in names {
                            if !exports.contains(item) {
                                return Err(format!("module '{module}' has no symbol '{item}'"));
                            }
                            direct_renames.insert(item.clone(), format!("{mprefix}{item}"));
                        }
                    }
                    _ => {}
                }
            }

            let mut exports = HashSet::new();
            for s in &prog.structs {
                exports.insert(s.name.clone());
            }
            for e in &prog.enums {
                exports.insert(e.name.clone());
            }
            for g in &prog.globals {
                exports.insert(g.name.clone());
            }
            for f in &prog.functions {
                exports.insert(f.name.clone());
            }

            if let Some(p) = prefix {
                for name in &exports {
                    direct_renames
                        .entry(name.clone())
                        .or_insert_with(|| format!("{p}{name}"));
                }
            }

            let map_name = |name: &str, locals: &HashSet<String>| -> String {
                if locals.contains(name) {
                    name.to_string()
                } else {
                    direct_renames
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| name.to_string())
                }
            };

            let mut rewrite_ty = |ty: &mut BlazeType| {
                fn go(t: &mut BlazeType, direct: &HashMap<String, String>) {
                    match t {
                        BlazeType::Custom(n) => {
                            if let Some(mangled) = direct.get(n) {
                                *n = mangled.clone();
                            }
                        }
                        BlazeType::List(inner)
                        | BlazeType::Set(inner)
                        | BlazeType::Slice(inner)
                        | BlazeType::Array(inner, _)
                        | BlazeType::Ptr { inner, .. } => go(inner, direct),
                        BlazeType::Dict(k, v) => {
                            go(k, direct);
                            go(v, direct);
                        }
                        BlazeType::Tuple(ts) | BlazeType::Union(ts) => {
                            for item in ts {
                                go(item, direct);
                            }
                        }
                        BlazeType::Func(ps, r) => {
                            for p in ps {
                                go(p, direct);
                            }
                            go(r, direct);
                        }
                        _ => {}
                    }
                }
                go(ty, &direct_renames);
            };

            fn rewrite_expr(
                expr: &mut Expr,
                locals: &HashSet<String>,
                mod_aliases: &HashMap<String, (String, HashSet<String>)>,
                direct: &HashMap<String, String>,
            ) -> Result<(), String> {
                match expr {
                    Expr::Variable(name) => {
                        if !locals.contains(name) {
                            if let Some(mangled) = direct.get(name) {
                                *name = mangled.clone();
                            }
                        }
                    }
                    Expr::PropertyAccess { obj, property } => {
                        if let Expr::Variable(mname) = &**obj {
                            if !locals.contains(mname) {
                                if let Some((mprefix, mexports)) = mod_aliases.get(mname) {
                                    if !mexports.contains(property) {
                                        return Err(format!(
                                            "module '{mname}' has no symbol '{property}'"
                                        ));
                                    }
                                    *expr = Expr::Variable(format!("{mprefix}{property}"));
                                    return Ok(());
                                }
                            }
                        }
                        rewrite_expr(obj, locals, mod_aliases, direct)?;
                    }
                    Expr::Instantiate {
                        class_name,
                        arguments,
                        keywords,
                    } => {
                        if let Some(mangled) = direct.get(class_name) {
                            *class_name = mangled.clone();
                        }
                        for a in arguments {
                            rewrite_expr(a, locals, mod_aliases, direct)?;
                        }
                        for (_, v) in keywords {
                            rewrite_expr(v, locals, mod_aliases, direct)?;
                        }
                    }
                    Expr::Call {
                        callee,
                        arguments,
                        keywords,
                    } => {
                        rewrite_expr(callee, locals, mod_aliases, direct)?;
                        for a in arguments {
                            rewrite_expr(a, locals, mod_aliases, direct)?;
                        }
                        for (_, v) in keywords {
                            rewrite_expr(v, locals, mod_aliases, direct)?;
                        }
                    }
                    Expr::UnaryOp { operand, .. } | Expr::AddressOf { target: operand, .. } => {
                        rewrite_expr(operand, locals, mod_aliases, direct)?;
                    }
                    Expr::Cast { value, ty } => {
                        rewrite_expr(value, locals, mod_aliases, direct)?;
                        if let BlazeType::Custom(n) = ty {
                            if let Some(mangled) = direct.get(n) {
                                *n = mangled.clone();
                            }
                        }
                    }
                    Expr::BinaryOp { left, right, .. } => {
                        rewrite_expr(left, locals, mod_aliases, direct)?;
                        rewrite_expr(right, locals, mod_aliases, direct)?;
                    }
                    Expr::Compare { first, rest } => {
                        rewrite_expr(first, locals, mod_aliases, direct)?;
                        for (_, e) in rest {
                            rewrite_expr(e, locals, mod_aliases, direct)?;
                        }
                    }
                    Expr::Conditional {
                        condition,
                        then_val,
                        else_val,
                    } => {
                        rewrite_expr(condition, locals, mod_aliases, direct)?;
                        rewrite_expr(then_val, locals, mod_aliases, direct)?;
                        rewrite_expr(else_val, locals, mod_aliases, direct)?;
                    }
                    Expr::Index { array, index } => {
                        rewrite_expr(array, locals, mod_aliases, direct)?;
                        rewrite_expr(index, locals, mod_aliases, direct)?;
                    }
                    Expr::Slice {
                        array,
                        start,
                        end,
                        step,
                    } => {
                        rewrite_expr(array, locals, mod_aliases, direct)?;
                        for b in [start, end, step].into_iter().flatten() {
                            rewrite_expr(b, locals, mod_aliases, direct)?;
                        }
                    }
                    Expr::List(items) | Expr::Tuple(items) | Expr::Set(items) => {
                        for item in items {
                            rewrite_expr(item, locals, mod_aliases, direct)?;
                        }
                    }
                    Expr::Await(inner)
                    | Expr::Yield(inner)
                    | Expr::YieldFrom(inner)
                    | Expr::Walrus { value: inner, .. } => {
                        rewrite_expr(inner, locals, mod_aliases, direct)?;
                    }
                    Expr::Dict(entries) => {
                        for (k, v) in entries {
                            rewrite_expr(k, locals, mod_aliases, direct)?;
                            rewrite_expr(v, locals, mod_aliases, direct)?;
                        }
                    }
                    Expr::Comprehension {
                        element,
                        value,
                        variable,
                        iterable,
                        condition,
                        ..
                    } => {
                        rewrite_expr(iterable, locals, mod_aliases, direct)?;
                        let mut comp_locals = locals.clone();
                        comp_locals.insert(variable.clone());
                        rewrite_expr(element, &comp_locals, mod_aliases, direct)?;
                        if let Some(v) = value {
                            rewrite_expr(v, &comp_locals, mod_aliases, direct)?;
                        }
                        if let Some(c) = condition {
                            rewrite_expr(c, &comp_locals, mod_aliases, direct)?;
                        }
                    }
                    _ => {}
                }
                Ok(())
            }

            fn rewrite_pat(pat: &mut Pattern, direct: &HashMap<String, String>) {
                match pat {
                    Pattern::Enum {
                        enum_name, args, ..
                    } => {
                        if let Some(mangled) = direct.get(enum_name) {
                            *enum_name = mangled.clone();
                        }
                        for a in args {
                            rewrite_pat(a, direct);
                        }
                    }
                    Pattern::As(inner, _) => rewrite_pat(inner, direct),
                    Pattern::Or(alts) => {
                        for a in alts {
                            rewrite_pat(a, direct);
                        }
                    }
                    _ => {}
                }
            }

            for g in &prog.globals {
                self.globals.insert(map_name(&g.name, &HashSet::new()));
            }
            let globals = &self.globals;

            fn rewrite_stmt(
                stmt: &mut Statement,
                locals: &mut HashSet<String>,
                mod_aliases: &HashMap<String, (String, HashSet<String>)>,
                direct: &HashMap<String, String>,
                globals: &HashSet<String>,
                rewrite_ty: &mut impl FnMut(&mut BlazeType),
            ) -> Result<(), String> {
                match &mut stmt.node {
                    StatementNode::Assignment {
                        names,
                        types,
                        values,
                        ..
                    } => {
                        for v in values {
                            rewrite_expr(v, locals, mod_aliases, direct)?;
                        }
                        for ty in types.iter_mut().flatten() {
                            rewrite_ty(ty);
                        }
                        for n in names {
                            // Writing a global of this module, or an imported one.
                            let target = direct.get(n).filter(|m| globals.contains(*m) && !locals.contains(n));
                            match target {
                                Some(mangled) => *n = mangled.clone(),
                                None => {
                                    locals.insert(n.clone());
                                }
                            }
                        }
                    }
                    StatementNode::Global(names) => {
                        for n in names {
                            if let Some(mangled) = direct.get(n).filter(|m| globals.contains(*m)) {
                                *n = mangled.clone();
                            }
                        }
                    }
                    StatementNode::SetProperty { obj: Expr::Variable(module), property, value }
                        if !locals.contains(module) && mod_aliases.contains_key(module) =>
                    {
                        rewrite_expr(value, locals, mod_aliases, direct)?;
                        let mangled = format!("{}{property}", mod_aliases[module].0);
                        if !globals.contains(&mangled) {
                            return Err(format!("module '{module}' has no global '{property}' to assign to"));
                        }
                        stmt.node = StatementNode::Assignment {
                            names: vec![mangled],
                            types: vec![None],
                            values: vec![value.clone()],
                            star: None,
                        };
                    }
                    StatementNode::SetProperty { obj, value, .. } => {
                        rewrite_expr(obj, locals, mod_aliases, direct)?;
                        rewrite_expr(value, locals, mod_aliases, direct)?;
                    }
                    StatementNode::SetIndex {
                        target,
                        index,
                        value,
                    } => {
                        rewrite_expr(target, locals, mod_aliases, direct)?;
                        rewrite_expr(index, locals, mod_aliases, direct)?;
                        rewrite_expr(value, locals, mod_aliases, direct)?;
                    }
                    StatementNode::CompoundAssign { target, value, .. } => {
                        rewrite_expr(target, locals, mod_aliases, direct)?;
                        rewrite_expr(value, locals, mod_aliases, direct)?;
                    }
                    StatementNode::ExprStatement(e)
                    | StatementNode::Throw(Some(e))
                    | StatementNode::Delete(e) => {
                        rewrite_expr(e, locals, mod_aliases, direct)?;
                    }
                    StatementNode::Return(Some(e)) => {
                        rewrite_expr(e, locals, mod_aliases, direct)?;
                    }
                    StatementNode::Assert(cond, msg) => {
                        rewrite_expr(cond, locals, mod_aliases, direct)?;
                        if let Some(m) = msg {
                            rewrite_expr(m, locals, mod_aliases, direct)?;
                        }
                    }
                    StatementNode::IfBlock {
                        condition,
                        body,
                        else_body,
                    } => {
                        rewrite_expr(condition, locals, mod_aliases, direct)?;
                        for s in body {
                            rewrite_stmt(s, locals, mod_aliases, direct, globals, rewrite_ty)?;
                        }
                        if let Some(eb) = else_body {
                            for s in eb {
                                rewrite_stmt(s, locals, mod_aliases, direct, globals, rewrite_ty)?;
                            }
                        }
                    }
                    StatementNode::WhileBlock { condition, body } => {
                        rewrite_expr(condition, locals, mod_aliases, direct)?;
                        for s in body {
                            rewrite_stmt(s, locals, mod_aliases, direct, globals, rewrite_ty)?;
                        }
                    }
                    StatementNode::ForBlock {
                        loop_variable,
                        iterable,
                        body,
                    } => {
                        rewrite_expr(iterable, locals, mod_aliases, direct)?;
                        locals.insert(loop_variable.clone());
                        for s in body {
                            rewrite_stmt(s, locals, mod_aliases, direct, globals, rewrite_ty)?;
                        }
                    }
                    StatementNode::Unsafe { body } => {
                        for s in body {
                            rewrite_stmt(s, locals, mod_aliases, direct, globals, rewrite_ty)?;
                        }
                    }
                    StatementNode::Match { subject, arms } => {
                        rewrite_expr(subject, locals, mod_aliases, direct)?;
                        for arm in arms {
                            rewrite_pat(&mut arm.pattern, direct);
                            for b in crate::resolver::pattern_bindings(&arm.pattern) {
                                locals.insert(b);
                            }
                            if let Some(g) = &mut arm.guard {
                                rewrite_expr(g, locals, mod_aliases, direct)?;
                            }
                            for s in &mut arm.body {
                                rewrite_stmt(s, locals, mod_aliases, direct, globals, rewrite_ty)?;
                            }
                        }
                    }
                    StatementNode::TryCatch {
                        try_body,
                        catches,
                        finally_body,
                    } => {
                        for s in try_body {
                            rewrite_stmt(s, locals, mod_aliases, direct, globals, rewrite_ty)?;
                        }
                        for c in catches {
                            locals.insert(c.name.clone());
                            for s in &mut c.body {
                                rewrite_stmt(s, locals, mod_aliases, direct, globals, rewrite_ty)?;
                            }
                        }
                        if let Some(fb) = finally_body {
                            for s in fb {
                                rewrite_stmt(s, locals, mod_aliases, direct, globals, rewrite_ty)?;
                            }
                        }
                    }
                    _ => {}
                }
                Ok(())
            }

            let empty_locals = HashSet::new();
            for mut s in prog.structs {
                s.name = map_name(&s.name, &empty_locals);
                for (_, fty) in &mut s.fields {
                    rewrite_ty(fty);
                }
                for m in &mut s.methods {
                    let mut locals = function_locals(m, &direct_renames)?;
                    for p in &mut m.params {
                        rewrite_ty(&mut p.ty);
                    }
                    if let Some(rt) = &mut m.return_type {
                        rewrite_ty(rt);
                    }
                    for st in &mut m.body {
                        rewrite_stmt(st, &mut locals, &mod_aliases, &direct_renames, globals, &mut rewrite_ty)?;
                    }
                }
                self.out.structs.push(s);
            }

            for mut e in prog.enums {
                e.name = map_name(&e.name, &empty_locals);
                for (_, payload) in &mut e.variants {
                    for pty in payload {
                        rewrite_ty(pty);
                    }
                }
                self.out.enums.push(e);
            }

            for mut g in prog.globals {
                g.name = map_name(&g.name, &empty_locals);
                rewrite_ty(&mut g.ty);
                rewrite_expr(&mut g.value, &empty_locals, &mod_aliases, &direct_renames)?;
                self.out.globals.push(g);
            }

            for mut ext in prog.externs {
                for p in &mut ext.params {
                    rewrite_ty(&mut p.ty);
                }
                if let Some(rt) = &mut ext.return_type {
                    rewrite_ty(rt);
                }
                if !self.out.externs.iter().any(|existing| existing.name == ext.name) {
                    self.out.externs.push(ext);
                }
            }

            for mut f in prog.functions {
                f.name = map_name(&f.name, &empty_locals);
                let mut locals = function_locals(&f, &direct_renames)?;
                for p in &mut f.params {
                    rewrite_ty(&mut p.ty);
                }
                if let Some(rt) = &mut f.return_type {
                    rewrite_ty(rt);
                }
                for st in &mut f.body {
                    rewrite_stmt(st, &mut locals, &mod_aliases, &direct_renames, globals, &mut rewrite_ty)?;
                }
                self.out.functions.push(f);
            }

            let mut locals = HashSet::new();
            for mut st in prog.statements {
                if let StatementNode::Import { module: ref m, .. } = st.node {
                    if (m == "web" || (self.keep_stdlib && is_stdlib_module_name(m)))
                        && Self::find_module(dir, m).is_err()
                    {
                        self.out.statements.push(st);
                        continue;
                    }
                }
                if let StatementNode::ImportFrom { ref module, .. } = st.node {
                    if self.keep_stdlib
                        && is_stdlib_module_name(module)
                        && Self::find_module(dir, module).is_err()
                    {
                        self.out.statements.push(st);
                        continue;
                    }
                }
                if matches!(
                    st.node,
                    StatementNode::Import { .. } | StatementNode::ImportFrom { .. }
                ) {
                    continue;
                }
                let is_directive = matches!(
                    &st.node,
                    StatementNode::ExprStatement(Expr::Call { callee, .. })
                        if matches!(&**callee, Expr::Variable(n) if n == "c_import" || n == "link")
                );
                let is_module_init = matches!(&st.node, StatementNode::Assignment { .. });
                if !keep_statements && !is_directive && !is_module_init {
                    continue;
                }
                rewrite_stmt(&mut st, &mut locals, &mod_aliases, &direct_renames, globals, &mut rewrite_ty)?;
                self.out.statements.push(st);
            }

            Ok(exports)
        }
    }

    let entry_dir = entry.parent().unwrap_or_else(|| Path::new("."));
    let mut linker = Linker {
        visiting: HashSet::new(),
        loaded: HashMap::new(),
        counter: 0,
        keep_stdlib,
        globals: HashSet::new(),
        out: Program {
            classes: program.classes.clone(),
            structs: Vec::new(),
            enums: Vec::new(),
            globals: Vec::new(),
            externs: Vec::new(),
            functions: Vec::new(),
            statements: Vec::new(),
        },
    };
    linker.process_program(entry_dir, program, None, true)?;
    Ok(linker.out)
}

/// A float literal C reads back as exactly `x`. Rust's `Debug` gives the
/// shortest round-tripping digits and always a `.` or an exponent; `Display`
/// wrote `1e308` as a 309-digit *integer* constant, which C cannot hold.
fn c_float_literal(x: f64) -> String {
    format!("{x:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_snippet(src: &str) -> Program {
        use chumsky::{Parser, Stream};
        use logos::Logos;
        let tokens = crate::lexer::Token::lexer(src)
            .spanned()
            .filter_map(|(t, sp)| t.ok().map(|tok| (tok, sp)));
        let stream = Stream::from_iter(src.len()..src.len(), tokens);
        crate::parser::program_parser()
            .parse(stream)
            .expect("snippet must parse")
    }

    /// Parse a snippet and return what the backend refuses to lower.
    fn rejected(src: &str) -> Vec<String> {
        let program = parse_snippet(src);
        unsupported_constructs(&program)
            .into_iter()
            .map(|u| u.what)
            .collect()
    }

    #[test]
    fn the_covered_subset_is_accepted() {
        let src = r#"
def add(a, b) { return a + b }
x = 1
y = 2.5
s = "hi"
if x < 3 { print(add(x, 1)) } else { print(s) }
while x < 10 { x = x + 1 }
for i in range(3) { print(i) }
"#;
        assert!(rejected(src).is_empty(), "{:?}", rejected(src));
    }

    #[test]
    fn break_continue_unary_and_bitwise_ops_are_accepted_and_emitted() {
        let src = r#"
i = 0
while i < 10 {
    i = i + 1
    if (i & 1) == 0 { continue }
    if i > 7 { break }
}
a = -1
b = ~a
c = not false
d = (1 << 3) | (16 >> 2) ^ 5
"#;
        assert!(rejected(src).is_empty(), "{:?}", rejected(src));
        let prog = parse_snippet(src);
        let mut cg = Codegen::new();
        let c = cg.transpile(&prog.functions, &prog.classes, &prog.statements);
        assert!(c.contains("continue;"), "{c}");
        assert!(c.contains("break;"), "{c}");
        assert!(c.contains("val_neg("), "{c}");
        assert!(c.contains("val_bitnot("), "{c}");
        assert!(c.contains("val_not("), "{c}");
        assert!(c.contains("val_bitand("), "{c}");
        assert!(c.contains("val_bitor("), "{c}");
        assert!(c.contains("val_bitxor("), "{c}");
        assert!(c.contains("val_shl("), "{c}");
        assert!(c.contains("val_shr("), "{c}");
    }

    #[test]
    fn classes_dicts_and_extended_ops_are_accepted() {
        let src = r#"
class Point {
    def init(self, x, y) {
        self.x = x
        self.y = y
    }
    def sum(self) {
        return self.x + self.y
    }
}
p = Point(3, 4)
d = {"a": 1}
x = 7 // 2 + 2 ** 3
y = 1 and 2
print(f"p={p.sum()} d={d['a']} x={x} y={y}")
"#;
        assert!(rejected(src).is_empty(), "{:?}", rejected(src));
    }

    #[test]
    fn unlowered_expressions_are_rejected() {
        assert_eq!(rejected("x = (1, 2)"), vec!["tuple literal".to_string()]);
        assert_eq!(rejected("x = {1, 2}"), vec!["set literal".to_string()]);
        assert_eq!(
            rejected("def g() { yield 1 }"),
            vec!["`yield` (generators need suspendable frames)".to_string()]
        );
    }

    #[test]
    fn single_comparisons_are_emitted_but_chains_are_not() {
        // A lone comparison is still an `Expr::Compare`, so this is the path
        // every `if`/`while` condition takes.
        assert!(rejected("x = 1 != 2").is_empty());
        assert!(rejected("x = 1 <= 2").is_empty());
        assert_eq!(
            rejected("x = 1 < 2 < 3"),
            vec!["chained comparison".to_string()]
        );
        assert_eq!(rejected("x = 1 is 2"), vec!["operator `is`".to_string()]);
    }

    #[test]
    fn calls_outside_the_backend_are_rejected() {
        // No `func_upper` is ever emitted, so this would fail to link.
        assert_eq!(
            rejected("x = upper(\"a\")"),
            vec!["call to `upper`".to_string()]
        );
        // `range` takes 1..=3 arguments.
        assert_eq!(
            rejected("for i in range() { print(i) }"),
            vec!["`range` with 0 arguments".to_string()]
        );
    }

    #[test]
    fn signature_features_the_emitter_ignores_are_rejected() {
        assert_eq!(
            rejected("def f(a, b = 2) { return a }"),
            vec!["default argument in `f`".to_string()]
        );
        assert_eq!(
            rejected("def f(*rest) { return 1 }"),
            vec!["varargs in `f`".to_string()]
        );
    }

    #[test]
    fn mismatched_assignment_arity_is_rejected() {
        // Starred unpacking in hosted mode and single-RHS unpacking in freestanding are rejected.
        assert_eq!(
            rejected("a, *rest = [1, 2, 3]"),
            vec!["sequence unpacking".to_string()]
        );
        let prog = parse_snippet("def f() -> nil {\n    xs = 0\n    a, b = xs\n}\n");
        let fs_rejects: Vec<String> =
            unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding)
                .into_iter()
                .map(|u| u.what)
                .collect();
        assert!(fs_rejects.contains(&"sequence unpacking".to_string()), "{:?}", fs_rejects);
    }

    #[test]
    fn rejections_carry_the_enclosing_statement_span() {
        let src = "x = 1\ny = (2, 3)\n";
        let found = unsupported_constructs(&{
            use chumsky::{Parser, Stream};
            use logos::Logos;
            let tokens = crate::lexer::Token::lexer(src)
                .spanned()
                .filter_map(|(t, sp)| t.ok().map(|tok| (tok, sp)));
            crate::parser::program_parser()
                .parse(Stream::from_iter(src.len()..src.len(), tokens))
                .unwrap()
        });
        assert_eq!(found.len(), 1);
        let span = found[0].span.clone().expect("span");
        assert!(span.start >= 6, "should point at line 2, got {:?}", span);
    }

    #[test]
    fn freestanding_arduino_blink_emits_pure_c11() {
        let src = r#"
def blink_led(port: *mut u8, pin: u8, cycles: u32) -> nil {
    mask: u8 = 1 << pin
    i: u32 = 0
    while i < cycles {
        if (i & 1) == 0 {
            port[0] = port[0] | mask
        } else {
            port[0] = port[0] & (~mask)
        }
        i = i + 1
    }
}
"#;
        let prog = parse_snippet(src);
        let unsupported = unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding);
        assert!(unsupported.is_empty(), "{:?}", unsupported);

        let mut cg = Codegen::with_mode(CodegenMode::Freestanding);
        let c = cg.transpile(&prog.functions, &prog.classes, &prog.statements);

        assert!(c.contains("#include <stdint.h>"), "{c}");
        assert!(c.contains("#include <stdbool.h>"), "{c}");
        assert!(c.contains("#include <stddef.h>"), "{c}");
        assert!(!c.contains("<stdio.h>"), "{c}");
        assert!(!c.contains("<stdlib.h>"), "{c}");
        assert!(!c.contains("Value"), "{c}");
        assert!(!c.contains("val_"), "{c}");

        assert!(c.contains("void blink_led(uint8_t* port, uint8_t pin, uint32_t cycles)"), "{c}");
        assert!(c.contains("uint8_t mask = 0;"), "{c}");
        assert!(c.contains("uint32_t i = 0;"), "{c}");
        assert!(c.contains("mask = (1 << pin);"), "{c}");
        assert!(c.contains("port[0] = (port[0] | mask);"), "{c}");
        assert!(c.contains("port[0] = (port[0] & (~mask));"), "{c}");
    }

    #[test]
    fn freestanding_kernel_function_with_break_and_bitwise_ops() {
        let src = r#"
def vga_fill(vga: *mut u8, limit: u32, ch: u8, attr: u8) -> u32 {
    i: u32 = 0
    written: u32 = 0
    while i < limit {
        if (i & 1) == 0 {
            vga[i] = ch ^ 0
        } else {
            vga[i] = attr | 128
        }
        written = written + 1
        if written >= 80 {
            break
        }
        i = i + 1
    }
    return written
}
"#;
        let prog = parse_snippet(src);
        let unsupported = unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding);
        assert!(unsupported.is_empty(), "{:?}", unsupported);

        let mut cg = Codegen::new();
        let c = cg.transpile_freestanding(&prog.functions, &prog.classes, &prog.statements);

        assert!(c.contains("#include <stdint.h>"), "{c}");
        assert!(!c.contains("<stdio.h>"), "{c}");
        assert!(!c.contains("Value"), "{c}");
        assert!(c.contains("uint32_t vga_fill(uint8_t* vga, uint32_t limit, uint8_t ch, uint8_t attr)"), "{c}");
        assert!(c.contains("vga[i] = (ch ^ 0);"), "{c}");
        assert!(c.contains("vga[i] = (attr | 128);"), "{c}");
        assert!(c.contains("break;"), "{c}");
        assert!(c.contains("return written;"), "{c}");
    }

    #[test]
    fn freestanding_maps_all_blaze_types_to_c11() {
        assert_eq!(freestanding_c_type(&BlazeType::I8), "int8_t");
        assert_eq!(freestanding_c_type(&BlazeType::I16), "int16_t");
        assert_eq!(freestanding_c_type(&BlazeType::I32), "int32_t");
        assert_eq!(freestanding_c_type(&BlazeType::I64), "int64_t");
        assert_eq!(freestanding_c_type(&BlazeType::U8), "uint8_t");
        assert_eq!(freestanding_c_type(&BlazeType::U16), "uint16_t");
        assert_eq!(freestanding_c_type(&BlazeType::U32), "uint32_t");
        assert_eq!(freestanding_c_type(&BlazeType::U64), "uint64_t");
        assert_eq!(freestanding_c_type(&BlazeType::Usize), "size_t");
        assert_eq!(freestanding_c_type(&BlazeType::Isize), "ptrdiff_t");
        assert_eq!(freestanding_c_type(&BlazeType::F32), "float");
        assert_eq!(freestanding_c_type(&BlazeType::F64), "double");
        assert_eq!(freestanding_c_type(&BlazeType::Bool), "bool");
        assert_eq!(freestanding_c_type(&BlazeType::Nil), "void");
        assert_eq!(
            freestanding_c_type(&BlazeType::Ptr { mutable: true, inner: Box::new(BlazeType::U8) }),
            "uint8_t*"
        );
        assert_eq!(
            freestanding_c_type(&BlazeType::Ptr { mutable: false, inner: Box::new(BlazeType::U32) }),
            "const uint32_t*"
        );
        assert_eq!(
            freestanding_var_decl(&BlazeType::Array(Box::new(BlazeType::U8), 16), "buf"),
            "uint8_t buf[16]"
        );
        assert_eq!(
            freestanding_c_type(&BlazeType::Slice(Box::new(BlazeType::U8))),
            "blaze_slice_u8"
        );
    }

    #[test]
    fn freestanding_packed_struct_and_enum_c11_emission() {
        let src = r#"
@packed
struct IdtEntry {
    offset_low: u16
    selector: u16
    flags: u8
}

enum Irq {
    Timer
    Keyboard(u8)
}

def make_entry(sel: u16) -> u8 {
    e: IdtEntry = IdtEntry(1, sel, 142)
    e.flags = 143
    msg: Irq = Irq.Keyboard(33)
    return e.flags
}
"#;
        let prog = parse_snippet(src);
        let unsupported = unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding);
        assert!(unsupported.is_empty(), "{:?}", unsupported);

        let mut cg = Codegen::with_mode(CodegenMode::Freestanding);
        let c = cg.transpile_program(&prog);

        assert!(c.contains("typedef struct __attribute__((packed)) {"), "{c}");
        assert!(c.contains("uint16_t offset_low;"), "{c}");
        assert!(c.contains("uint16_t selector;"), "{c}");
        assert!(c.contains("uint8_t flags;"), "{c}");
        assert!(c.contains("} IdtEntry;"), "{c}");

        assert!(c.contains("typedef enum {\n    Irq_Timer,\n    Irq_Keyboard\n} Irq_Tag;"), "{c}");
        assert!(c.contains("Irq_Tag tag;"), "{c}");
        assert!(c.contains("struct { uint8_t f0; } Keyboard;"), "{c}");
        assert!(c.contains("} Irq;"), "{c}");

        assert!(c.contains("e = (IdtEntry){ 1, sel, 142 };"), "{c}");
        assert!(c.contains("e.flags = 143;"), "{c}");
        assert!(c.contains("msg = (Irq){ .tag = Irq_Keyboard, .data = { .Keyboard = { .f0 = 33 } } };"), "{c}");
        assert!(c.contains("return e.flags;"), "{c}");
    }

    #[test]
    fn freestanding_intrinsics_and_bare_metal_decorators() {
        let src = r#"
@section(".text.boot")
@export("kernel_entry")
def boot(mmio: *mut u32) -> u32 {
    asm("cli")
    val: u32 = volatile_read(mmio)
    volatile_write(mmio, val | 1)
    return val
}

@interrupt
def isr_handler() -> nil {
    asm("iretq")
}
"#;
        let prog = parse_snippet(src);
        let unsupported = unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding);
        assert!(unsupported.is_empty(), "{:?}", unsupported);

        let mut cg = Codegen::new_freestanding();
        let c = cg.transpile_program(&prog);

        assert!(c.contains("extern __attribute__((section(\".text.boot\"))) uint32_t kernel_entry(uint32_t* mmio)"), "{c}");
        assert!(c.contains("__attribute__((interrupt)) void isr_handler(void)"), "{c}");
        assert!(c.contains("__asm__ volatile(\"cli\");"), "{c}");
        assert!(c.contains("__asm__ volatile(\"iretq\");"), "{c}");
        assert!(c.contains("(*(volatile __typeof__(*(mmio)) *)(mmio))"), "{c}");
        assert!(c.contains("(*(volatile __typeof__(*(mmio)) *)(mmio) = ((val | 1)))"), "{c}");
    }

    #[test]
    fn freestanding_c11_compiles_cleanly_with_gcc_freestanding() {
        let gcc = std::path::Path::new("/usr/bin/gcc");
        if !gcc.exists() {
            return;
        }
        let src = r#"
@packed
struct RegBlock {
    ctrl: u32
    status: u8
}

enum State {
    Idle
    Running(u32)
}

@section(".text.boot")
def kernel_init(mmio: *mut u32, port: *mut u8, limit: u32) -> u32 {
    asm("nop")
    r: RegBlock = RegBlock(0, 1)
    r.status = 3
    s: State = State.Running(limit)
    cur: u32 = volatile_read(mmio)
    volatile_write(mmio, cur | 1)
    i: u32 = 0
    while i < limit {
        port[i] = port[i] ^ r.status
        if i >= 16 {
            break
        }
        i = i + 1
    }
    return cur + s.tag
}
"#;
        let prog = parse_snippet(src);
        let unsupported = unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding);
        assert!(unsupported.is_empty(), "{:?}", unsupported);

        let mut cg = Codegen::new_freestanding();
        let c = cg.transpile_program(&prog);

        let dir = std::env::temp_dir().join("blaze_freestanding_gcc_test");
        std::fs::create_dir_all(&dir).unwrap();
        let c_path = dir.join("kernel.c");
        let o_path = dir.join("kernel.o");
        std::fs::write(&c_path, &c).unwrap();

        let out = std::process::Command::new(gcc)
            .args([
                "-std=c11",
                "-ffreestanding",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-c",
                c_path.to_str().unwrap(),
                "-o",
                o_path.to_str().unwrap(),
            ])
            .output()
            .expect("failed to invoke gcc");

        let stderr = String::from_utf8_lossy(&out.stderr);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "gcc failed:\n{stderr}\n--- C source ---\n{c}"
        );
    }

    #[test]
    fn hosted_arc_list_literal_and_indexing() {
        let src = r#"
xs = [10, 20, 30]
ys = xs
print(ys[0], ys[-1], len(ys))
"#;
        assert!(rejected(src).is_empty(), "{:?}", rejected(src));
        let prog = parse_snippet(src);
        let mut cg = Codegen::new();
        let c = cg.transpile_program(&prog);

        assert!(c.contains("blaze_retain("), "{c}");
        assert!(c.contains("blaze_release("), "{c}");
        assert!(c.contains("val_list_of(3, val_int(10), val_int(20), val_int(30))"), "{c}");
        assert!(c.contains("val_index(var_ys, val_int(0))"), "{c}");
        assert!(c.contains("val_index(var_ys, val_neg(val_int(1)))"), "{c}");
    }

    #[test]
    fn c_import_emits_include_in_hosted_and_freestanding() {
        let src_hosted = r#"
c_import("math.h")
c_import("\"my_local.h\"")
x = 1
"#;
        assert!(rejected(src_hosted).is_empty(), "{:?}", rejected(src_hosted));
        let prog_h = parse_snippet(src_hosted);
        let c_h = Codegen::new().transpile_program(&prog_h);
        assert!(c_h.contains("#include <math.h>\n"), "{c_h}");
        assert!(c_h.contains("#include \"my_local.h\"\n"), "{c_h}");

        let src_free = r#"
c_import("avr/io.h")
def init() -> nil {
    asm("nop")
}
"#;
        let prog_f = parse_snippet(src_free);
        let unsupported = unsupported_constructs_for_mode(&prog_f, CodegenMode::Freestanding);
        assert!(unsupported.is_empty(), "{:?}", unsupported);
        let c_f = Codegen::new_freestanding().transpile_program(&prog_f);
        assert!(c_f.contains("#include <avr/io.h>\n"), "{c_f}");
    }

    #[test]
    fn freestanding_wasm_export_decorator_emits_wasm_ifdef() {
        let src = r#"
@wasm_export("add_u32")
def add(a: u32, b: u32) -> u32 {
    return a + b
}
"#;
        let prog = parse_snippet(src);
        let unsupported = unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding);
        assert!(unsupported.is_empty(), "{:?}", unsupported);

        let c = Codegen::new_freestanding().transpile_program(&prog);
        assert!(c.contains("#ifdef __wasm__\n__attribute__((export_name(\"add_u32\")))\n#endif\n"), "{c}");
        assert!(c.contains("uint32_t add(uint32_t a, uint32_t b)"), "{c}");
    }

    #[test]
    fn freestanding_methods_align_match_arrays_and_slices_compile_with_gcc() {
        let gcc = std::path::Path::new("/usr/bin/gcc");
        if !gcc.exists() {
            return;
        }
        let src = r#"
@packed
@align(16)
struct FrameDesc {
    base: u32
    limit: u16
    def span_end(self) -> u32 {
        return self.base + self.limit
    }
}

enum Msg {
    Ping,
    Add(u32, u32),
}

def sum_slice(s: []u16) -> u32 {
    total: u32 = 0
    for x in s {
        total += x
    }
    return total
}

def eval_all(m: Msg) -> u32 {
    d: FrameDesc = FrameDesc(100, 20)
    arr: [u16; 4] = [1, 2, 3, 4]
    sub: []u16 = arr[1:3]
    acc: u32 = d.span_end() + sum_slice(sub)
    for v in arr {
        acc += v
    }
    match m {
        case Msg.Ping {
            return acc
        }
        case Msg.Add(a, b) {
            return acc + a + b
        }
    }
    return acc
}
"#;
        let prog = parse_snippet(src);
        assert!(
            crate::typechecker::check_program_with_mode(
                &prog,
                crate::typechecker::CheckMode::Freestanding,
            )
            .is_ok(),
            "{:?}",
            crate::typechecker::check_program_with_mode(
                &prog,
                crate::typechecker::CheckMode::Freestanding,
            )
            .err()
        );
        let unsupported = unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding);
        assert!(unsupported.is_empty(), "{:?}", unsupported);

        let c = Codegen::new_freestanding().transpile_program(&prog);
        assert!(c.contains("__attribute__((packed, aligned(16)))"), "{c}");
        assert!(c.contains("FrameDesc_span_end("), "{c}");
        assert!(c.contains("Msg_Add"), "{c}");

        let dir = std::env::temp_dir().join("blaze_freestanding_phase2_test");
        std::fs::create_dir_all(&dir).unwrap();
        let c_path = dir.join("phase2.c");
        let o_path = dir.join("phase2.o");
        std::fs::write(&c_path, &c).unwrap();

        let out = std::process::Command::new(gcc)
            .args([
                "-std=c11",
                "-ffreestanding",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-c",
                c_path.to_str().unwrap(),
                "-o",
                o_path.to_str().unwrap(),
            ])
            .output()
            .expect("failed to invoke gcc");

        let stderr = String::from_utf8_lossy(&out.stderr);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "gcc failed:\n{stderr}\n--- C source ---\n{c}"
        );
    }

    #[test]
    fn freestanding_address_of_casts_and_static_globals_compile_with_gcc() {
        let gcc = std::path::Path::new("/usr/bin/gcc");
        if !gcc.exists() {
            return;
        }
        let src = r#"
const MMIO_BASE: usize = 753664
static mut COUNTER: u32 = 0

def step(val: u32) -> u32 {
    p: *mut u32 = &mut val
    reg: *mut u16 = MMIO_BASE as *mut u16
    unsafe {
        p[0] = p[0] + 1
        volatile_write(reg, (p[0] & 255) as u16)
        COUNTER += p[0]
        return COUNTER
    }
}
"#;
        let prog = parse_snippet(src);
        assert!(
            crate::typechecker::check_program_with_mode(
                &prog,
                crate::typechecker::CheckMode::Freestanding,
            )
            .is_ok()
        );
        assert!(unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding).is_empty());

        let c = Codegen::new_freestanding().transpile_program(&prog);
        assert!(c.contains("static const size_t MMIO_BASE = 753664;"), "{c}");
        assert!(c.contains("static uint32_t COUNTER = 0;"), "{c}");
        assert!(c.contains("(&(val))"), "{c}");
        assert!(c.contains("(uint16_t*)(uintptr_t)(MMIO_BASE)"), "{c}");

        let dir = std::env::temp_dir().join("blaze_freestanding_step1_test");
        std::fs::create_dir_all(&dir).unwrap();
        let c_path = dir.join("step1.c");
        let o_path = dir.join("step1.o");
        std::fs::write(&c_path, &c).unwrap();
        let out = std::process::Command::new(gcc)
            .args(["-std=c11", "-ffreestanding", "-Wall", "-Wextra", "-Werror", "-c"])
            .args([c_path.to_str().unwrap(), "-o", o_path.to_str().unwrap()])
            .output()
            .expect("gcc");
        let stderr = String::from_utf8_lossy(&out.stderr);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.status.success(), "gcc failed:\n{stderr}\n--- C ---\n{c}");
    }

    #[test]
    fn freestanding_extern_def_and_c_import_compile_with_gcc() {
        let gcc = std::path::Path::new("/usr/bin/gcc");
        if !gcc.exists() {
            return;
        }
        let src = r#"
c_import("stdio.h")
extern def puts(s: *u8) -> i32

@c_import("stddef.h")
def greet() -> i32 {
    return puts("Hello from Blaze C interop")
}
"#;
        let prog = parse_snippet(src);
        assert!(
            crate::typechecker::check_program_with_mode(
                &prog,
                crate::typechecker::CheckMode::Freestanding,
            )
            .is_ok()
        );
        assert!(unsupported_constructs_for_mode(&prog, CodegenMode::Freestanding).is_empty());

        let c = Codegen::new_freestanding().transpile_program(&prog);
        assert!(c.contains("#include <stdio.h>\n"), "{c}");
        assert!(c.contains("#include <stddef.h>\n"), "{c}");
        assert!(c.contains("puts(\"Hello from Blaze C interop\")"), "{c}");

        let dir = std::env::temp_dir().join("blaze_freestanding_extern_test");
        std::fs::create_dir_all(&dir).unwrap();
        let c_path = dir.join("ext.c");
        let o_path = dir.join("ext.o");
        std::fs::write(&c_path, &c).unwrap();
        let out = std::process::Command::new(gcc)
            .args(["-std=c11", "-ffreestanding", "-Wall", "-Wextra", "-Werror", "-c"])
            .args([c_path.to_str().unwrap(), "-o", o_path.to_str().unwrap()])
            .output()
            .expect("gcc");
        let stderr = String::from_utf8_lossy(&out.stderr);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(out.status.success(), "gcc failed:\n{stderr}\n--- C ---\n{c}");
    }
}
