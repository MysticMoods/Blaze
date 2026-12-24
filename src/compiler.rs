use std::collections::HashMap;
use crate::ast::{Expr, Operator, Pattern, Statement, StatementNode, Program};
use crate::instructions::{Args, Instruction, IntOp, Key, MatchOp, Value};
use crate::resolver::FnScope;

/// Where the code being compiled stores its variables.
///
/// Module level stays name-keyed because `import` enumerates a module's globals
/// by name and the REPL adds bindings incrementally. Function bodies use slots,
/// so a variable access is an array index rather than a string hash.
pub enum Scope<'a> {
    Global,
    Function(&'a mut FnScope),
}

impl Scope<'_> {
    fn load(&self, name: &str) -> Instruction {
        match self {
            Scope::Function(scope) => {
                if let Some(slot) = scope.lookup(name) {
                    if scope.is_celled(name) {
                        Instruction::LoadCell(slot)
                    } else {
                        Instruction::LoadLocal(slot)
                    }
                } else if let Some(idx) = scope.capture_index(name) {
                    Instruction::LoadCaptured(idx)
                } else {
                    Instruction::LoadGlobal(name.to_string())
                }
            }
            Scope::Global => Instruction::LoadGlobal(name.to_string()),
        }
    }

    fn store(&self, name: &str) -> Instruction {
        match self {
            Scope::Function(scope) => {
                if let Some(slot) = scope.lookup(name) {
                    if scope.is_celled(name) {
                        Instruction::StoreCell(slot)
                    } else {
                        Instruction::StoreLocal(slot)
                    }
                } else if let Some(idx) = scope.capture_index(name) {
                    // Assigning to a captured variable writes through the shared
                    // cell, so the enclosing scope sees it.
                    Instruction::StoreCaptured(idx)
                } else {
                    // Declared `global`, or a module-level name.
                    Instruction::StoreGlobal(name.to_string())
                }
            }
            Scope::Global => Instruction::StoreGlobal(name.to_string()),
        }
    }

    /// Whether the name is bound in this scope, and so is *not* the builtin of
    /// that name. Guards the builtins that compile to dedicated instructions.
    fn shadows(&self, name: &str) -> bool {
        match self {
            Scope::Function(scope) => {
                scope.lookup(name).is_some() || scope.capture_index(name).is_some()
            }
            Scope::Global => false,
        }
    }

    /// A scratch location for compiler-generated values (loop counters, the saved
    /// middle operand of a chained comparison). Inside a function this is an
    /// unnamed slot; at module level it falls back to a reserved name.
    fn temp(&mut self, hint: &str, unique: usize) -> Temp {
        match self {
            Scope::Function(scope) => Temp::Slot(scope.alloc_temp()),
            Scope::Global => Temp::Named(format!("__{}_{}", hint, unique)),
        }
    }
}

/// A nested `def` whose body still has to be emitted. Bodies are compiled
/// out-of-line after the enclosing function, then reached by name.
pub struct PendingFn {
    pub mangled: String,
    pub def: crate::ast::FunctionDef,
    /// Names visible from the enclosing function, used to decide which of this
    /// function's free variables are captures rather than globals.
    pub enclosing_locals: std::collections::HashSet<String>,
}

/// Handle to a compiler temporary, in whichever storage the scope uses.
#[derive(Clone)]
enum Temp {
    Slot(u16),
    Named(String),
}

impl Temp {
    fn load(&self) -> Instruction {
        match self {
            Temp::Slot(slot) => Instruction::LoadLocal(*slot),
            Temp::Named(name) => Instruction::LoadGlobal(name.clone()),
        }
    }

    fn store(&self) -> Instruction {
        match self {
            Temp::Slot(slot) => Instruction::StoreLocal(*slot),
            Temp::Named(name) => Instruction::StoreGlobal(name.clone()),
        }
    }
}

/// How a function's arguments are bound at call time.
#[derive(Clone, Debug, Default)]
pub struct FunctionSignature {
    pub params: Vec<String>,
    /// How many of `params`, from the end, only a keyword can fill.
    pub kwonly: usize,
    /// Parallel to `params`; `None` means the argument is required.
    pub defaults: Vec<Option<Value>>,
    pub vararg: Option<String>,
    /// `**options`, in the slot after the vararg (or after the parameters).
    pub kwarg: Option<String>,
    /// Slots to allocate for a frame running this function. Parameters occupy
    /// slots `0..params.len()`, so argument binding fills them positionally.
    pub slot_count: usize,
    /// Whether the body contains a `yield`. Calling such a function does not run
    /// it: it builds a `Value::Generator` holding the frame instead.
    pub is_generator: bool,
    /// Whether this is an `async def`. Calling one builds a coroutine, whether or
    /// not the body contains an `await` — as in Python, where `async def f() {
    /// return 1 }` is still a coroutine.
    pub is_async: bool,
}

/// How a decorator changes the way a method is reached.
///
/// Only the *declarative* decorators are representable. A wrapping decorator like
/// `@memoize` has to run at class-definition time to produce a new callable, and
/// Blaze builds classes entirely at compile time — there is no runtime step to run
/// it in. Applying it lazily on each attribute access instead would give a
/// memoizer a fresh cache every time, so the typechecker rejects it rather than
/// doing something subtly wrong.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MethodKind {
    /// `@property`: reading the attribute calls the method.
    Property,
    /// `@staticmethod`: no receiver is bound, even through an instance.
    Static,
    /// `@classmethod`: the class is bound as the first argument.
    Class,
}

/// The suffix a property setter's mangled name carries.
///
/// `#` begins a comment in Blaze, so it cannot occur in a source identifier —
/// which is what keeps `Class.area#setter` from colliding with anything writable.
pub const SETTER_SUFFIX: &str = "#setter";

/// What a single decorator on a method means, or `Err` with the reason it cannot
/// be honoured.
///
/// The one place the four recognised shapes are spelled out, so the typechecker's
/// rejection and the compiler's marking cannot drift apart.
pub fn classify_method_decorator(
    decorator: &Expr,
    method_name: &str,
) -> Result<DecoratorRole, String> {
    match decorator {
        Expr::Variable(name) => match name.as_str() {
            "property" => Ok(DecoratorRole::Kind(MethodKind::Property)),
            "staticmethod" => Ok(DecoratorRole::Kind(MethodKind::Static)),
            "classmethod" => Ok(DecoratorRole::Kind(MethodKind::Class)),
            other => Err(format!(
                "'@{}' cannot be applied to a method. {}. A decorator that wraps the \
                 method would have to run when the class is defined, and Blaze builds \
                 classes at compile time",
                other,
                SUPPORTED_DECORATORS
            )),
        },
        // `@area.setter`, Python's spelling for the other half of a property.
        Expr::PropertyAccess { obj, property } if property == "setter" => match &**obj {
            Expr::Variable(target) if target == method_name => Ok(DecoratorRole::Setter),
            Expr::Variable(target) => Err(format!(
                "'@{}.setter' must decorate a method named '{}', not '{}'",
                target, target, method_name
            )),
            _ => Err("a setter decorator must name the property it belongs to".to_string()),
        },
        _ => Err(format!(
            "unsupported decorator on method '{}'. {}",
            method_name, SUPPORTED_DECORATORS
        )),
    }
}

/// Named once so both rejection messages stay in step with what is implemented.
const SUPPORTED_DECORATORS: &str =
    "Only @property, @<name>.setter, @staticmethod, and @classmethod are supported";

/// The outcome of classifying a decorator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecoratorRole {
    Kind(MethodKind),
    Setter,
}

pub struct CompiledProgram {
    pub instructions: Vec<Instruction>,
    pub instruction_spans: Vec<std::ops::Range<usize>>,
    pub functions: HashMap<String, usize>,
    pub function_params: HashMap<String, FunctionSignature>,
    pub classes: HashMap<String, Value>,
    /// Mangled method name -> how it is reached. Absent means an ordinary method.
    pub method_kinds: HashMap<String, MethodKind>,
}

/// A big integer literal's text as a value.
///
/// The parser only produces one when the value genuinely does not fit an `i64`,
/// so `Value::integer` will not demote it; going through `integer` anyway is what
/// keeps the invariant in one place.
fn big_literal(text: &str) -> Value {
    match text.parse::<num_bigint::BigInt>() {
        Ok(n) => Value::integer(n),
        // The parser wrote this text from a `BigInt`, so it always parses back.
        Err(_) => Value::Int(0),
    }
}

/// Evaluate a parameter default at compile time. Only constants are accepted, so
/// defaults never depend on runtime state.
pub fn const_value(expr: &Expr) -> Option<Value> {
    match expr {
        Expr::Int(n) => Some(Value::Int(*n)),
        Expr::BigInt(text) => Some(big_literal(text)),
        Expr::Float(f) => Some(Value::Float(*f)),
        Expr::String(s) => Some(Value::Str(crate::text::Text::from(s.clone()))),
        Expr::Bytes(b) => Some(Value::Bytes(std::rc::Rc::new(b.clone()))),
        Expr::Bool(b) => Some(Value::Bool(*b)),
        Expr::Nil => Some(Value::Nil),
        Expr::UnaryOp { operator: Operator::Neg, operand } => match const_value(operand)? {
            Value::Int(n) => n.checked_neg().map(Value::Int),
            Value::Float(f) => Some(Value::Float(-f)),
            _ => None,
        },
        Expr::List(items) => items
            .iter()
            .map(const_value)
            .collect::<Option<Vec<_>>>()
            .map(Value::new_list),
        Expr::Tuple(items) => items
            .iter()
            .map(const_value)
            .collect::<Option<Vec<_>>>()
            .map(|items| Value::Tuple(items.into())),
        _ => fold_expr(expr),
    }
}

fn signature_of(
    params: &[crate::ast::Param],
    kwonly: usize,
    vararg: Option<String>,
    kwarg: Option<String>,
    scope: &FnScope,
) -> FunctionSignature {
    FunctionSignature {
        params: params.iter().map(|p| p.name.clone()).collect(),
        kwonly,
        defaults: params
            .iter()
            .map(|p| p.default.as_ref().and_then(const_value))
            .collect(),
        vararg,
        kwarg,
        slot_count: scope.slot_count(),
        // Filled in by `compile_function_body`, which is the only place that can
        // see whether a `Yield` was emitted.
        is_generator: false,
        is_async: false,
    }
}

