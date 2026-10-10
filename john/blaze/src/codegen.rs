use crate::ast::{ClassDef, Expr, FunctionDef, Operator, Program, Statement, StatementNode};
use std::collections::HashSet;
use std::ops::Range;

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

/// Binary operators `transpile_expr` actually emits. Anything else would fall
/// through to `val_nil()`, so it is rejected up front. Keep this in sync with
/// the `match operator` arm below.
const SUPPORTED_OPS: &[Operator] = &[
    Operator::Add,
    Operator::Sub,
    Operator::Mul,
    Operator::Div,
    Operator::Mod,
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
];

/// Builtins the backend open-codes. Every other call must resolve to a
/// user-defined function, or the emitted C would reference a `func_*` symbol
/// that does not exist.
const SUPPORTED_BUILTINS: &[&str] = &["print", "len", "range"];

/// Every construct in `program` that the C backend cannot lower, in source
/// order. An empty result means `transpile` will produce faithful C.
pub fn unsupported_constructs(program: &Program) -> Vec<Unsupported> {
    let mut scan = Scan {
        found: Vec::new(),
        known_funcs: program.functions.iter().map(|f| f.name.clone()).collect(),
        span: None,
    };

    for class in &program.classes {
        scan.span = class_span(class);
        scan.reject(format!("class `{}`", class.name));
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
    span: Option<Range<usize>>,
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
            self.reject(format!("decorator on `{}`", func.name));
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
        self.block(&func.body);
    }

    fn block(&mut self, stmts: &[Statement]) {
        for stmt in stmts {
            self.statement(stmt);
        }
    }

    fn statement(&mut self, stmt: &Statement) {
        self.span = Some(stmt.span.clone());

        match &stmt.node {
            StatementNode::Assignment { names, values, .. } => {
                // The emitter stages one temporary per name and assumes the two
                // lists line up; `a, b = xs` would read an undeclared temp.
                if names.len() != values.len() {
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
            other => {
                let what = match other {
                    StatementNode::SetProperty { .. } => "property assignment",
                    StatementNode::SetIndex { .. } => "index assignment",
                    StatementNode::SetSlice { .. } => "slice assignment",
                    StatementNode::CompoundAssign { .. } => "compound assignment",
                    StatementNode::Import(_) => "`import`",
                    StatementNode::ImportFrom { .. } => "`from ... import`",
                    StatementNode::Break => "`break`",
                    StatementNode::Continue => "`continue`",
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
            | Expr::String(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Variable(_) => {}
            Expr::BinaryOp {
                left,
                operator,
                right,
            } => {
                if !SUPPORTED_OPS.contains(operator) {
                    self.reject(format!("operator `{}`", render_op(operator)));
                }
                self.expr(left);
                self.expr(right);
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
                        // Both are open-coded against `arguments[0]`; anything
                        // else is a silent truncation, or a panic at zero args.
                        "len" | "range" if arguments.len() != 1 => {
                            self.reject(format!("`{}` with {} arguments", name, arguments.len()));
                        }
                        _ if SUPPORTED_BUILTINS.contains(&name.as_str()) => {}
                        _ if self.known_funcs.contains(name) => {}
                        _ => self.reject(format!("call to `{}`", name)),
                    },
                    _ => {
                        self.reject("call of a computed value".into());
                        self.expr(callee);
                    }
                }
                for arg in arguments {
                    self.expr(arg);
                }
                for (_, value) in keywords {
                    self.expr(value);
                }
            }
            other => {
                let what = match other {
                    Expr::Bool(_) => "boolean literal",
                    // The C runtime's `Value` has no byte-string member.
                    Expr::Bytes(_) => "a bytes literal",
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
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdbool.h>
#include <math.h>
#include <inttypes.h>
#include <limits.h>

typedef enum {
    VAL_NIL,
    VAL_INT,
    VAL_FLOAT,
    VAL_BOOL,
    VAL_STR,
    VAL_LIST,
    VAL_DICT
} ValueType;

struct Value;

typedef struct Value {
    ValueType type;
    union {
        long long int_val;
        double float_val;
        char* str_val;
        struct {
            struct Value* items;
            int length;
            int capacity;
        } list_val;
    };
} Value;

Value val_nil() {
    Value v; v.type = VAL_NIL; return v;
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
    Value v; v.type = VAL_STR; v.str_val = val_strdup(s); return v;
}
Value val_list() {
    Value v; v.type = VAL_LIST;
    v.list_val.length = 0;
    v.list_val.capacity = 4;
    v.list_val.items = malloc(sizeof(Value) * 4);
    return v;
}

void list_append(Value* list, Value item) {
    if (list->type != VAL_LIST) return;
    if (list->list_val.length >= list->list_val.capacity) {
        list->list_val.capacity *= 2;
        list->list_val.items = realloc(list->list_val.items, sizeof(Value) * list->list_val.capacity);
    }
    list->list_val.items[list->list_val.length++] = item;
}

int val_print(Value v) {
    if (v.type == VAL_INT) return printf("%" PRId64, (int64_t)v.int_val);
    else if (v.type == VAL_BOOL) return printf(v.int_val ? "true" : "false");
    /* Mirrors `format_float`: a whole number keeps its decimal point, so 2.0
       prints as "2.0" and not "2". Otherwise the shortest representation that
       reads back as the same double is used, matching Rust's `to_string` --
       plain "%g" would round 0.1 to six digits. Numbers large or small enough
       to need exponent form still print differently from the interpreter. */
    else if (v.type == VAL_FLOAT) {
        double f = v.float_val;
        if (isfinite(f) && f == (double)(long long)f && fabs(f) < 1e15) {
            return printf("%.1f", f);
        }
        char buf[40];
        for (int prec = 1; prec <= 17; prec++) {
            snprintf(buf, sizeof(buf), "%.*g", prec, f);
            if (strtod(buf, NULL) == f) break;
        }
        return printf("%s", buf);
    }
    else if (v.type == VAL_STR) return printf("%s", v.str_val);
    else if (v.type == VAL_NIL) return printf("nil");
    else if (v.type == VAL_LIST) {
        int char_count = printf("[");
        for (int i = 0; i < v.list_val.length; i++) {
            char_count += val_print(v.list_val.items[i]);
            if (i < v.list_val.length - 1) char_count += printf(", ");
        }
        char_count += printf("]");
        return char_count;
    } else {
        return printf("<object>");
    }
}

/* The interpreter raises a catchable error on these; the C backend has no
   exceptions, so the nearest honest equivalent is to abort rather than to
   silently produce a wrapped or undefined result. */
void blaze_fail(const char* message) {
    fflush(stdout);
    fprintf(stderr, "Runtime Error: %s\n", message);
    exit(1);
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
        char* buf = malloc(strlen(a.str_val) + strlen(b.str_val) + 1);
        strcpy(buf, a.str_val);
        strcat(buf, b.str_val);
        Value res = val_str(buf);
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
    if (a.type == VAL_STR) return val_bool(strcmp(a.str_val, b.str_val) == 0);
    if (a.type == VAL_NIL) return val_bool(1);
    return val_bool(0);
}

Value val_lt(Value a, Value b) {
    if (a.type == VAL_STR && b.type == VAL_STR) return val_bool(strcmp(a.str_val, b.str_val) < 0);
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    return val_bool(av < bv);
}

Value val_gt(Value a, Value b) {
    if (a.type == VAL_STR && b.type == VAL_STR) return val_bool(strcmp(a.str_val, b.str_val) > 0);
    double av = (a.type == VAL_FLOAT) ? a.float_val : (double)a.int_val;
    double bv = (b.type == VAL_FLOAT) ? b.float_val : (double)b.int_val;
    return val_bool(av > bv);
}

Value val_not(Value v) {
    return val_bool(!v.int_val);
}

Value val_len(Value v) {
    if (v.type == VAL_STR) return val_int(strlen(v.str_val));
    if (v.type == VAL_LIST) return val_int(v.list_val.length);
    return val_int(0);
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
            StatementNode::WhileBlock { body, .. } => bound_names(body, out),
            // Nothing else in the supported subset binds a name.
            _ => {}
        }
    }
}

/// Render a cooked Blaze string as a C string literal. Blaze values no longer
/// carry their delimiters, so the escaping has to be reapplied here.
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

pub struct Codegen {
    output: String,
    indent_level: usize,
    declared_vars: std::collections::HashSet<String>,
    temp_counter: usize,
}

impl Default for Codegen {
    fn default() -> Self {
        Self::new()
    }
}

impl Codegen {
    pub fn new() -> Self {
        Self {
            output: String::new(),
            indent_level: 0,
            declared_vars: std::collections::HashSet::new(),
            temp_counter: 0,
        }
    }

    fn indent(&self) -> String {
        "    ".repeat(self.indent_level)
    }

    /// Lower a program to C.
    ///
    /// Callers must run [`unsupported_constructs`] first and refuse to proceed
    /// if it reports anything: the `_ => val_nil()` fallbacks below are then
    /// unreachable, and the emitted C faithfully matches the source. Skipping
    /// that check reinstates the silent-miscompile bug it exists to prevent.
    pub fn transpile(&mut self, functions: &[FunctionDef], _classes: &[ClassDef], statements: &[Statement]) -> String {
        self.output.push_str(C_RUNTIME);
        self.output.push_str("\n// --- Transpiled Code ---\n\n");

        // Forward declare functions
        for func in functions {
            self.output.push_str(&format!("Value func_{}(", func.name));
            for (i, p) in func.params.iter().enumerate() {
                if i > 0 { self.output.push_str(", "); }
                self.output.push_str(&format!("Value var_{}", p.name));
            }
            self.output.push_str(");\n");
        }
        self.output.push('\n');

        // Implement functions
        for func in functions {
            self.declared_vars.clear();
            // Params are already declared in this scope
            for p in &func.params {
                self.declared_vars.insert(p.name.clone());
            }
            self.output.push_str(&format!("Value func_{}(", func.name));
            for (i, p) in func.params.iter().enumerate() {
                if i > 0 { self.output.push_str(", "); }
                self.output.push_str(&format!("Value var_{}", p.name));
            }
            self.output.push_str(") {\n");
            self.indent_level += 1;
            self.hoist_declarations(&func.body);
            for stmt in &func.body {
                self.transpile_statement(stmt);
            }
            self.output.push_str(&format!("{}return val_nil();\n", self.indent()));
            self.indent_level -= 1;
            self.output.push_str("}\n\n");
        }

        // Main execution block
        self.declared_vars.clear();
        self.output.push_str("int main() {\n");
        self.indent_level += 1;
        self.hoist_declarations(statements);
        for stmt in statements {
            self.transpile_statement(stmt);
        }
        self.output.push_str("    return 0;\n");
        self.output.push_str("}\n");

        self.output.clone()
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
            }
        }
    }

    fn transpile_statement(&mut self, stmt: &Statement) {
        match &stmt.node {
            StatementNode::Assignment { names, values, .. } => {
                if names.len() == 1 {
                    let name = &names[0];
                    let value_code = self.transpile_expr(&values[0]);
                    self.output.push_str(&format!("{}var_{} = {};\n", self.indent(), name, value_code));
                } else {
                    // Stage every value in a temporary first, so `a, b = b, a` swaps.
                    let base = self.temp_counter;
                    self.temp_counter += names.len();
                    for (i, value) in values.iter().enumerate() {
                        let value_code = self.transpile_expr(value);
                        self.output.push_str(&format!("{}Value tmp_{} = {};\n", self.indent(), base + i, value_code));
                    }
                    for (i, name) in names.iter().enumerate() {
                        self.output.push_str(&format!("{}var_{} = tmp_{};\n", self.indent(), name, base + i));
                    }
                }
            }
            StatementNode::ExprStatement(expr) => {
                let expr_code = self.transpile_expr(expr);
                self.output.push_str(&format!("{}{};\n", self.indent(), expr_code));
            }
            StatementNode::IfBlock { condition, body, else_body } => {
                let cond_code = self.transpile_expr(condition);
                self.output.push_str(&format!("{}if ({}.int_val) {{\n", self.indent(), cond_code));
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
                let cond_code = self.transpile_expr(condition);
                self.output.push_str(&format!("{}while ({}.int_val) {{\n", self.indent(), cond_code));
                self.indent_level += 1;
                for sub_stmt in body {
                    self.transpile_statement(sub_stmt);
                }
                self.indent_level -= 1;
                self.output.push_str(&format!("{}}}\n", self.indent()));
            }
            StatementNode::ForBlock { loop_variable, iterable, body } => {
                let iter_code = self.transpile_expr(iterable);
                // Numbered rather than named after the loop variable: two loops
                // over `i` in one function would otherwise redeclare `iter_i`.
                let seq = self.temp_counter;
                self.temp_counter += 1;
                let iter_var = format!("iter_{}", seq);
                let idx_var = format!("idx_{}", seq);
                self.output.push_str(&format!("{}Value {} = {};\n", self.indent(), iter_var, iter_code));
                self.output.push_str(&format!("{}for (int {} = 0; {} < {}.list_val.length; {}++) {{\n", self.indent(), idx_var, idx_var, iter_var, idx_var));
                self.indent_level += 1;
                self.output.push_str(&format!("{}var_{} = {}.list_val.items[{}];\n", self.indent(), loop_variable, iter_var, idx_var));
                for sub_stmt in body {
                    self.transpile_statement(sub_stmt);
                }
                self.indent_level -= 1;
                self.output.push_str(&format!("{}}}\n", self.indent()));
            }
            StatementNode::Return(expr) => {
                let expr_code = match expr {
                    Some(e) => self.transpile_expr(e),
                    None => "val_nil()".to_string(),
                };
                self.output.push_str(&format!("{}return {};\n", self.indent(), expr_code));
            }
            _ => {}
        }
    }

    fn transpile_expr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Int(x) => format!("val_int({})", x),
            Expr::Bool(b) => format!("val_bool({})", i32::from(*b)),
            Expr::Nil => "val_nil()".to_string(),
            Expr::Float(x) => format!("val_float({})", x),
            Expr::String(s) => format!("val_str({})", c_string_literal(s)),
            Expr::Variable(name) => format!("var_{}", name),
            Expr::BinaryOp { left, operator, right } => {
                let left_code = self.transpile_expr(left);
                let right_code = self.transpile_expr(right);
                match operator {
                    Operator::Add => format!("val_add({}, {})", left_code, right_code),
                    Operator::Sub => format!("val_sub({}, {})", left_code, right_code),
                    Operator::Mul => format!("val_mul({}, {})", left_code, right_code),
                    Operator::Div => format!("val_div({}, {})", left_code, right_code),
                    Operator::Mod => format!("val_mod({}, {})", left_code, right_code),
                    _ => "val_nil()".to_string(),
                }
            }
            // Every comparison — even a lone `a < b` — parses as a chain, so
            // this is the only path that reaches the `val_lt` family. Chains of
            // two or more are rejected by `unsupported_constructs`.
            Expr::Compare { first, rest } if rest.len() == 1 => {
                let (operator, right) = &rest[0];
                let left_code = self.transpile_expr(first);
                let right_code = self.transpile_expr(right);
                match operator {
                    Operator::Eq => format!("val_eq({}, {})", left_code, right_code),
                    Operator::Lt => format!("val_lt({}, {})", left_code, right_code),
                    Operator::Gt => format!("val_gt({}, {})", left_code, right_code),
                    Operator::NotEq => format!("val_not(val_eq({}, {}))", left_code, right_code),
                    Operator::LessEq => format!("val_not(val_gt({}, {}))", left_code, right_code),
                    Operator::GreaterEq => format!("val_not(val_lt({}, {}))", left_code, right_code),
                    _ => "val_nil()".to_string(),
                }
            }
            // Keyword arguments are rejected by `unsupported_constructs`, so a
            // call reaching here always has none.
            Expr::Call { callee, arguments, keywords } if keywords.is_empty() => {
                if let Expr::Variable(ref name) = **callee {
                    if name == "print" {
                        let mut print_code = String::new();
                        for (i, arg) in arguments.iter().enumerate() {
                            let arg_code = self.transpile_expr(arg);
                            if i > 0 {
                                print_code.push_str("printf(\" \"), ");
                            }
                            print_code.push_str(&format!("val_print({}), ", arg_code));
                        }
                        print_code.push_str("printf(\"\\n\"), val_nil()");
                        return format!("({})", print_code);
                    } else if name == "len" {
                        let arg_code = self.transpile_expr(&arguments[0]);
                        return format!("val_len({})", arg_code);
                    } else if name == "range" {
                        let arg_code = self.transpile_expr(&arguments[0]);
                        return format!("val_range({})", arg_code);
                    } else {
                        let mut arg_list = String::new();
                        for (i, arg) in arguments.iter().enumerate() {
                            if i > 0 { arg_list.push_str(", "); }
                            arg_list.push_str(&self.transpile_expr(arg));
                        }
                        return format!("func_{}({})", name, arg_list);
                    }
                }
                "val_nil()".to_string()
            }
            _ => "val_nil()".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse a snippet and return what the backend refuses to lower.
    fn rejected(src: &str) -> Vec<String> {
        use chumsky::{Parser, Stream};
        use logos::Logos;
        let tokens = crate::lexer::Token::lexer(src)
            .spanned()
            .filter_map(|(t, sp)| t.ok().map(|tok| (tok, sp)));
        let stream = Stream::from_iter(src.len()..src.len(), tokens);
        let program = crate::parser::program_parser()
            .parse(stream)
            .expect("snippet must parse");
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
    fn control_flow_that_would_vanish_is_rejected() {
        // `break` used to be dropped on the floor, turning a terminating loop
        // into an infinite one in the generated C. That is the worst case this
        // pass exists to catch.
        assert_eq!(
            rejected("while 1 < 2 { break }"),
            vec!["`break`".to_string()]
        );
        assert_eq!(
            rejected("while 1 < 2 { continue }"),
            vec!["`continue`".to_string()]
        );
    }

    #[test]
    fn classes_are_rejected() {
        let found = rejected("class Point { def init(self) { self.x = 1 } }");
        assert!(found.iter().any(|f| f == "class `Point`"), "{:?}", found);
    }

    #[test]
    fn unlowered_expressions_are_rejected() {
        assert_eq!(rejected("x = [1, 2]"), vec!["list literal".to_string()]);
        assert_eq!(rejected("x = {\"a\": 1}"), vec!["dict literal".to_string()]);
        assert_eq!(rejected("x = -1"), vec!["unary operator".to_string()]);
        assert_eq!(rejected("x = 1 ** 2"), vec!["operator `**`".to_string()]);
        assert_eq!(rejected("x = 1 and 2"), vec!["operator `and`".to_string()]);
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
        // `range` is open-coded against argument zero, so the second bound
        // would be silently discarded.
        assert_eq!(
            rejected("for i in range(1, 5) { print(i) }"),
            vec!["`range` with 2 arguments".to_string()]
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
        // Emits one temporary per value but reads one per name.
        assert_eq!(
            rejected("xs = 0\na, b = xs"),
            vec!["sequence unpacking".to_string()]
        );
    }

    #[test]
    fn rejections_carry_the_enclosing_statement_span() {
        let src = "x = 1\ny = [2]\n";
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
}
