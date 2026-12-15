//! `@dataclass`, applied when the program is parsed.
//!
//! Classes are built at compile time, so no decorator can run on one. But a
//! dataclass needs nothing at run time: it is a class whose `__init__`,
//! `__repr__`, and `__eq__` are written from its annotated fields, and writing
//! them is a transformation of the syntax tree. That is all this is -- the
//! methods it adds are ordinary methods, checked, compiled, and inherited like
//! any the author wrote.
//!
//! Every other class decorator is refused here, with the reason, rather than
//! dropped: a decorator that silently did nothing would change what the program
//! means with no diagnostic.

use crate::ast::{BlazeType, ClassDef, Expr, FunctionDef, Operator, Param, Program, Statement, StatementNode};
use std::collections::HashMap;
use std::ops::Range;

/// What `@dataclass(...)` asked for. The defaults are Python's.
struct Options {
    init: bool,
    repr: bool,
    eq: bool,
    order: bool,
    frozen: bool,
}

/// One field, in declaration order: its name and default, if any.
#[derive(Clone)]
struct Field {
    name: String,
    default: Default,
}

#[derive(Clone)]
enum Default {
    Required,
    /// A constant, which can be the parameter's own default.
    Constant(Expr),
    /// Anything evaluated per instance: a non-constant expression, or
    /// `field(default_factory=f)`, which is `f()`. The parameter defaults to
    /// nil and the body computes it.
    PerInstance(Expr),
}

/// The decorator's name, through a module or a call: `dataclass`,
/// `dataclasses.dataclass`, `dataclass(frozen=True)`.
fn decorator_name(decorator: &Expr) -> Option<&str> {
    match decorator {
        Expr::Variable(name) => Some(name),
        Expr::PropertyAccess { property, .. } => Some(property),
        Expr::Call { callee, .. } => decorator_name(callee),
        _ => None,
    }
}

fn options_of(decorator: &Expr) -> Result<Options, String> {
    let mut options = Options { init: true, repr: true, eq: true, order: false, frozen: false };
    if let Expr::Call { keywords, arguments, .. } = decorator {
        if !arguments.is_empty() {
            return Err("@dataclass takes only keyword arguments".into());
        }
        for (name, value) in keywords {
            let Expr::Bool(on) = value else {
                return Err(format!("@dataclass({}=...) must be true or false", name));
            };
            match name.as_str() {
                "init" => options.init = *on,
                "repr" => options.repr = *on,
                "eq" => options.eq = *on,
                "order" => options.order = *on,
                "frozen" => options.frozen = *on,
                // Layout and matching hints with nothing to change here.
                "unsafe_hash" | "kw_only" | "slots" | "match_args" | "weakref_slot" => {}
                other => return Err(format!("@dataclass has no option '{}'", other)),
            }
        }
    }
    if options.order && !options.eq {
        return Err("@dataclass(order=True) needs eq".into());
    }
    Ok(options)
}

/// A field's default, read from what follows its annotation.
fn default_of(value: Option<&Expr>) -> Default {
    let Some(value) = value else { return Default::Required };
    // `field(default=x)` and `field(default_factory=f)`.
    if let Expr::Call { callee, keywords, .. } = value {
        if matches!(decorator_name(callee), Some("field")) {
            for (name, given) in keywords {
                match name.as_str() {
                    "default" => return default_of(Some(given)),
                    "default_factory" => {
                        return Default::PerInstance(Expr::Call {
                            callee: Box::new(given.clone()),
                            arguments: Vec::new(),
                            keywords: Vec::new(),
                        })
                    }
                    _ => {}
                }
            }
            return Default::Required;
        }
    }
    if crate::compiler::const_value(value).is_some() {
        Default::Constant(value.clone())
    } else {
        Default::PerInstance(value.clone())
    }
}

fn var(name: &str) -> Expr {
    Expr::Variable(name.to_string())
}

fn attr(obj: &str, name: &str) -> Expr {
    Expr::PropertyAccess { obj: Box::new(var(obj)), property: name.to_string() }
}

fn call(function: &str, arguments: Vec<Expr>) -> Expr {
    Expr::Call { callee: Box::new(var(function)), arguments, keywords: Vec::new() }
}

fn compare(left: Expr, op: Operator, right: Expr) -> Expr {
    Expr::Compare { first: Box::new(left), rest: vec![(op, right)] }
}

fn stmt(node: StatementNode, span: &Range<usize>) -> Statement {
    Statement { node, span: span.clone() }
}

/// `(self.a, self.b)`, the tuple a dataclass compares and hashes by.
fn fields_tuple(owner: &str, fields: &[Field]) -> Expr {
    Expr::Tuple(fields.iter().map(|f| attr(owner, &f.name)).collect())
}

fn method(name: &str, params: &[&str], body: Vec<Statement>, span: &Range<usize>) -> FunctionDef {
    FunctionDef {
        name: name.to_string(),
        decorators: Vec::new(),
        params: params
            .iter()
            .map(|p| Param { name: p.to_string(), ty: BlazeType::Any, default: None })
            .collect(),
        kwonly: 0,
        vararg: None,
        kwarg: None,
        return_type: None,
        body,
        is_async: false,
        span: span.clone(),
    }
}