/// Compile one function body into `instructions`, returning its signature.
///
/// The body is resolved first so every local has a slot before any code is
/// emitted; temporaries then extend the same table, which is why the signature
/// is built *after* compiling.
fn compile_function_body(
    func: crate::ast::FunctionDef,
    instructions: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    enclosing_locals: &std::collections::HashSet<String>,
    pending: &mut Vec<PendingFn>,
) -> FunctionSignature {
    let vararg_name = func.vararg.clone().map(|(name, _)| name);
    let kwarg_name = func.kwarg.clone();
    let is_async = func.is_async;
    let mut fn_scope = crate::resolver::resolve_function(
        &func.params,
        vararg_name.as_deref(),
        kwarg_name.as_deref(),
        &func.body,
        enclosing_locals,
    );

    let body_start = instructions.len();
    {
        let mut scope = Scope::Function(&mut fn_scope);
        let mut loops = Loops::default();
        for stmt in func.body {
            compile_statement_in(stmt, instructions, spans, &mut loops, &mut scope, pending);
        }
    }

    // Falling off the end of a function still has to leave a value on the
    // stack, or the caller pops something that isn't ours.
    instructions.push(Instruction::Push(Value::Nil));
    spans.push(0..0);
    instructions.push(Instruction::Return);
    spans.push(0..0);

    let mut sig = signature_of(&func.params, func.kwonly, vararg_name, kwarg_name, &fn_scope);
    // Read off the emitted code rather than re-walking the AST. A nested `def` is
    // compiled out-of-line through `pending`, so its `yield` lands outside this
    // range and cannot make the *enclosing* function a generator by mistake —
    // which an AST walk would have to remember not to do.
    sig.is_generator = instructions[body_start..]
        .iter()
        .any(|i| matches!(i, Instruction::Yield));
    // Read off the *declaration*, not the emitted code: an `async def` with no
    // `await` in it is still a coroutine, and `await` emits the same `Yield` a
    // generator does, so the instructions cannot tell the two apart.
    sig.is_async = is_async;
    sig
}

/// Emit the bodies of every nested `def` discovered while compiling, including
/// ones discovered while emitting those bodies.
fn drain_pending(
    pending: &mut Vec<PendingFn>,
    instructions: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    functions: &mut HashMap<String, usize>,
    function_params: &mut HashMap<String, FunctionSignature>,
) {
    while let Some(item) = pending.pop() {
        let start = instructions.len();
        functions.insert(item.mangled.clone(), start);
        let signature = compile_function_body(
            item.def,
            instructions,
            spans,
            &item.enclosing_locals,
            pending,
        );
        function_params.insert(item.mangled, signature);
    }
}

pub fn compile_to_bytecode(program: Program, offset: usize) -> CompiledProgram {
    let mut instructions = Vec::new();
    let mut instruction_spans = Vec::new();
    let mut functions = HashMap::new();
    let mut function_params = HashMap::new();
    let mut classes = HashMap::new();
    let mut method_kinds = HashMap::new();

    let mut pending: Vec<PendingFn> = Vec::new();
    let no_enclosing = std::collections::HashSet::new();

    {
        let mut loops = Loops::default();
        let mut scope = Scope::Global;
        for g in program.globals {
            let stmt = Statement {
                node: StatementNode::Assignment {
                    names: vec![g.name],
                    types: vec![Some(g.ty)],
                    values: vec![g.value],
                    star: None,
                },
                span: g.span,
            };
            compile_statement_in(
                stmt,
                &mut instructions,
                &mut instruction_spans,
                &mut loops,
                &mut scope,
                &mut pending,
            );
        }
        for e in program.enums {
            let entries = e
                .variants
                .into_iter()
                .enumerate()
                .map(|(idx, (vname, _))| (Expr::String(vname), Expr::Int(idx as i64)))
                .collect();
            let stmt = Statement {
                node: StatementNode::Assignment {
                    names: vec![e.name],
                    types: vec![None],
                    values: vec![Expr::Dict(entries)],
                    star: None,
                },
                span: e.span,
            };
            compile_statement_in(
                stmt,
                &mut instructions,
                &mut instruction_spans,
                &mut loops,
                &mut scope,
                &mut pending,
            );
        }
        for stmt in program.statements {
            compile_statement_in(
                stmt,
                &mut instructions,
                &mut instruction_spans,
                &mut loops,
                &mut scope,
                &mut pending,
            );
        }
    }
    instructions.push(Instruction::Halt);
    instruction_spans.push(0..0);

    for func in program.functions {
        let start_idx = instructions.len();
        functions.insert(func.name.clone(), start_idx);
        let name = func.name.clone();
        let signature = compile_function_body(
            func,
            &mut instructions,
            &mut instruction_spans,
            &no_enclosing,
            &mut pending,
        );
        function_params.insert(name, signature);
    }

    let mut all_classes = program.classes;
    for s in program.structs {
        let mut methods = s.methods;
        if !methods.iter().any(|m| m.name == "init") {
            let mut params = vec![crate::ast::Param {
                name: "self".to_string(),
                ty: crate::ast::BlazeType::Any,
                default: None,
            }];
            let mut body = Vec::new();
            for (fname, fty) in &s.fields {
                params.push(crate::ast::Param {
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
            methods.push(crate::ast::FunctionDef {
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
        all_classes.push(crate::ast::ClassDef {
            name: s.name,
            extends: Vec::new(),
            fields: Vec::new(),
            methods,
            decorators: Vec::new(),
            annotated: s.fields.into_iter().map(|(n, t)| (n, t, None)).collect(),
            span: s.span,
        });
    }

    for c in all_classes {
        let mut methods = HashMap::new();
        for func in c.methods {
            // The typechecker has already rejected anything unrecognised, so the
            // classification here cannot fail.
            let mut kind = None;
            let mut is_setter = false;
            for decorator in &func.decorators {
                match classify_method_decorator(decorator, &func.name) {
                    Ok(DecoratorRole::Kind(k)) => kind = Some(k),
                    Ok(DecoratorRole::Setter) => is_setter = true,
                    Err(_) => {}
                }
            }
            // A setter is registered under a name no source identifier can spell,
            // so it does not collide with the getter of the same name.
            let member_name = if is_setter {
                format!("{}{}", func.name, SETTER_SUFFIX)
            } else {
                func.name.clone()
            };
            let func_name = format!("{}.{}", c.name, member_name);
            let start_idx = instructions.len();
            methods.insert(member_name, start_idx);
            functions.insert(func_name.clone(), start_idx);
            if let Some(k) = kind {
                method_kinds.insert(func_name.clone(), k);
            }

            let signature = compile_function_body(
                func,
                &mut instructions,
                &mut instruction_spans,
                &no_enclosing,
                &mut pending,
            );
            function_params.insert(func_name, signature);
        }
        // Class-level `name = <const>` statements become per-instance attributes.
        // The typechecker has already rejected non-constant initializers.
        let fields: Vec<(String, Value)> = c
            .fields
            .iter()
            .filter_map(|stmt| match &stmt.node {
                StatementNode::Assignment { names, values, .. } => {
                    let value = const_value(values.first()?)?;
                    Some((names.first()?.clone(), value))
                }
                _ => None,
            })
            .collect();

        classes.insert(
            c.name.clone(),
            Value::Class(std::rc::Rc::new(crate::instructions::ClassValue {
                name: c.name.clone(),
                extends: c.extends.clone(),
                methods,
                fields: std::rc::Rc::new(std::cell::RefCell::new(fields)),
            })),
        );
    }

    // Nested `def` bodies, including any discovered while emitting them.
    drain_pending(
        &mut pending,
        &mut instructions,
        &mut instruction_spans,
        &mut functions,
        &mut function_params,
    );

    optimize_bytecode(&mut instructions, &mut instruction_spans, &mut functions, &mut classes, offset);
    fuse(&mut instructions);

    CompiledProgram {
        instructions,
        instruction_spans,
        functions,
        function_params,
        classes,
        method_kinds,
    }
}

/// Replace the first instruction of each common run with a fused instruction
/// standing for the whole run (see `Instruction::LocalConstOp`). Only the first
/// is replaced, so nothing moves: every index, jump target, and span is as the
/// peephole pass left it, which is why this runs after it. Where runs overlap,
/// each start is fused on its own, and either reading is correct.
pub fn fuse(code: &mut [Instruction]) {
    use Instruction as I;
    for k in 0..code.len() {
        let fused = match &code[k..] {
            [I::LoadLocal(a), I::ForIter(target), I::StoreLocal(v), ..] => I::ForLocal(*a, *target, *v),
            [I::LoadLocal(a), I::GetProperty(name), ..] => I::LocalProperty(*a, name.clone()),
            [I::LoadGlobal(name), I::CallDynamic(Args::Fixed(count), None), ..] => {
                I::CallGlobal(name.clone(), *count)
            }
            [I::LoadLocal(a), I::Push(Value::Int(c)), op, I::JumpIfFalse(target), ..]
                if IntOp::of(op).is_some_and(IntOp::is_comparison) =>
            {
                I::LocalConstBranch(*a, *c, IntOp::of(op).expect("checked"), *target)
            }
            [I::LoadLocal(a), I::Push(Value::Int(c)), op, I::StoreLocal(d), ..] if IntOp::of(op).is_some() => {
                I::LocalConstOpStore(*a, *c, IntOp::of(op).expect("checked"), *d)
            }
            [I::LoadLocal(a), I::Push(Value::Int(c)), op, ..] if IntOp::of(op).is_some() => {
                I::LocalConstOp(*a, *c, IntOp::of(op).expect("checked"))
            }
            [I::LoadLocal(a), I::LoadLocal(b), op, ..] if IntOp::of(op).is_some() => {
                I::LocalLocalOp(*a, *b, IntOp::of(op).expect("checked"))
            }
            [I::Push(Value::Int(c)), op, ..] if IntOp::of(op).is_some() => {
                I::ConstOp(*c, IntOp::of(op).expect("checked"))
            }
            _ => continue,
        };
        code[k] = fused;
    }
}

/// Move one jump target from pre- to post-peephole numbering. A target that fell
/// on a deleted instruction advances to the next surviving one.
fn remap(
    target: &mut usize,
    index_map: &HashMap<usize, usize>,
    old_len: usize,
    new_len: usize,
    offset: usize,
) {
    if *target >= old_len {
        *target = new_len + offset;
        return;
    }
    let mut curr = *target;
    while !index_map.contains_key(&curr) && curr < old_len {
        curr += 1;
    }
    *target = index_map.get(&curr).map(|t| t + offset).unwrap_or(new_len + offset);
}

pub fn optimize_bytecode(
    instructions: &mut Vec<Instruction>, 
    instruction_spans: &mut Vec<std::ops::Range<usize>>,
    functions: &mut HashMap<String, usize>,
    classes: &mut HashMap<String, Value>,
    offset: usize
) {
    let mut new_instructions = Vec::new();
    let mut new_spans = Vec::new();
    let mut index_map = HashMap::new();

    // Any instruction that something jumps to must survive the peephole pass.
    // Removing one would silently relocate the landing site — which, for the
    // short-circuit sequences emitted by `and`/`or`, leaks the operand.
    let mut jump_targets = std::collections::HashSet::new();
    for inst in instructions.iter() {
        match inst {
            Instruction::Jump(t)
            | Instruction::JumpIfFalse(t)
            | Instruction::JumpIfTrue(t)
            // `ForIter`'s target is the loop exit, and it is a landing site like
            // any other. `SendIter`'s is where a `yield from` leaves its result.
            | Instruction::ForIter(t)
            | Instruction::SendIter(t) => {
                jump_targets.insert(*t);
            }
            Instruction::SetupTry(catch_pc, finally_pc) => {
                // Both arms are landing sites and must survive the peephole pass.
                if *catch_pc != crate::instructions::NO_CATCH {
                    jump_targets.insert(*catch_pc);
                }
                if let Some(f) = finally_pc {
                    jump_targets.insert(*f);
                }
            }
            _ => {}
        }
    }

    let mut i = 0;
    while i < instructions.len() {
        index_map.insert(i, new_instructions.len());

        let pair_is_removable = i + 1 < instructions.len()
            && !jump_targets.contains(&i)
            && !jump_targets.contains(&(i + 1))
            && matches!(
                (&instructions[i], &instructions[i + 1]),
                (Instruction::Push(_), Instruction::Pop) | (Instruction::Load(_), Instruction::Pop)
            );

        if pair_is_removable {
            i += 2;
            continue;
        }

        new_instructions.push(instructions[i].clone());
        new_spans.push(instruction_spans[i].clone());
        i += 1;
    }

    let new_len = new_instructions.len();
    for inst in new_instructions.iter_mut() {
        match inst {
            Instruction::Jump(target)
            | Instruction::JumpIfFalse(target)
            | Instruction::JumpIfTrue(target)
            | Instruction::ForIter(target)
            | Instruction::SendIter(target) => {
                remap(target, &index_map, instructions.len(), new_len, offset);
            }
            Instruction::SetupTry(catch_pc, finally_pc) => {
                // NO_CATCH is a sentinel, not an address; leave it alone.
                if *catch_pc != crate::instructions::NO_CATCH {
                    remap(catch_pc, &index_map, instructions.len(), new_len, offset);
                }
                if let Some(f) = finally_pc {
                    remap(f, &index_map, instructions.len(), new_len, offset);
                }
            }
            _ => {}
        }
    }

    for start_pc in functions.values_mut() {
        if let Some(&new_pc) = index_map.get(start_pc) {
            *start_pc = new_pc + offset;
        }
    }
    
    for class_val in classes.values_mut() {
        if let Value::Class(class) = class_val {
            for start_pc in std::rc::Rc::make_mut(class).methods.values_mut() {
                if let Some(&new_pc) = index_map.get(start_pc) {
                    *start_pc = new_pc + offset;
                }
            }
        }
    }

    *instructions = new_instructions;
    *instruction_spans = new_spans;
}

/// Jump placeholders emitted by `break`/`continue` inside one loop, patched to
/// real targets once the loop's extent is known.
#[derive(Default)]
pub struct LoopCtx {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    /// How many `try` handlers were open when this loop started. A `break` from
    /// inside a `try` has to clear everything opened since — see [`Loops`].
    try_depth: usize,
}

/// The loops enclosing the statement being compiled, and the `try` handlers open
/// around it.
///
/// The handler count is here rather than in `Scope` because it is a property of
/// the *emitted code* at this point, and because `loops` is already threaded
/// through every arm of the compiler that could need it.
#[derive(Default)]
pub struct Loops {
    stack: Vec<LoopCtx>,
    /// Handlers the VM will have on its stack when control reaches here.
    try_depth: usize,
    /// The error each enclosing `catch` clause is handling, innermost last:
    /// what a bare `raise` re-throws.
    handling: Vec<Temp>,
}

impl Loops {
    fn enter_loop(&mut self) {
        let try_depth = self.try_depth;
        self.stack.push(LoopCtx {
            try_depth,
            ..LoopCtx::default()
        });
    }

    fn leave_loop(&mut self) -> LoopCtx {
        self.stack.pop().unwrap_or_default()
    }

    fn enter_try(&mut self) {
        self.try_depth += 1;
    }

    fn leave_try(&mut self) {
        self.try_depth -= 1;
    }

    /// How many handlers a `break` or `continue` must pop to leave the innermost
    /// loop.
    ///
    /// Zero unless the jump starts inside a `try` block that the loop encloses.
    /// Without this the handler stayed on the VM's stack after the jump left it,
    /// and the next `throw` anywhere in the program unwound into a `catch` whose
    /// block was no longer running — which re-entered the loop body and produced
    /// output that repeated.
    fn handlers_to_clear(&self) -> usize {
        self.stack
            .last()
            .map_or(0, |ctx| self.try_depth - ctx.try_depth)
    }
}

/// Emit the instruction for a binary operator. Short-circuiting `and`/`or` are
/// handled by `compile_expr` directly and never reach here.
/// Emit a slice's three bounds, `Nil` standing in for an omitted one. Shared by
/// reading, assigning, and deleting a slice so they cannot drift apart.
#[allow(clippy::too_many_arguments)]
fn compile_slice_bounds(
    start: &Option<Box<Expr>>,
    end: &Option<Box<Expr>>,
    step: &Option<Box<Expr>>,
    program: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    current_span: &std::ops::Range<usize>,
    scope: &mut Scope,
    pending: &mut Vec<PendingFn>,
) {
    for bound in [start, end, step] {
        match bound {
            Some(e) => compile_expr(e, program, spans, current_span, scope, pending),
            None => {
                program.push(Instruction::Push(Value::Nil));
                spans.push(current_span.clone());
            }
        }
    }
}

/// Emit the test-and-bind code for one pattern against a value held in `subject`.
///
/// Every path that decides the pattern does *not* apply pushes the index of a
/// placeholder `JumpIfFalse`/`Jump` onto `fails`; the caller patches them all to
/// the next `case`. Bindings are written as they are matched rather than staged,
/// which is what lets a guard see them — and is why a half-matched `case` may
/// leave a name bound even though the arm did not run. Python behaves the same
/// way, and the alternative (buffer every binding until the whole pattern
/// succeeds) costs a temporary per name for a case no correct program can observe.
#[allow(clippy::too_many_arguments)]
fn compile_pattern(
    pattern: &Pattern,
    subject: &Temp,
    program: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    span: &std::ops::Range<usize>,
    scope: &mut Scope,
    pending: &mut Vec<PendingFn>,
    fails: &mut Vec<usize>,
) {
    // Each of these is "emit one instruction and its span", which every arm below
    // does constantly; spelling it out each time buries the logic.
    macro_rules! emit {
        ($inst:expr) => {{
            program.push($inst);
            spans.push(span.clone());
        }};
    }
    /// Emit a placeholder jump and record it for the caller to patch.
    macro_rules! fail_unless {
        () => {{
            fails.push(program.len());
            emit!(Instruction::JumpIfFalse(0));
        }};
    }

    match pattern {
        // Matches anything and binds nothing, so there is nothing to emit at all.
        Pattern::Wildcard => {}
        Pattern::Capture(name) => {
            emit!(subject.load());
            emit!(scope.store(name));
        }
        Pattern::Literal(value) => {
            emit!(subject.load());
            // `true`, `false`, and `nil` match by identity, so `case true` does
            // not match `1` even though `1 == true`. Python's rule, and without it
            // the unification of bools with numbers would leak into patterns.
            let singleton = match value {
                Expr::Bool(b) => Some(Some(*b)),
                Expr::Nil => Some(None),
                _ => None,
            };
            match singleton {
                Some(want) => emit!(Instruction::MatchTest(MatchOp::Singleton(want))),
                None => {
                    compile_expr(value, program, spans, span, scope, pending);
                    emit!(Instruction::Eq);
                }
            }
            fail_unless!();
        }
        Pattern::As(inner, name) => {
            compile_pattern(inner, subject, program, spans, span, scope, pending, fails);
            emit!(subject.load());
            emit!(scope.store(name));
        }
        Pattern::Sequence { before, rest, after } => {
            emit!(subject.load());
            emit!(Instruction::MatchTest(MatchOp::Sequence {
                least: before.len() + after.len(),
                exact: rest.is_none(),
            }));
            fail_unless!();

            for (i, p) in before.iter().enumerate() {
                let element = scope.temp("case_elem", program.len());
                emit!(subject.load());
                emit!(Instruction::Push(Value::Int(i as i64)));
                emit!(Instruction::Index);
                emit!(element.store());
                compile_pattern(p, &element, program, spans, span, scope, pending, fails);
            }
            // Counted from the *end*, so the elements after a `...` are found
            // without knowing how many it swallowed.
            for (j, p) in after.iter().enumerate() {
                let from_end = -((after.len() - j) as i64);
                let element = scope.temp("case_elem", program.len());
                emit!(subject.load());
                emit!(Instruction::Push(Value::Int(from_end)));
                emit!(Instruction::Index);
                emit!(element.store());
                compile_pattern(p, &element, program, spans, span, scope, pending, fails);
            }
            if let Some(Some(name)) = rest {
                // `xs[before.len() : -after.len()]`, with a nil end when nothing
                // follows — `-0` would be index 0 and slice away everything.
                emit!(subject.load());
                emit!(Instruction::Push(Value::Int(before.len() as i64)));
                if after.is_empty() {
                    emit!(Instruction::Push(Value::Nil));
                } else {
                    emit!(Instruction::Push(Value::Int(-(after.len() as i64))));
                }
                emit!(Instruction::Push(Value::Nil));
                emit!(Instruction::Slice);
                // Always a list, even when the subject was a tuple — a slice
                // preserves the container type, and CPython's `*rest` does not.
                emit!(Instruction::ToList);
                emit!(scope.store(name));
            }
        }
        Pattern::Mapping(entries) => {
            emit!(subject.load());
            emit!(Instruction::MatchTest(MatchOp::Mapping));
            fail_unless!();

            for (key, p) in entries {
                // The key has to be a compile-time constant: `MatchTest::Has`
                // carries it as an operand, and a pattern is matched, not run.
                let Some(constant) = const_value(key) else {
                    // Reported by the typechecker; emitting a never-matching test
                    // keeps the compiler total rather than panicking here.
                    emit!(Instruction::Push(Value::Bool(false)));
                    fail_unless!();
                    continue;
                };
                let Ok(key_of) = Key::of(&constant) else {
                    emit!(Instruction::Push(Value::Bool(false)));
                    fail_unless!();
                    continue;
                };
                emit!(subject.load());
                emit!(Instruction::MatchTest(MatchOp::Has(key_of)));
                fail_unless!();

                let value = scope.temp("case_value", program.len());
                emit!(subject.load());
                emit!(Instruction::Push(constant));
                emit!(Instruction::Index);
                emit!(value.store());
                compile_pattern(p, &value, program, spans, span, scope, pending, fails);
            }
        }
        Pattern::Class { name, fields } => {
            emit!(subject.load());
            emit!(Instruction::MatchTest(MatchOp::Class(name.clone())));
            fail_unless!();

            for (field, p) in fields {
                // Tested before it is read: `GetProperty` raises on a missing
                // field, and a pattern that does not apply must fall through.
                emit!(subject.load());
                emit!(Instruction::MatchTest(MatchOp::Has(Key::from(
                    field.as_str()
                ))));
                fail_unless!();

                let value = scope.temp("case_field", program.len());
                emit!(subject.load());
                emit!(Instruction::GetProperty(field.clone()));
                emit!(value.store());
                compile_pattern(p, &value, program, spans, span, scope, pending, fails);
            }
        }
        Pattern::Or(alternatives) => {
            // Each alternative gets its own failure list. A failing one jumps to
            // the next; the last one's failures are the whole pattern's.
            let mut matched = Vec::new();
            let count = alternatives.len();
            for (i, alt) in alternatives.iter().enumerate() {
                let mut alt_fails = Vec::new();
                compile_pattern(
                    alt,
                    subject,
                    program,
                    spans,
                    span,
                    scope,
                    pending,
                    &mut alt_fails,
                );
                if i + 1 == count {
                    // Nothing left to try, so these are real failures.
                    fails.extend(alt_fails);
                } else {
                    matched.push(program.len());
                    emit!(Instruction::Jump(0));
                    let next = program.len();
                    for idx in alt_fails {
                        patch_jump(program, idx, next);
                    }
                }
            }
            let after = program.len();
            for idx in matched {
                program[idx] = Instruction::Jump(after);
            }
        }
        Pattern::Enum { enum_name, variant, .. } => {
            emit!(subject.load());
            emit!(Instruction::MatchTest(MatchOp::Class(format!("{enum_name}.{variant}"))));
            fail_unless!();
        }
    }
}

/// Point an already-emitted placeholder jump at `target`, whichever kind it is.
fn patch_jump(program: &mut [Instruction], index: usize, target: usize) {
    program[index] = match &program[index] {
        Instruction::JumpIfFalse(_) => Instruction::JumpIfFalse(target),
        Instruction::JumpIfTrue(_) => Instruction::JumpIfTrue(target),
        _ => Instruction::Jump(target),
    };
}

/// The names attached to a call's trailing operands, or `None` when the call is
/// keyword-free — which keeps the hot path from allocating.
fn keyword_names(keywords: &[(String, Expr)]) -> Option<std::rc::Rc<Vec<String>>> {
    if keywords.is_empty() {
        return None;
    }
    Some(std::rc::Rc::new(
        keywords.iter().map(|(name, _)| name.clone()).collect(),
    ))
}

fn emit_binary_op(
    operator: &Operator,
    program: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    span: &std::ops::Range<usize>,
) {
    let inst = match operator {
        Operator::Add => Instruction::Add,
        Operator::Sub => Instruction::Sub,
        Operator::Mul => Instruction::Mul,
        Operator::Div => Instruction::Div,
        Operator::FloorDiv => Instruction::FloorDiv,
        Operator::Mod => Instruction::Mod,
        Operator::Pow => Instruction::Pow,
        Operator::Eq => Instruction::Eq,
        Operator::NotEq => Instruction::NotEq,
        Operator::Gt => Instruction::Gt,
        Operator::Lt => Instruction::Lt,
        Operator::LessEq => Instruction::LessEq,
        Operator::GreaterEq => Instruction::GreaterEq,
        Operator::In => Instruction::Contains,
        Operator::Is => Instruction::Identical,
        Operator::BitAnd => Instruction::BitAnd,
        Operator::BitOr => Instruction::BitOr,
        Operator::BitXor => Instruction::BitXor,
        Operator::Shl => Instruction::Shl,
        Operator::Shr => Instruction::Shr,
        Operator::IsNot => {
            program.push(Instruction::Identical);
            spans.push(span.clone());
            Instruction::Not
        }
        Operator::NotIn => {
            program.push(Instruction::Contains);
            spans.push(span.clone());
            Instruction::Not
        }
        // Unary and short-circuit operators are not emitted through here.
        Operator::And | Operator::Or | Operator::Coalesce | Operator::Not | Operator::Neg | Operator::BitNot => return,
    };
    program.push(inst);
    spans.push(span.clone());
}

/// Emit a placeholder jump for `break`/`continue`, registering it with the
/// innermost loop so that loop can patch in the real target.
fn emit_loop_jump(
    program: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    span: &std::ops::Range<usize>,
    loops: &mut Loops,
    is_break: bool,
) {
    // Leave every `try` block between here and the loop before jumping out of
    // it. The handler is the VM's, not the block's, so nothing else pops it.
    for _ in 0..loops.handlers_to_clear() {
        program.push(Instruction::ExitTry);
        spans.push(span.clone());
    }
    let placeholder = program.len();
    program.push(Instruction::Jump(0));
    spans.push(span.clone());
    match loops.stack.last_mut() {
        Some(ctx) => {
            if is_break {
                ctx.breaks.push(placeholder);
            } else {
                ctx.continues.push(placeholder);
            }
        }
        None => {
            // Outside a loop there is nothing to patch, and a jump to itself
            // would hang, so degrade to a no-op.
            program[placeholder] = Instruction::Jump(placeholder + 1);
        }
    }
}

pub fn compile_statement_in(
    stmt: Statement,
    program: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    loops: &mut Loops,
    scope: &mut Scope,
    pending: &mut Vec<PendingFn>,
) {
    let span = stmt.span.clone();
    match stmt.node {
        StatementNode::Assignment { names, values, star, .. } => {
            // Evaluate every right-hand side before storing any target, so that
            // `a, b = b, a` swaps rather than clobbering. Targets are then stored
            // in reverse, because the last value evaluated is on top of the stack.
            for value in &values {
                compile_expr(value, program, spans, &span, scope, pending);
            }
            // `a, b = xs` — one value feeding several targets. Unpack spreads it
            // into the same stack layout the multi-value form produces.
            if let Some(at) = star {
                program.push(Instruction::UnpackStar { before: at, after: names.len() - at - 1 });
                spans.push(span.clone());
            } else if names.len() > 1 && values.len() == 1 {
                program.push(Instruction::Unpack(names.len()));
                spans.push(span.clone());
            }
            for name in names.iter().rev() {
                program.push(scope.store(name));
                spans.push(span.clone());
            }
        }
        StatementNode::SetProperty { obj, property, value } => {
            compile_expr(&obj, program, spans, &span, scope, pending);
            compile_expr(&value, program, spans, &span, scope, pending);
            program.push(Instruction::SetProperty(property.as_str().into()));
            spans.push(span.clone());
        }
        StatementNode::CompoundAssign { target, operator, value } => {
            // Each form reads the current value, applies the operator, and stores
            // back — evaluating the target expression exactly once.
            match target {
                Expr::Variable(name) => {
                    program.push(scope.load(&name));
                    spans.push(span.clone());
                    compile_expr(&value, program, spans, &span, scope, pending);
                    emit_binary_op(&operator, program, spans, &span);
                    program.push(scope.store(&name));
                    spans.push(span.clone());
                }
                Expr::PropertyAccess { obj, property } => {
                    compile_expr(&obj, program, spans, &span, scope, pending);
                    program.push(Instruction::Dup);
                    spans.push(span.clone());
                    program.push(Instruction::GetProperty(property.clone()));
                    spans.push(span.clone());
                    compile_expr(&value, program, spans, &span, scope, pending);
                    emit_binary_op(&operator, program, spans, &span);
                    program.push(Instruction::SetProperty(property.as_str().into()));
                    spans.push(span.clone());
                }
                Expr::Index { array, index } => {
                    compile_expr(&array, program, spans, &span, scope, pending);
                    compile_expr(&index, program, spans, &span, scope, pending);
                    program.push(Instruction::Dup2);
                    spans.push(span.clone());
                    program.push(Instruction::Index);
                    spans.push(span.clone());
                    compile_expr(&value, program, spans, &span, scope, pending);
                    emit_binary_op(&operator, program, spans, &span);
                    program.push(Instruction::SetIndex);
                    spans.push(span.clone());
                }
                // The parser rejects any other target.
                _ => {}
            }
        }
        StatementNode::SetIndex { target, index, value } => {
            compile_expr(&target, program, spans, &span, scope, pending);
            compile_expr(&index, program, spans, &span, scope, pending);
            compile_expr(&value, program, spans, &span, scope, pending);
            program.push(Instruction::SetIndex);
            spans.push(span.clone());
        }
        StatementNode::IfBlock { condition, body, else_body } => {
            compile_expr(&condition, program, spans, &span, scope, pending);
            let jump_idx = program.len();
            program.push(Instruction::JumpIfFalse(0)); 
            spans.push(span.clone());
            for s in body {
                compile_statement_in(s, program, spans, loops, scope, pending);
            }
            
            if let Some(else_stmts) = else_body {
                let jump_end_idx = program.len();
                program.push(Instruction::Jump(0));
                spans.push(span.clone());
                program[jump_idx] = Instruction::JumpIfFalse(program.len());
                
                for s in else_stmts {
                    compile_statement_in(s, program, spans, loops, scope, pending);
                }
                
                program[jump_end_idx] = Instruction::Jump(program.len());
            } else {
                program[jump_idx] = Instruction::JumpIfFalse(program.len());
            }
        }
        StatementNode::WhileBlock { condition, body } => {
            let start_idx = program.len();
            compile_expr(&condition, program, spans, &span, scope, pending);
            let jump_idx = program.len();
            program.push(Instruction::JumpIfFalse(0));
            spans.push(span.clone());

            loops.enter_loop();
            for s in body {
                compile_statement_in(s, program, spans, loops, scope, pending);
            }
            let ctx = loops.leave_loop();

            // `continue` re-tests the condition.
            for idx in ctx.continues {
                program[idx] = Instruction::Jump(start_idx);
            }
            program.push(Instruction::Jump(start_idx));
            spans.push(span.clone());

            let end = program.len();
            program[jump_idx] = Instruction::JumpIfFalse(end);
            for idx in ctx.breaks {
                program[idx] = Instruction::Jump(end);
            }
        }
        StatementNode::ForBlock { loop_variable, iterable, body } => {
            // `GetIter` + `ForIter` is the whole loop: the iterator holds its own
            // position, so there is no counter to initialise or bump. That is why
            // `continue` below jumps straight to the loop head — the index loop
            // this replaced needed it patched to a separate increment instead, and
            // sending it to the head hung the program.
            compile_expr(&iterable, program, spans, &span, scope, pending);
            program.push(Instruction::GetIter);
            spans.push(span.clone());
            // Parked in a slot rather than left on the stack, so `break` cannot
            // walk out of the loop leaving an orphan operand behind.
            let iter_obj = scope.temp("iter_obj", program.len());
            program.push(iter_obj.store());
            spans.push(span.clone());

            let start_idx = program.len();

            program.push(iter_obj.load());
            spans.push(span.clone());
            let for_iter_idx = program.len();
            program.push(Instruction::ForIter(0));
            spans.push(span.clone());
            program.push(scope.store(&loop_variable));
            spans.push(span.clone());

            loops.enter_loop();
            for s in body {
                compile_statement_in(s, program, spans, loops, scope, pending);
            }
            let ctx = loops.leave_loop();

            for idx in ctx.continues {
                program[idx] = Instruction::Jump(start_idx);
            }

            program.push(Instruction::Jump(start_idx));
            spans.push(span.clone());

            let end = program.len();
            program[for_iter_idx] = Instruction::ForIter(end);
            for idx in ctx.breaks {
                program[idx] = Instruction::Jump(end);
            }
        }
        StatementNode::Match { subject, arms } => {
            // The subject is evaluated once and parked in a slot: every arm tests
            // it, and re-evaluating would run its side effects once per `case`.
            compile_expr(&subject, program, spans, &span, scope, pending);
            let value = scope.temp("match_subject", program.len());
            program.push(value.store());
            spans.push(span.clone());

            // Filled in once the whole `match` has been laid out.
            let mut done = Vec::new();
            for arm in arms {
                let mut fails = Vec::new();
                compile_pattern(
                    &arm.pattern,
                    &value,
                    program,
                    spans,
                    &span,
                    scope,
                    pending,
                    &mut fails,
                );
                // After the pattern, so it can read what the pattern bound.
                if let Some(guard) = &arm.guard {
                    compile_expr(guard, program, spans, &span, scope, pending);
                    fails.push(program.len());
                    program.push(Instruction::JumpIfFalse(0));
                    spans.push(span.clone());
                }

                for s in arm.body {
                    compile_statement_in(s, program, spans, loops, scope, pending);
                }
                // Only the first matching arm runs; there is no fallthrough.
                done.push(program.len());
                program.push(Instruction::Jump(0));
                spans.push(span.clone());

                let next_arm = program.len();
                for idx in fails {
                    patch_jump(program, idx, next_arm);
                }
            }

            let end = program.len();
            for idx in done {
                program[idx] = Instruction::Jump(end);
            }
            // A `match` with no matching arm does nothing, as Python's does.
        }
        StatementNode::Assert(condition, message) => {
            compile_expr(&condition, program, spans, &span, scope, pending);
            let jump_idx = program.len();
            program.push(Instruction::JumpIfTrue(0));
            spans.push(span.clone());
            // An `AssertionError`, as Python raises -- it used to throw the
            // message as a bare string, which no typed `catch` could take. A
            // message that is not a string is rendered, as `AssertionError(x)`
            // does.
            let error = Expr::Call {
                callee: Box::new(Expr::Variable("AssertionError".into())),
                arguments: message.into_iter().collect(),
                keywords: vec![],
            };
            compile_expr(&error, program, spans, &span, scope, pending);
            program.push(Instruction::Throw);
            spans.push(span.clone());
            program[jump_idx] = Instruction::JumpIfTrue(program.len());
        }
        StatementNode::Delete(target) => {
            // The parser guarantees an indexed or sliced target.
            match target {
                Expr::Index { array, index } => {
                    compile_expr(&array, program, spans, &span, scope, pending);
                    compile_expr(&index, program, spans, &span, scope, pending);
                    program.push(Instruction::DeleteIndex);
                    spans.push(span.clone());
                }
                Expr::Slice { array, start, end, step } => {
                    compile_expr(&array, program, spans, &span, scope, pending);
                    compile_slice_bounds(&start, &end, &step, program, spans, &span, scope, pending);
                    program.push(Instruction::DeleteSlice);
                    spans.push(span.clone());
                }
                _ => {}
            }
        }
        StatementNode::SetSlice { target, start, end, step, value } => {
            compile_expr(&target, program, spans, &span, scope, pending);
            compile_slice_bounds(&start, &end, &step, program, spans, &span, scope, pending);
            compile_expr(&value, program, spans, &span, scope, pending);
            program.push(Instruction::SetSlice);
            spans.push(span.clone());
        }
        StatementNode::WithBlock { value, name, body } => {
            // The context value is kept in a temporary so the cleanup can reach
            // it even if the body rebound `name`.
            compile_expr(&value, program, spans, &span, scope, pending);
            let ctx = scope.temp("with_ctx", program.len());
            program.push(ctx.store());
            spans.push(span.clone());

            program.push(ctx.load());
            spans.push(span.clone());
            program.push(Instruction::WithEnter);
            spans.push(span.clone());
            match &name {
                Some(n) => program.push(scope.store(n)),
                None => program.push(Instruction::Pop),
            }
            spans.push(span.clone());

            // Same shape as `try { } finally { }`: NO_CATCH means run the
            // cleanup and keep unwinding, so an error inside the body still
            // releases the resource.
            let setup_idx = program.len();
            program.push(Instruction::SetupTry(0, None)); // patched below
            spans.push(span.clone());

            // Counted as a `try`, so a `break` or `continue` out of the body
            // emits an `ExitTry` that runs `__exit__`. Without it the jump
            // skipped `__exit__` and left the handler live.
            loops.enter_try();
            for s in body {
                compile_statement_in(s, program, spans, loops, scope, pending);
            }
            loops.leave_try();
            program.push(Instruction::ClearTry);
            spans.push(span.clone());

            // The cleanup is a `finally`, entered with a reason; see
            // `compile_finally_entry`.
            let (cleanup_pc, reason) = compile_finally_entry(program, spans, &span, scope);
            program[setup_idx] =
                Instruction::SetupTry(crate::instructions::NO_CATCH, Some(cleanup_pc));
            // WithExit takes the context and the reason, calls `__exit__`, and
            // leaves the reason to act on -- nil if `__exit__` swallowed an
            // error, which `EndFinally` then treats as a normal exit.
            program.push(ctx.load());
            spans.push(span.clone());
            program.push(reason.load());
            spans.push(span.clone());
            program.push(Instruction::WithExit);
            spans.push(span.clone());
            program.push(Instruction::EndFinally);
            spans.push(span.clone());
        }
        StatementNode::Throw(Some(value)) => {
            compile_expr(&value, program, spans, &span, scope, pending);
            program.push(Instruction::Throw);
            spans.push(span.clone());
        }
        StatementNode::Throw(None) => {
            // A bare `raise` re-throws the error the innermost clause caught,
            // read from that clause's own temporary -- so rebinding `e` inside
            // the clause does not change what is re-thrown, as in Python.
            // Outside any clause there is nothing to re-throw.
            match loops.handling.last() {
                Some(caught) => {
                    program.push(caught.load());
                    spans.push(span.clone());
                }
                None => {
                    let error = Expr::Call {
                        callee: Box::new(Expr::Variable("RuntimeError".into())),
                        arguments: vec![Expr::String("No active exception to reraise".into())],
                        keywords: vec![],
                    };
                    compile_expr(&error, program, spans, &span, scope, pending);
                }
            }
            program.push(Instruction::Throw);
            spans.push(span.clone());
        }
        StatementNode::Unsafe { body } => {
            for s in body {
                compile_statement_in(s, program, spans, loops, scope, pending);
            }
        }
        StatementNode::TryCatch { try_body, catches, finally_body } => {
            let setup_idx = program.len();
            program.push(Instruction::SetupTry(0, None)); // patched below
            spans.push(span.clone());

            // The handler is live for the whole try body, so a `break` or
            // `continue` leaving it early has to pop the handler itself.
            loops.enter_try();
            for s in try_body {
                compile_statement_in(s, program, spans, loops, scope, pending);
            }
            loops.leave_try();
            program.push(Instruction::ClearTry);
            spans.push(span.clone());
            let jump_over_catch = program.len();
            program.push(Instruction::Jump(0));
            spans.push(span.clone());

            // The catch target. With no `catch`, this position is never used as
            // one: NO_CATCH tells the VM to run `finally` and keep unwinding.
            let catch_pc = if catches.is_empty() {
                crate::instructions::NO_CATCH
            } else {
                program.len()
            };
            // Entering a `catch` does not discharge the `finally`, so the VM
            // leaves a finally-only handler in place for the clause. It is live
            // for the catch body exactly as the original was for the try body --
            // and has to be cleared before falling through into the cleanup,
            // which is only reachable on the exception path.
            let catch_owes_finally = finally_body.is_some();

            if !catches.is_empty() {
                // The error arrives on the stack. It is parked in a temporary so
                // each clause can test it without consuming it -- a clause that
                // does not match must leave it for the next one, and for the
                // re-throw if none match.
                let error_slot = scope.temp("caught", span.start);
                program.push(error_slot.store());
                spans.push(span.clone());

                let mut done: Vec<usize> = Vec::new();
                for clause in &catches {
                    // A clause with no types is the catch-all: no test at all,
                    // which is also what makes it the only thing that catches a
                    // thrown string.
                    let next_clause = if clause.types.is_empty() {
                        None
                    } else {
                        program.push(error_slot.load());
                        spans.push(span.clone());
                        program.push(Instruction::MatchError(std::rc::Rc::new(
                            clause.types.clone(),
                        )));
                        spans.push(span.clone());
                        let at = program.len();
                        program.push(Instruction::JumpIfFalse(0)); // patched below
                        spans.push(span.clone());
                        Some(at)
                    };

                    program.push(error_slot.load());
                    spans.push(span.clone());
                    program.push(scope.store(&clause.name));
                    spans.push(span.clone());

                    if catch_owes_finally {
                        loops.enter_try();
                    }
                    loops.handling.push(error_slot.clone());
                    for s in clause.body.iter() {
                        compile_statement_in(s.clone(), program, spans, loops, scope, pending);
                    }
                    loops.handling.pop();
                    if catch_owes_finally {
                        loops.leave_try();
                        program.push(Instruction::ClearTry);
                        spans.push(span.clone());
                    }
                    done.push(program.len());
                    program.push(Instruction::Jump(0)); // patched to the end
                    spans.push(span.clone());

                    if let Some(at) = next_clause {
                        program[at] = Instruction::JumpIfFalse(program.len());
                    }
                }

                // Nothing matched. Re-throw, so an error this `try` does not
                // handle keeps travelling instead of being swallowed -- the
                // failure a typed catch would otherwise introduce. The
                // finally-only handler is still installed, so cleanup still runs.
                if catches.iter().all(|c| !c.types.is_empty()) {
                    program.push(error_slot.load());
                    spans.push(span.clone());
                    program.push(Instruction::Throw);
                    spans.push(span.clone());
                }

                let after = program.len();
                for at in done {
                    program[at] = Instruction::Jump(after);
                }
            }

            // Normal and caught paths both fall into `finally`.
            program[jump_over_catch] = Instruction::Jump(program.len());

            match finally_body {
                Some(body) => {
                    let (finally_pc, reason) =
                        compile_finally_entry(program, spans, &span, scope);
                    program[setup_idx] = Instruction::SetupTry(catch_pc, Some(finally_pc));
                    for s in body {
                        compile_statement_in(s, program, spans, loops, scope, pending);
                    }
                    program.push(reason.load());
                    spans.push(span.clone());
                    program.push(Instruction::EndFinally);
                    spans.push(span.clone());
                }
                None => {
                    program[setup_idx] = Instruction::SetupTry(catch_pc, None);
                }
            }
        }
        StatementNode::ExprStatement(expr) => {
            compile_expr(&expr, program, spans, &span, scope, pending);
            program.push(Instruction::Pop);
            spans.push(span.clone());
        }
        StatementNode::Return(expr) => {
            match expr {
                Some(e) => compile_expr(&e, program, spans, &span, scope, pending),
                None => {
                    program.push(Instruction::Push(Value::Nil));
                    spans.push(span.clone());
                }
            }
            program.push(Instruction::Return);
            spans.push(span.clone());
        }
        StatementNode::NestedFunction(def) => {
            // The body is emitted out-of-line later; here we only build the
            // closure value and bind it to the function's name.
            let mangled = format!("{}#{}", def.name, pending.len());

            let enclosing_locals = match scope {
                Scope::Function(fn_scope) => fn_scope.visible_names(),
                Scope::Global => Default::default(),
            };

            let inner_vararg = def.vararg.clone().map(|(n, _)| n);
            let inner_scope = crate::resolver::resolve_function(
                &def.params,
                inner_vararg.as_deref(),
                def.kwarg.as_deref(),
                &def.body,
                &enclosing_locals,
            );

            // Map each free variable to where its cell lives in *this* frame.
            let mut sources = Vec::new();
            for name in inner_scope.captures() {
                let src = match scope {
                    Scope::Function(fn_scope) => {
                        if let Some(slot) = fn_scope.lookup(name) {
                            Some(crate::instructions::CaptureSrc::Cell(slot))
                        } else {
                            fn_scope
                                .capture_index(name)
                                .map(crate::instructions::CaptureSrc::Captured)
                        }
                    }
                    Scope::Global => None,
                };
                if let Some(src) = src {
                    sources.push(src);
                }
            }

            let name = def.name.clone();
            let decorators = def.decorators.clone();
            pending.push(PendingFn {
                mangled: mangled.clone(),
                def: *def,
                enclosing_locals,
            });

            program.push(Instruction::MakeClosure(mangled, sources));
            spans.push(span.clone());
            // A nested `def` binds where it appears, so decorators wrap the
            // closure directly rather than needing a separate rebind statement.
            // Innermost-first, as in Python.
            for decorator in decorators.iter().rev() {
                let dname = match decorator {
                    Expr::Variable(n) => Some(n.as_str()),
                    Expr::Call { callee, .. } => match &**callee {
                        Expr::Variable(n) => Some(n.as_str()),
                        _ => None,
                    },
                    _ => None,
                };
                if matches!(
                    dname,
                    Some(
                        "strict"
                            | "freestanding"
                            | "interrupt"
                            | "export"
                            | "section"
                            | "wasm_export"
                            | "wasm_import"
                            | "packed"
                            | "align"
                    )
                ) {
                    continue;
                }
                compile_expr(decorator, program, spans, &span, scope, pending);
                program.push(Instruction::CallDynamic(Args::Fixed(1), None));
                spans.push(span.clone());
            }
            program.push(scope.store(&name));
            spans.push(span.clone());
        }
        StatementNode::Nonlocal(_) => {
            // Resolved at compile time: the resolver turns these into captures,
            // so assignments already emit StoreCaptured.
        }
        StatementNode::Global(names) => {
            for name in names {
                program.push(Instruction::DeclareGlobal(name));
                spans.push(span.clone());
            }
        }
        StatementNode::Break => {
            emit_loop_jump(program, spans, &span, loops, true);
        }
        StatementNode::Continue => {
            emit_loop_jump(program, spans, &span, loops, false);
        }
        StatementNode::Import { module, name } => {
            program.push(Instruction::Import(module.clone()));
            spans.push(span.clone());
            program.push(scope.store(&name));
            spans.push(span.clone());
        }
        StatementNode::ImportFrom { module, names, members } => {
            // The module is a dict, so each name is an ordinary lookup on it.
            // Only the extracted names are bound; the module itself is not.
            program.push(Instruction::Import(module.clone()));
            spans.push(span.clone());
            for (name, member) in names.iter().zip(&members) {
                program.push(Instruction::ImportMember(module.clone(), member.clone()));
                spans.push(span.clone());
                program.push(scope.store(name));
                spans.push(span.clone());
            }
            program.push(Instruction::Pop);
            spans.push(span.clone());
        }
    }
}

fn fold_expr(expr: &Expr) -> Option<Value> {
    match expr {
        Expr::Int(n) => Some(Value::Int(*n)),
        Expr::Float(f) => Some(Value::Float(*f)),
        Expr::Bool(b) => Some(Value::Bool(*b)),
        Expr::Nil => Some(Value::Nil),
        Expr::BinaryOp { left, operator, right } => {
            let l = fold_expr(left)?;
            let r = fold_expr(right)?;
            // Only fold operations that cannot panic here and that are guaranteed
            // to agree with the VM. Division, modulo, and pow are deliberately
            // left to runtime so their error and sign semantics live in one place.
            match (l, operator, r) {
                (Value::Int(a), Operator::Add, Value::Int(b)) => a.checked_add(b).map(Value::Int),
                (Value::Int(a), Operator::Sub, Value::Int(b)) => a.checked_sub(b).map(Value::Int),
                (Value::Int(a), Operator::Mul, Value::Int(b)) => a.checked_mul(b).map(Value::Int),
                (Value::Float(a), Operator::Add, Value::Float(b)) => Some(Value::Float(a + b)),
                (Value::Float(a), Operator::Sub, Value::Float(b)) => Some(Value::Float(a - b)),
                (Value::Float(a), Operator::Mul, Value::Float(b)) => Some(Value::Float(a * b)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Emit the entry to a `finally` block (or a `with` cleanup) and return its
/// address, which is the `SetupTry` target, plus the temporary holding the
/// reason it was entered.
///
/// A `finally` is reached four ways — falling out of the `try`, an error, a
/// `return`, or a `break`/`continue` — and at its end has to carry on with
/// whichever it was. The reason arrives on the stack (`Nil` for the fallthrough,
/// pushed right here; a marker the VM pushes for the others) and is parked in a
/// temporary of **this** `try` statement until the matching `EndFinally`.
///
/// Per-statement storage is the point. The reason used to live in one VM-wide
/// field (and two per-frame ones), so any `try`/`finally` run *inside* a
/// `finally` — directly, or in a function it called — overwrote the outer one's:
/// an exception in flight was silently dropped and execution carried on after
/// the `try` as if nothing had been raised. A temporary belongs to one statement
/// in one frame activation, so nesting cannot reach it, a `break` out of the
/// cleanup cannot leave it stale for someone else, and it travels with a
/// suspended generator's frame.
fn compile_finally_entry(
    program: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    span: &std::ops::Range<usize>,
    scope: &mut Scope,
) -> (usize, Temp) {
    let reason = scope.temp("finally", program.len());
    program.push(Instruction::Push(Value::Nil));
    spans.push(span.clone());
    let finally_pc = program.len();
    program.push(reason.store());
    spans.push(span.clone());
    (finally_pc, reason)
}

pub fn compile_expr(
    expr: &Expr,
    program: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    current_span: &std::ops::Range<usize>,
    scope: &mut Scope,
    pending: &mut Vec<PendingFn>,
) {
    match expr {
        Expr::Lambda { .. } => {
            unreachable!("the parser hoists every lambda into a nested def (lambda.rs)")
        }
        // `a?.b.c(x)`. Rewritten, not jumped out of: the receiver of the
        // first `?.` evaluated goes into its hidden temp, and the rest of the
        // chain runs only if that is not nil -- with the receiver read back
        // from the temp, so it is evaluated once and before anything after it.
        // A call's arguments are compiled before its callee, so jumping out of
        // the middle of a chain would leave them on the stack.
        Expr::OptionalChain(inner) => {
            let mut rest = (**inner).clone();
            let Some((value, temp)) = take_first_nil_check(&mut rest) else {
                compile_expr(inner, program, spans, current_span, scope, pending);
                return;
            };
            compile_expr(&value, program, spans, current_span, scope, pending);
            for inst in [
                scope.store(&temp),
                scope.load(&temp),
                Instruction::Push(Value::Nil),
                Instruction::Identical,
            ] {
                program.push(inst);
                spans.push(current_span.clone());
            }
            let to_nil = program.len();
            program.push(Instruction::JumpIfTrue(0));
            spans.push(current_span.clone());
            // Any further `?.` in the rest is handled the same way.
            let rest = Expr::OptionalChain(Box::new(rest));
            compile_expr(&rest, program, spans, current_span, scope, pending);
            let to_end = program.len();
            program.push(Instruction::Jump(0));
            spans.push(current_span.clone());
            program[to_nil] = Instruction::JumpIfTrue(program.len());
            program.push(Instruction::Push(Value::Nil));
            spans.push(current_span.clone());
            program[to_end] = Instruction::Jump(program.len());
        }
        // Only ever inside an `OptionalChain`, which replaces it before
        // compiling; on its own it is just its value.
        Expr::NilCheck { value, .. } => {
            compile_expr(value, program, spans, current_span, scope, pending)
        }
        Expr::Int(n) => {
            program.push(Instruction::Push(Value::Int(*n)));
            spans.push(current_span.clone());
        }
        Expr::BigInt(text) => {
            program.push(Instruction::Push(big_literal(text)));
            spans.push(current_span.clone());
        }
        Expr::Float(f) => {
            program.push(Instruction::Push(Value::Float(*f)));
            spans.push(current_span.clone());
        }
        Expr::String(s) => {
            program.push(Instruction::Push(Value::Str(crate::text::Text::from(s.clone()))));
            spans.push(current_span.clone());
        }
        Expr::Bytes(b) => {
            program.push(Instruction::Push(Value::Bytes(std::rc::Rc::new(b.clone()))));
            spans.push(current_span.clone());
        }
        Expr::Bool(b) => {
            program.push(Instruction::Push(Value::Bool(*b)));
            spans.push(current_span.clone());
        }
        Expr::Nil => {
            program.push(Instruction::Push(Value::Nil));
            spans.push(current_span.clone());
        }
        Expr::Yield(value) => {
            compile_expr(value, program, spans, current_span, scope, pending);
            program.push(Instruction::Yield);
            spans.push(current_span.clone());
        }
        // The same instruction a generator's `yield` emits: the coroutine hands
        // the awaited thing to whatever is driving it, and resumes with the
        // answer. What differs is only who is driving -- an event loop rather
        // than a `for` -- so no second suspension mechanism is needed.
        Expr::Await(value) => {
            compile_expr(value, program, spans, current_span, scope, pending);
            program.push(Instruction::Yield);
            spans.push(current_span.clone());
        }
        Expr::YieldFrom(source) => {
            // Delegation is a loop around `SendIter` + `Yield`:
            //
            //          <source>; GetIter; StoreLocal sub
            //          Push Nil                  ; the first value sent inward
            //   start: LoadLocal sub
            //          SendIter(end)             ; pops [sent, sub]; pushes the next
            //                                    ; value, or the sub's return value
            //                                    ; and jumps to `end`
            //          Yield                     ; hands it on; resuming pushes what
            //                                    ; the caller sent
            //          Jump start
            //   end:                             ; the sub's return value is here
            //
            // The stack holds exactly one value — whatever is to be sent inward — at
            // `start` on every pass, and one value at `end`, which is what makes this
            // usable as an expression: `total = yield from inner()`.
            compile_expr(source, program, spans, current_span, scope, pending);
            program.push(Instruction::GetIter);
            spans.push(current_span.clone());
            // Parked in a slot for the same reason the `for` iterator is: an operand
            // left on the stack across a `Yield` would be saved and restored with the
            // frame, which works, but nothing may jump out of this loop and it costs
            // a slot either way.
            let sub = scope.temp("yield_from", program.len());
            program.push(sub.store());
            spans.push(current_span.clone());
            // Nothing has been sent in yet on the first pass, as in Python.
            program.push(Instruction::Push(Value::Nil));
            spans.push(current_span.clone());

            let start = program.len();
            program.push(sub.load());
            spans.push(current_span.clone());
            let send_idx = program.len();
            program.push(Instruction::SendIter(0));
            spans.push(current_span.clone());
            program.push(Instruction::Yield);
            spans.push(current_span.clone());
            program.push(Instruction::Jump(start));
            spans.push(current_span.clone());

            program[send_idx] = Instruction::SendIter(program.len());
        }
        // The parser only builds one inside a call's argument list, where
        // `compile_spread_arguments` consumes it before reaching here. Anywhere
        // else it is unreachable, and an `unreachable!` would abort the process
        // rather than report — so it pushes nil and says nothing, matching how
        // every other impossible shape is handled.
        Expr::Spread { value, .. } => {
            compile_expr(value, program, spans, current_span, scope, pending);
        }
        Expr::Variable(name) => {
            program.push(scope.load(name));
            spans.push(current_span.clone());
        }
        Expr::Walrus { name, value } => {
            compile_expr(value, program, spans, current_span, scope, pending);
            program.push(Instruction::Dup);
            spans.push(current_span.clone());
            program.push(scope.store(name));
            spans.push(current_span.clone());
        }
        // `[*a, b]` builds exactly as a call's spread argument list does.
        Expr::List(exprs) if exprs.iter().any(|e| matches!(e, Expr::Spread { .. })) => {
            compile_spread_arguments(exprs, program, spans, current_span, scope, pending);
        }
        Expr::List(exprs) => {
            let count = exprs.len();
            for e in exprs {
                compile_expr(e, program, spans, current_span, scope, pending);
            }
            program.push(Instruction::MakeList(count));
            spans.push(current_span.clone());
        }
        Expr::Tuple(exprs) => {
            let count = exprs.len();
            for e in exprs {
                compile_expr(e, program, spans, current_span, scope, pending);
            }
            program.push(Instruction::MakeTuple(count));
            spans.push(current_span.clone());
        }
        Expr::Compare { first, rest } => {
            compile_expr(first, program, spans, current_span, scope, pending);

            // A single comparison needs none of the chaining machinery.
            if rest.len() == 1 {
                let (operator, right) = &rest[0];
                compile_expr(right, program, spans, current_span, scope, pending);
                emit_binary_op(operator, program, spans, current_span);
                return;
            }

            // `a < b < c` becomes `a < b and b < c`. Each middle operand is
            // stashed in a hidden local so it is evaluated exactly once, while
            // operands are still evaluated strictly left to right.
            let mut short_circuits = Vec::new();
            let last = rest.len() - 1;
            for (i, (operator, right)) in rest.iter().enumerate() {
                compile_expr(right, program, spans, current_span, scope, pending);

                let saved = if i < last {
                    let temp = scope.temp("cmp", program.len());
                    program.push(Instruction::Dup);
                    spans.push(current_span.clone());
                    program.push(temp.store());
                    spans.push(current_span.clone());
                    Some(temp)
                } else {
                    None
                };

                emit_binary_op(operator, program, spans, current_span);

                if let Some(temp) = saved {
                    // Keep the result if it is false; otherwise drop it and make
                    // this operand the left side of the next comparison.
                    program.push(Instruction::Dup);
                    spans.push(current_span.clone());
                    short_circuits.push(program.len());
                    program.push(Instruction::JumpIfFalse(0));
                    spans.push(current_span.clone());
                    program.push(Instruction::Pop);
                    spans.push(current_span.clone());
                    program.push(temp.load());
                    spans.push(current_span.clone());
                }
            }

            let end = program.len();
            for idx in short_circuits {
                program[idx] = Instruction::JumpIfFalse(end);
            }
        }
        Expr::Conditional { condition, then_val, else_val } => {
            compile_expr(condition, program, spans, current_span, scope, pending);
            let jump_to_else = program.len();
            program.push(Instruction::JumpIfFalse(0));
            spans.push(current_span.clone());

            compile_expr(then_val, program, spans, current_span, scope, pending);
            let jump_to_end = program.len();
            program.push(Instruction::Jump(0));
            spans.push(current_span.clone());

            program[jump_to_else] = Instruction::JumpIfFalse(program.len());
            compile_expr(else_val, program, spans, current_span, scope, pending);
            program[jump_to_end] = Instruction::Jump(program.len());
        }
        Expr::Dict(pairs) => {
            let count = pairs.len();
            for (k, v) in pairs {
                compile_expr(k, program, spans, current_span, scope, pending);
                compile_expr(v, program, spans, current_span, scope, pending);
            }
            program.push(Instruction::MakeDict(count));
            spans.push(current_span.clone());
        }
        Expr::Index { array, index } => {
            compile_expr(array, program, spans, current_span, scope, pending);
            compile_expr(index, program, spans, current_span, scope, pending);
            program.push(Instruction::Index);
            spans.push(current_span.clone());
        }
        Expr::Set(items) => {
            for item in items {
                compile_expr(item, program, spans, current_span, scope, pending);
            }
            program.push(Instruction::MakeSet(items.len()));
            spans.push(current_span.clone());
        }
        Expr::Comprehension { kind, element, value, variable, unpack, iterable, condition } => {
            // Emitted using the same iterator protocol (`GetIter` + `ForIter`)
            // that `for` loops use, so comprehensions work over generators, sets,
            // dicts, ranges, and any iterable object.
            macro_rules! emit {
                ($inst:expr) => {{
                    program.push($inst);
                    spans.push(current_span.clone());
                }};
            }

            match kind {
                crate::ast::CompKind::Dict => emit!(Instruction::MakeDict(0)),
                crate::ast::CompKind::Generator => {
                    unreachable!("the parser hoists every generator expression (lambda.rs)")
                }
                _ => emit!(Instruction::MakeList(0)),
            }
            let acc = scope.temp("comp_acc", program.len());
            emit!(acc.store());

            compile_expr(iterable, program, spans, current_span, scope, pending);
            emit!(Instruction::GetIter);
            let iter_obj = scope.temp("comp_iter", program.len());
            emit!(iter_obj.store());

            let start = program.len();
            emit!(iter_obj.load());
            let for_iter_idx = program.len();
            emit!(Instruction::ForIter(0));
            if unpack.is_empty() {
                emit!(scope.store(variable));
            } else {
                // `for a, (b, c) in rows`: what `a, b = item` compiles to,
                // one `Unpack` per level. Stores pop the last element first,
                // so a group is unpacked when its turn comes off the stack.
                fn store_targets(
                    targets: &[crate::ast::Target],
                    program: &mut Vec<Instruction>,
                    spans: &mut Vec<std::ops::Range<usize>>,
                    span: &std::ops::Range<usize>,
                    scope: &mut Scope,
                ) {
                    program.push(Instruction::Unpack(targets.len()));
                    spans.push(span.clone());
                    for target in targets.iter().rev() {
                        match target {
                            crate::ast::Target::Name(name) => {
                                program.push(scope.store(name));
                                spans.push(span.clone());
                            }
                            crate::ast::Target::Tuple(inner) => {
                                store_targets(inner, program, spans, span, scope)
                            }
                        }
                    }
                }
                store_targets(unpack, program, spans, current_span, scope);
            }

            // A failed condition skips straight to the next iteration, so the
            // element expression is never evaluated for it.
            let skip_jump = condition.as_ref().map(|cond| {
                compile_expr(cond, program, spans, current_span, scope, pending);
                let at = program.len();
                program.push(Instruction::JumpIfFalse(0));
                spans.push(current_span.clone());
                at
            });

            program.push(acc.load());
            spans.push(current_span.clone());
            compile_expr(element, program, spans, current_span, scope, pending);
            match (kind, value) {
                (crate::ast::CompKind::Dict, Some(v)) => {
                    compile_expr(v, program, spans, current_span, scope, pending);
                    program.push(Instruction::InsertInto);
                    spans.push(current_span.clone());
                }
                _ => {
                    program.push(Instruction::AppendTo);
                    spans.push(current_span.clone());
                }
            }

            if let Some(at) = skip_jump {
                program[at] = Instruction::JumpIfFalse(start);
            }
            program.push(Instruction::Jump(start));
            spans.push(current_span.clone());

            let end = program.len();
            program[for_iter_idx] = Instruction::ForIter(end);

            program.push(acc.load());
            spans.push(current_span.clone());
            if matches!(kind, crate::ast::CompKind::Set) {
                program.push(Instruction::ToSet);
                spans.push(current_span.clone());
            }
        }
        Expr::Slice { array, start, end, step } => {
            compile_expr(array, program, spans, current_span, scope, pending);
            compile_slice_bounds(start, end, step, program, spans, current_span, scope, pending);
            program.push(Instruction::Slice);
            spans.push(current_span.clone());
        }
        Expr::AddressOf { .. } => {
            compile_expr(&Expr::Nil, program, spans, current_span, scope, pending);
        }
        Expr::Cast { value, .. } => {
            compile_expr(value, program, spans, current_span, scope, pending);
        }
        Expr::UnaryOp { operator, operand } => {
            compile_expr(operand, program, spans, current_span, scope, pending);
            match operator {
                Operator::Not => {
                    program.push(Instruction::Not);
                    spans.push(current_span.clone());
                }
                Operator::Neg => {
                    program.push(Instruction::Neg);
                    spans.push(current_span.clone());
                }
                Operator::BitNot => {
                    program.push(Instruction::BitNot);
                    spans.push(current_span.clone());
                }
                _ => {}
            }
        }
        Expr::Instantiate { class_name, arguments, keywords } => {
            // `new P(*args)` goes through the callable-class path instead, which
            // `P(*args)` already uses. `Instantiate` bakes its operand count into
            // the instruction, and both routes converge on `new_instance`, so
            // this costs a global load and changes nothing about the result.
            if arguments.iter().any(|a| matches!(a, Expr::Spread { .. })) {
                let kw_map = arguments.iter().find_map(|a| match a {
                    Expr::Spread { value, map: true } => Some(value),
                    _ => None,
                });
                compile_spread_arguments(arguments, program, spans, current_span, scope, pending);
                for (_, value) in keywords {
                    compile_expr(value, program, spans, current_span, scope, pending);
                }
                if let Some(map) = kw_map {
                    compile_expr(map, program, spans, current_span, scope, pending);
                }
                program.push(scope.load(class_name));
                spans.push(current_span.clone());
                let how = if kw_map.is_some() {
                    Args::SpreadMap(keywords.len())
                } else {
                    Args::Spread(keywords.len())
                };
                program.push(Instruction::CallDynamic(how, keyword_names(keywords)));
                spans.push(current_span.clone());
                return;
            }
            for arg in arguments {
                compile_expr(arg, program, spans, current_span, scope, pending);
            }
            for (_, value) in keywords {
                compile_expr(value, program, spans, current_span, scope, pending);
            }
            program.push(Instruction::Instantiate(
                class_name.clone(),
                arguments.len() + keywords.len(),
                keyword_names(keywords),
            ));
            spans.push(current_span.clone());
        }
        Expr::BinaryOp { left, operator, right } => {
            if let Some(val) = fold_expr(expr) {
                program.push(Instruction::Push(val));
                spans.push(current_span.clone());
                return;
            }
            // `a ?? b`: keep `a` unless it is nil. Short-circuits like `or`,
            // testing for nil rather than for falsiness.
            if matches!(operator, Operator::Coalesce) {
                compile_expr(left, program, spans, current_span, scope, pending);
                for inst in [Instruction::Dup, Instruction::Push(Value::Nil), Instruction::Identical] {
                    program.push(inst);
                    spans.push(current_span.clone());
                }
                let keep = program.len();
                program.push(Instruction::JumpIfFalse(0));
                spans.push(current_span.clone());
                program.push(Instruction::Pop);
                spans.push(current_span.clone());
                compile_expr(right, program, spans, current_span, scope, pending);
                program[keep] = Instruction::JumpIfFalse(program.len());
                return;
            }
            // `and` / `or` short-circuit, so they compile to jumps rather than to
            // a stack op that would force both sides to be evaluated.
            if matches!(operator, Operator::And | Operator::Or) {
                compile_expr(left, program, spans, current_span, scope, pending);
                // Duplicate the left value so it can survive as the result.
                program.push(Instruction::Dup);
                spans.push(current_span.clone());

                let jump_idx = program.len();
                match operator {
                    Operator::And => program.push(Instruction::JumpIfFalse(0)),
                    _ => program.push(Instruction::JumpIfTrue(0)),
                }
                spans.push(current_span.clone());

                // Left decided nothing: drop it and let the right side be the value.
                program.push(Instruction::Pop);
                spans.push(current_span.clone());
                compile_expr(right, program, spans, current_span, scope, pending);

                let target = program.len();
                program[jump_idx] = match operator {
                    Operator::And => Instruction::JumpIfFalse(target),
                    _ => Instruction::JumpIfTrue(target),
                };
                return;
            }
            compile_expr(left, program, spans, current_span, scope, pending);
            compile_expr(right, program, spans, current_span, scope, pending);
            emit_binary_op(operator, program, spans, current_span);
        }
        // `super.method` resolves against the parent class rather than against a
        // value, so `super` itself is never evaluated as an operand.
        Expr::PropertyAccess { obj, property } if matches!(**obj, Expr::Super) => {
            program.push(Instruction::LoadSuperMethod(property.clone()));
            spans.push(current_span.clone());
        }
        Expr::Super => {
            // Bare `super` outside a property access has no meaning; the empty
            // method name makes the VM report that.
            program.push(Instruction::LoadSuperMethod(String::new()));
            spans.push(current_span.clone());
        }
        Expr::PropertyAccess { obj, property } => {
            compile_expr(obj, program, spans, current_span, scope, pending);
            program.push(Instruction::GetProperty(property.clone()));
            spans.push(current_span.clone());
        }
        Expr::Call { callee, arguments, keywords } => {
            // A few builtins compile to dedicated instructions. None can accept a
            // keyword, and none applies if the name is bound locally — otherwise
            // a parameter called `str` would be ignored in favour of the builtin.
            let builtin = match &**callee {
                Expr::Variable(name) if keywords.is_empty() && !scope.shadows(name) => {
                    Some(name.as_str())
                }
                _ => None,
            };

            // `print` and `str` used to be special-cased here, wrapping each
            // argument in a dedicated `Instruction::Str` so a class's `__str__`
            // could run. Both are `NativeVm` builtins now (see callbacks.rs) and
            // need no help from the compiler: they reach the VM themselves, so
            // `__str__` works on a nested object and through `map(str, xs)` too.

            let spreads = arguments.iter().any(|a| matches!(a, Expr::Spread { .. }));
            // The parser guarantees `**d` is written last, so there is at most
            // one and it is the final argument.
            let kw_map = arguments
                .iter()
                .find_map(|a| match a {
                    Expr::Spread { value, map: true } => Some(value),
                    _ => None,
                });

            // Positional operands first, then the named ones in source order —
            // `keyword_names` labels exactly that trailing run.
            if spreads {
                compile_spread_arguments(arguments, program, spans, current_span, scope, pending);
            } else {
                for arg in arguments {
                    compile_expr(arg, program, spans, current_span, scope, pending);
                }
            }
            for (_, value) in keywords {
                compile_expr(value, program, spans, current_span, scope, pending);
            }
            // Pushed above the literal keyword values, so the VM pops it first.
            if let Some(map) = kw_map {
                compile_expr(map, program, spans, current_span, scope, pending);
            }
            let how = match (spreads, kw_map.is_some()) {
                (_, true) => Args::SpreadMap(keywords.len()),
                (true, false) => Args::Spread(keywords.len()),
                (false, false) => Args::Fixed(arguments.len() + keywords.len()),
            };

            if builtin == Some("len") && arguments.len() == 1 && !spreads {
                program.push(Instruction::Len);
                spans.push(current_span.clone());
                return;
            }
            // `obj.name(args)`, positionally: `CallMethod` stands in for the
            // attribute read and may make the call itself (see the instruction).
            // `super.m(..)` resolves differently and keeps its own path.
            if let Expr::PropertyAccess { obj, property } = &**callee {
                if !matches!(**obj, Expr::Super) && !spreads && kw_map.is_none() && keywords.is_empty() {
                    compile_expr(obj, program, spans, current_span, scope, pending);
                    program.push(Instruction::CallMethod(property.clone(), arguments.len()));
                    spans.push(current_span.clone());
                    program.push(Instruction::CallDynamic(how, None));
                    spans.push(current_span.clone());
                    return;
                }
            }
            compile_expr(callee, program, spans, current_span, scope, pending);
            program.push(Instruction::CallDynamic(how, keyword_names(keywords)));
            spans.push(current_span.clone());
        }
    }
}

/// The first `?.` receiver a chain evaluates -- the deepest along its spine --
/// replaced by a read of its hidden temp. Returns the receiver and the temp.
fn take_first_nil_check(expr: &mut Expr) -> Option<(Expr, String)> {
    let child: &mut Expr = match expr {
        Expr::PropertyAccess { obj, .. } => obj,
        Expr::Call { callee, .. } => callee,
        Expr::Index { array, .. } => array,
        Expr::Slice { array, .. } => array,
        // `a?.b?.c`: the inner `?.` sits inside the outer one's receiver, and
        // is evaluated first.
        Expr::NilCheck { value, .. } => value,
        _ => return None,
    };
    if let Some(found) = take_first_nil_check(child) {
        return Some(found);
    }
    if let Expr::NilCheck { value, temp } = child {
        let found = ((**value).clone(), temp.clone());
        *child = Expr::Variable(temp.clone());
        return Some(found);
    }
    None
}

/// Leave the positional arguments of a call that spreads as a single list.
///
/// Runs of ordinary arguments become one `MakeList` each and every `*xs` becomes
/// a `ToList`, folded together with the `Add` that already concatenates lists.
/// `ToList` is what makes `f(*some_tuple)` and `f(*a_set)` work, and it also
/// copies, so a spread list cannot be aliased into the callee's arguments.
fn compile_spread_arguments(
    arguments: &[Expr],
    program: &mut Vec<Instruction>,
    spans: &mut Vec<std::ops::Range<usize>>,
    current_span: &std::ops::Range<usize>,
    scope: &mut Scope,
    pending: &mut Vec<PendingFn>,
) {
    let mut segments = 0usize;
    let mut run = 0usize;

    // Close a run of ordinary arguments, then fold it onto what came before.
    fn flush(
        run: &mut usize,
        segments: &mut usize,
        program: &mut Vec<Instruction>,
        spans: &mut Vec<std::ops::Range<usize>>,
        current_span: &std::ops::Range<usize>,
    ) {
        if *run == 0 {
            return;
        }
        program.push(Instruction::MakeList(*run));
        spans.push(current_span.clone());
        *run = 0;
        *segments += 1;
        if *segments > 1 {
            program.push(Instruction::Add);
            spans.push(current_span.clone());
            *segments = 1;
        }
    }

    for arg in arguments {
        match arg {
            // `**d` is compiled by the caller, after the keyword values.
            Expr::Spread { map: true, .. } => {}
            Expr::Spread { value: inner, map: false } => {
                flush(&mut run, &mut segments, program, spans, current_span);
                compile_expr(inner, program, spans, current_span, scope, pending);
                program.push(Instruction::ToList);
                spans.push(current_span.clone());
                segments += 1;
                if segments > 1 {
                    program.push(Instruction::Add);
                    spans.push(current_span.clone());
                    segments = 1;
                }
            }
            other => {
                compile_expr(other, program, spans, current_span, scope, pending);
                run += 1;
            }
        }
    }
    flush(&mut run, &mut segments, program, spans, current_span);

    // `f(*xs)` with nothing else still has to leave exactly one list.
    if segments == 0 {
        program.push(Instruction::MakeList(0));
        spans.push(current_span.clone());
    }
}

#[cfg(test)]
mod decorator_tests {
    use super::*;

    fn named(name: &str) -> Expr {
        Expr::Variable(name.to_string())
    }

    fn setter_of(name: &str) -> Expr {
        Expr::PropertyAccess {
            obj: Box::new(named(name)),
            property: "setter".to_string(),
        }
    }

    #[test]
    fn the_four_declarative_decorators_are_recognised() {
        assert_eq!(
            classify_method_decorator(&named("property"), "area"),
            Ok(DecoratorRole::Kind(MethodKind::Property))
        );
        assert_eq!(
            classify_method_decorator(&named("staticmethod"), "describe"),
            Ok(DecoratorRole::Kind(MethodKind::Static))
        );
        assert_eq!(
            classify_method_decorator(&named("classmethod"), "square"),
            Ok(DecoratorRole::Kind(MethodKind::Class))
        );
        assert_eq!(
            classify_method_decorator(&setter_of("area"), "area"),
            Ok(DecoratorRole::Setter)
        );
    }

    #[test]
    fn a_wrapping_decorator_is_refused_rather_than_ignored() {
        // Silently dropping it would change what the program means with no
        // diagnostic, which is the failure mode this whole check exists to avoid.
        let err = classify_method_decorator(&named("memoize"), "compute").unwrap_err();
        assert!(err.contains("'@memoize' cannot be applied"), "{}", err);
        assert!(err.contains("@property"), "the message must list what does work");
    }

    #[test]
    fn a_decorator_that_is_a_call_is_refused() {
        // `@make(2)` is a factory: it has to *run* to produce the decorator, which
        // is exactly what there is no class-definition step to do.
        let err = classify_method_decorator(
            &Expr::Call {
                callee: Box::new(named("make")),
                arguments: vec![Expr::Int(2)],
                keywords: Vec::new(),
            },
            "m",
        )
        .unwrap_err();
        assert!(err.contains("unsupported decorator on method 'm'"), "{}", err);
    }

    #[test]
    fn a_setter_must_name_the_method_it_decorates() {
        // `@width.setter def height(...)` would otherwise register a setter for a
        // property it has nothing to do with.
        let err = classify_method_decorator(&setter_of("width"), "height").unwrap_err();
        assert!(err.contains("must decorate a method named 'width'"), "{}", err);
    }

    #[test]
    fn the_setter_suffix_cannot_be_written_in_source() {
        // What keeps `Class.area#setter` from colliding with a real method: `#`
        // starts a comment, so no identifier can contain it.
        assert!(SETTER_SUFFIX.starts_with('#'));
    }
}