fn init_method(class: &ClassDef, fields: &[Field], has_post_init: bool) -> FunctionDef {
    let span = &class.span;
    let mut params = vec![Param { name: "self".into(), ty: BlazeType::Any, default: None }];
    let mut body = Vec::new();
    for field in fields {
        let (default, value) = match &field.default {
            Default::Required => (None, var(&field.name)),
            Default::Constant(c) => (Some(c.clone()), var(&field.name)),
            // `x if x is not nil else <default>`
            Default::PerInstance(e) => (
                Some(Expr::Nil),
                Expr::Conditional {
                    condition: Box::new(compare(var(&field.name), Operator::IsNot, Expr::Nil)),
                    then_val: Box::new(var(&field.name)),
                    else_val: Box::new(e.clone()),
                },
            ),
        };
        let ty = class
            .annotated
            .iter()
            .find(|(n, _, _)| *n == field.name)
            .map(|(_, t, _)| t.clone())
            .unwrap_or(BlazeType::Any);
        // A per-instance default makes the parameter optional, so its type
        // has to admit the nil that marks "not given".
        let ty = if matches!(field.default, Default::PerInstance(_)) { BlazeType::optional(ty) } else { ty };
        params.push(Param { name: field.name.clone(), ty, default });
        body.push(stmt(
            StatementNode::SetProperty { obj: var("self"), property: field.name.clone(), value },
            span,
        ));
    }
    if has_post_init {
        body.push(stmt(
            StatementNode::ExprStatement(Expr::Call {
                callee: Box::new(attr("self", "__post_init__")),
                arguments: Vec::new(),
                keywords: Vec::new(),
            }),
            span,
        ));
    }
    let mut init = method("init", &[], body, span);
    init.params = params;
    init
}

/// `P(x=1, y="a")`, each value by its `repr`.
fn repr_method(class: &ClassDef, fields: &[Field]) -> FunctionDef {
    let span = &class.span;
    let mut text = Expr::String(format!("{}(", class.name));
    for (i, field) in fields.iter().enumerate() {
        let label = format!("{}{}=", if i == 0 { "" } else { ", " }, field.name);
        for part in [Expr::String(label), call("repr", vec![attr("self", &field.name)])] {
            text = Expr::BinaryOp { left: Box::new(text), operator: Operator::Add, right: Box::new(part) };
        }
    }
    text = Expr::BinaryOp {
        left: Box::new(text),
        operator: Operator::Add,
        right: Box::new(Expr::String(")".into())),
    };
    method("__repr__", &["self"], vec![stmt(StatementNode::Return(Some(text)), span)], span)
}

/// `type(other) == type(self) and <self's fields> <op> <other's fields>`:
/// Python's rule, which compares only instances of exactly the same class.
fn comparison_method(name: &str, op: Operator, class: &ClassDef, fields: &[Field]) -> FunctionDef {
    let span = &class.span;
    let same_class = compare(call("type", vec![var("other")]), Operator::Eq, call("type", vec![var("self")]));
    let by_fields = compare(fields_tuple("self", fields), op, fields_tuple("other", fields));
    let result = Expr::BinaryOp {
        left: Box::new(same_class),
        operator: Operator::And,
        right: Box::new(by_fields),
    };
    method(name, &["self", "other"], vec![stmt(StatementNode::Return(Some(result)), span)], span)
}

fn hash_method(class: &ClassDef, fields: &[Field]) -> FunctionDef {
    let span = &class.span;
    let result = call("hash", vec![fields_tuple("self", fields)]);
    method("__hash__", &["self"], vec![stmt(StatementNode::Return(Some(result)), span)], span)
}

/// Apply every class decorator in the program, refusing any that is not
/// `@dataclass` or a typing marker with nothing to do.
pub fn apply(program: &mut Program) -> Result<(), (String, Range<usize>)> {
    // A dataclass inherits its base's fields, ahead of its own, so bases are
    // processed first; a base from another file contributes none.
    let mut fields_of: HashMap<String, Vec<Field>> = HashMap::new();
    let mut pending: Vec<usize> = (0..program.classes.len()).collect();
    let mut progress = true;
    while progress && !pending.is_empty() {
        progress = false;
        let mut still = Vec::new();
        for index in pending {
            let class = &program.classes[index];
            let waiting = class.extends.iter().any(|base| {
                program.classes.iter().any(|c| c.name == *base) && !fields_of.contains_key(base)
            });
            if waiting {
                still.push(index);
                continue;
            }
            let own = transform(&mut program.classes[index], &fields_of)?;
            fields_of.insert(program.classes[index].name.clone(), own);
            progress = true;
        }
        pending = still;
    }
    // A cycle in `extends` is reported elsewhere; transform what is left.
    for index in pending {
        transform(&mut program.classes[index], &fields_of)?;
    }
    Ok(())
}

/// Transform one class if it is a dataclass; return the fields a subclass
/// inherits from it (none, if it is not one).
fn transform(class: &mut ClassDef, known: &HashMap<String, Vec<Field>>) -> Result<Vec<Field>, (String, Range<usize>)> {
    let span = class.span.clone();
    let fail = |message: String| (message, span.clone());
    let mut options = None;
    let mut total_ordering = false;
    for decorator in &class.decorators {
        match decorator_name(decorator) {
            Some("dataclass") => options = Some(options_of(decorator).map_err(fail)?),
            // `functools.total_ordering` derives the other three comparisons
            // from `__lt__`: written out below, so it applies.
            Some("total_ordering") if !matches!(decorator, Expr::Call { .. }) => total_ordering = true,
            // Markers for a static checker, with no effect on the class.
            Some("final" | "runtime_checkable") if !matches!(decorator, Expr::Call { .. }) => {}
            _ => {
                return Err(fail(format!(
                    "class decorators other than @dataclass are not supported: '{}' would have \
                     to run on the class, and classes are built when the program is compiled",
                    decorator_name(decorator).unwrap_or("this decorator")
                )))
            }
        }
    }
    if total_ordering {
        add_total_ordering(class);
    }
    let Some(options) = options else { return Ok(Vec::new()) };

    let mut fields: Vec<Field> = class
        .extends
        .iter()
        .flat_map(|base| known.get(base).cloned().unwrap_or_default())
        .collect();
    for (name, _, value) in &class.annotated {
        let field = Field { name: name.clone(), default: default_of(value.as_ref()) };
        // A redeclared field keeps its place and takes the new default.
        match fields.iter_mut().find(|f| f.name == *name) {
            Some(existing) => *existing = field,
            None => fields.push(field),
        }
    }
    if let Some(at) = fields.iter().position(|f| !matches!(f.default, Default::Required)) {
        if let Some(bad) = fields[at..].iter().find(|f| matches!(f.default, Default::Required)) {
            return Err(fail(format!(
                "non-default argument '{}' follows default argument in dataclass {}",
                bad.name, class.name
            )));
        }
    }

    // A field whose default is computed per instance is not a class
    // attribute -- Python removes a `field(...)` from the class too -- and a
    // class attribute must be a constant here, so `init` computes it instead.
    class.fields.retain(|f| match &f.node {
        StatementNode::Assignment { names, .. } => !names.iter().any(|n| {
            fields.iter().any(|field| field.name == *n && matches!(field.default, Default::PerInstance(_)))
        }),
        _ => true,
    });

    let defines = |class: &ClassDef, name: &str| class.methods.iter().any(|m| m.name == name);
    let has_post_init = defines(class, "__post_init__");
    let mut added = Vec::new();
    if options.init && !defines(class, "init") {
        added.push(init_method(class, &fields, has_post_init));
    }
    if options.repr && !defines(class, "__repr__") {
        added.push(repr_method(class, &fields));
    }
    if options.eq && !defines(class, "__eq__") {
        added.push(comparison_method("__eq__", Operator::Eq, class, &fields));
    }
    // Python's rule: `eq` without `frozen` makes instances unhashable, which
    // defining `__eq__` alone already does; `frozen` makes them hashable.
    if options.eq && options.frozen && !defines(class, "__hash__") {
        added.push(hash_method(class, &fields));
    }
    if options.order {
        for (name, op) in [
            ("__lt__", Operator::Lt),
            ("__le__", Operator::LessEq),
            ("__gt__", Operator::Gt),
            ("__ge__", Operator::GreaterEq),
        ] {
            if !defines(class, name) {
                added.push(comparison_method(name, op, class, &fields));
            }
        }
    }
    class.methods.extend(added);

    // `fields(p)` and `asdict(p)` read the names from here.
    class.fields.push(stmt(
        StatementNode::Assignment {
            names: vec!["__dataclass_fields__".into()],
            types: vec![None],
            values: vec![Expr::Tuple(fields.iter().map(|f| Expr::String(f.name.clone())).collect())],
            star: None,
        },
        &span,
    ));
    Ok(fields)
}

/// `@functools.total_ordering`: the comparisons the class lacks, from its
/// `__lt__` and `__eq__`.
fn add_total_ordering(class: &mut ClassDef) {
    let span = class.span.clone();
    let defines = |name: &str| class.methods.iter().any(|m| m.name == name);
    if !defines("__lt__") {
        return;
    }
    let lt = |a: &str, b: &str| Expr::Call {
        callee: Box::new(attr(a, "__lt__")),
        arguments: vec![var(b)],
        keywords: Vec::new(),
    };
    let not = |e: Expr| Expr::UnaryOp { operator: Operator::Not, operand: Box::new(e) };
    let mut added = Vec::new();
    // a <= b is not (b < a); a > b is b < a; a >= b is not (a < b).
    for (name, body) in [
        ("__le__", not(lt("other", "self"))),
        ("__gt__", lt("other", "self")),
        ("__ge__", not(lt("self", "other"))),
    ] {
        if !defines(name) {
            added.push(method(name, &["self", "other"], vec![stmt(StatementNode::Return(Some(body)), &span)], &span));
        }
    }
    class.methods.extend(added);
}
