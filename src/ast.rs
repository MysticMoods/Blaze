// src/ast.rs

#[derive(Debug, Clone, PartialEq)]
pub enum BlazeType {
    Int,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    Usize,
    Isize,
    Float,
    F32,
    F64,
    Str,
    Bytes,
    Bool,
    Nil,
    List(Box<BlazeType>),
    /// Keys are always `Str` today, but carried so the shape does not have to
    /// change when non-string keys land.
    Dict(Box<BlazeType>, Box<BlazeType>),
    Set(Box<BlazeType>),
    Tuple(Vec<BlazeType>),
    /// Fixed-size stack/inline array `[T; N]`.
    Array(Box<BlazeType>, usize),
    /// Fat-pointer view `slice[T]`.
    Slice(Box<BlazeType>),
    /// Raw pointer `*T` or `*mut T` (dereferencing requires `unsafe`).
    Ptr {
        mutable: bool,
        inner: Box<BlazeType>,
    },
    /// Parameter types and return type.
    Func(Vec<BlazeType>, Box<BlazeType>),
    Custom(String), // For class names
    /// A value that is one of several types. **Always built by `BlazeType::union`,
    /// never by this variant directly** — see that constructor for the invariant.
    Union(Vec<BlazeType>),
    /// The gradual-typing dynamic type. Compatible with everything in both
    /// directions, which is *not* subtyping — see `BlazeType::consistent_with`.
    Any,
}

impl BlazeType {
    /// The union of `members`, normalized.
    ///
    /// **The invariant everything else rests on: a `Union` is flat, deduplicated,
    /// canonically ordered, contains no `Any`, and has at least two members.**
    /// `PartialEq` on a `Vec` is order-sensitive, so without a canonical order
    /// `int | str` and `str | int` would be different types — they would fail
    /// `consistent_with`'s equality fallback and produce a warning saying a type
    /// is not consistent with itself. Anything that cannot satisfy the invariant
    /// is not a union: one member collapses to that member, and `Any` absorbs
    /// everything, since a union containing the dynamic type says nothing.
    pub fn union(members: Vec<BlazeType>) -> BlazeType {
        let mut flat: Vec<BlazeType> = Vec::new();
        for member in members {
            match member {
                // Flattening is what makes `(a|b)|c` and `a|(b|c)` the same type.
                BlazeType::Union(inner) => {
                    for t in inner {
                        if !flat.contains(&t) {
                            flat.push(t);
                        }
                    }
                }
                BlazeType::Any => return BlazeType::Any,
                other => {
                    if !flat.contains(&other) {
                        flat.push(other);
                    }
                }
            }
        }

        // Sorting by the rendered form gives a canonical order without an `Ord`
        // impl to keep in step. `Nil` sorts last regardless, so an optional type
        // reads `int?` rather than putting the nil first.
        flat.sort_by(|a, b| {
            let rank = |t: &BlazeType| u8::from(matches!(t, BlazeType::Nil));
            rank(a).cmp(&rank(b)).then_with(|| a.render().cmp(&b.render()))
        });

        match flat.len() {
            // An empty union is the type with no values. Nothing produces one,
            // and `Any` keeps the checker quiet if anything ever does.
            0 => BlazeType::Any,
            1 => flat.remove(0),
            _ => BlazeType::Union(flat),
        }
    }

    /// `T | nil`, the type of a value that may be absent.
    pub fn optional(inner: BlazeType) -> BlazeType {
        BlazeType::union(vec![inner, BlazeType::Nil])
    }

    /// The same type with `nil` removed, which is what a `!= nil` test proves.
    /// A type that was never optional comes back unchanged.
    pub fn without_nil(&self) -> BlazeType {
        match self {
            BlazeType::Nil => BlazeType::Any,
            BlazeType::Union(members) => BlazeType::union(
                members
                    .iter()
                    .filter(|t| !matches!(t, BlazeType::Nil))
                    .cloned()
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// Whether `nil` is one of the values this type admits.
    pub fn admits_nil(&self) -> bool {
        match self {
            BlazeType::Nil | BlazeType::Any => true,
            BlazeType::Union(members) => members.iter().any(|t| t.admits_nil()),
            _ => false,
        }
    }
    /// Whether this type is an integer type (unbounded/default `int` or fixed-width).
    pub fn is_int(&self) -> bool {
        matches!(
            self,
            BlazeType::Int
                | BlazeType::I8
                | BlazeType::I16
                | BlazeType::I32
                | BlazeType::I64
                | BlazeType::U8
                | BlazeType::U16
                | BlazeType::U32
                | BlazeType::U64
                | BlazeType::Usize
                | BlazeType::Isize
        )
    }

    /// Whether this type is a floating-point type.
    pub fn is_float(&self) -> bool {
        matches!(self, BlazeType::Float | BlazeType::F32 | BlazeType::F64)
    }

    /// Whether this type is any integer or floating-point type.
    pub fn is_numeric(&self) -> bool {
        self.is_int() || self.is_float()
    }

    /// Whether `Any` appears anywhere inside this type (disallowed in `@strict`/`@freestanding`).
    pub fn contains_any(&self) -> bool {
        use BlazeType::*;
        match self {
            Any => true,
            List(t) | Set(t) | Slice(t) | Array(t, _) => t.contains_any(),
            Ptr { inner, .. } => inner.contains_any(),
            Dict(k, v) => k.contains_any() || v.contains_any(),
            Tuple(ts) | Union(ts) => ts.iter().any(|t| t.contains_any()),
            Func(ps, r) => ps.iter().any(|p| p.contains_any()) || r.contains_any(),
            _ => false,
        }
    }

    /// Gradual typing's consistency relation, written `~` in the literature.
    ///
    /// It is deliberately not an ordering: `Any ~ Int` and `Int ~ Any` both
    /// hold, but consistency is not transitive, so `Int ~ Any ~ Str` does not
    /// make `Int ~ Str`. That is what lets unannotated code pass through
    /// without silently unifying unrelated types.
    pub fn consistent_with(&self, other: &BlazeType) -> bool {
        use BlazeType::*;
        match (self, other) {
            (Any, _) | (_, Any) => true,

            // Unions follow subtyping's two rules, and the asymmetry is the
            // point. A union *supplied* has to fit whatever is wanted on every
            // one of its branches, because any of them may be the value that
            // actually arrives. A union *wanted* needs only one branch to
            // accept what is supplied. So `int` fits `int | str` but
            // `int | str` does not fit `int`.
            (Union(ours), _) => ours.iter().all(|t| t.consistent_with(other)),
            (_, Union(theirs)) => theirs.iter().any(|t| self.consistent_with(t)),

            // An int is accepted where a float is wanted, matching the runtime's
            // arithmetic promotion. Not the reverse.
            (Int, Float) => true,
            // Default `int` / `float` literals can initialize fixed-width types.
            (Int, t) if t.is_int() => true,
            (Float, t) if t.is_float() => true,
            (List(a), List(b)) => a.consistent_with(b),
            (Set(a), Set(b)) => a.consistent_with(b),
            (Slice(a), Slice(b)) => a.consistent_with(b),
            // `b"..."` is read-only bytes with a length, which is what `[]u8` holds.
            (Bytes, Slice(b)) => **b == U8,
            (Array(a, n), Array(b, m)) => n == m && a.consistent_with(b),
            (Ptr { mutable: m1, inner: a }, Ptr { mutable: m2, inner: b }) => {
                (*m1 || !*m2) && a.consistent_with(b)
            }
            (Dict(ak, av), Dict(bk, bv)) => ak.consistent_with(bk) && av.consistent_with(bv),
            (Tuple(a), Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.consistent_with(y))
            }
            (Func(ap, ar), Func(bp, br)) => {
                ap.len() == bp.len()
                    && ap.iter().zip(bp).all(|(x, y)| x.consistent_with(y))
                    && ar.consistent_with(br)
            }
            (a, b) => a == b,
        }
    }

    /// The most precise type describing both, used for a collection literal's
    /// elements and for the two arms of a conditional.
    ///
    /// Unlike `union`, this keeps merging structural: two lists join to a list
    /// of the joined element rather than to `list[int] | list[str]`, because the
    /// merged form is the one a caller can still index usefully. Only types with
    /// no common shape fall through to a union.
    pub fn join(&self, other: &BlazeType) -> BlazeType {
        use BlazeType::*;
        if self == other {
            return self.clone();
        }
        match (self, other) {
            (Any, _) | (_, Any) => Any,
            (Int, Float) | (Float, Int) => Float,
            (List(a), List(b)) => List(Box::new(a.join(b))),
            (Set(a), Set(b)) => Set(Box::new(a.join(b))),
            (Slice(a), Slice(b)) => Slice(Box::new(a.join(b))),
            (Array(a, n), Array(b, m)) if n == m => Array(Box::new(a.join(b)), *n),
            (Dict(ak, av), Dict(bk, bv)) => Dict(Box::new(ak.join(bk)), Box::new(av.join(bv))),
            (a, b) => BlazeType::union(vec![a.clone(), b.clone()]),
        }
    }

    /// How the type is written in Blaze source, for diagnostics.
    pub fn render(&self) -> String {
        use BlazeType::*;
        match self {
            Int => "int".into(),
            I8 => "i8".into(),
            I16 => "i16".into(),
            I32 => "i32".into(),
            I64 => "i64".into(),
            U8 => "u8".into(),
            U16 => "u16".into(),
            U32 => "u32".into(),
            U64 => "u64".into(),
            Usize => "usize".into(),
            Isize => "isize".into(),
            Float => "float".into(),
            F32 => "f32".into(),
            F64 => "f64".into(),
            Str => "str".into(),
            Bytes => "bytes".into(),
            Bool => "bool".into(),
            Nil => "nil".into(),
            Any => "any".into(),
            List(t) => format!("list[{}]", t.render()),
            Set(t) => format!("set[{}]", t.render()),
            Slice(t) => format!("slice[{}]", t.render()),
            Array(t, n) => format!("[{}; {}]", t.render(), n),
            Ptr { mutable: true, inner } => format!("*mut {}", inner.render()),
            Ptr { mutable: false, inner } => format!("*{}", inner.render()),
            Dict(k, v) => format!("dict[{}, {}]", k.render(), v.render()),
            Tuple(ts) => format!(
                "tuple[{}]",
                ts.iter().map(|t| t.render()).collect::<Vec<_>>().join(", ")
            ),
            Func(ps, r) => format!(
                "fn({}) -> {}",
                ps.iter().map(|t| t.render()).collect::<Vec<_>>().join(", "),
                r.render()
            ),
            Custom(n) => n.clone(),
            // `T?` is the spelling for the overwhelmingly common two-member case;
            // anything wider reads better written out.
            Union(ms) => match ms.as_slice() {
                [inner, Nil] => format!("{}?", inner.render()),
                _ => ms.iter().map(|t| t.render()).collect::<Vec<_>>().join(" | "),
            },
        }
    }
}

/// One position in a `for` target list: a name, or a parenthesised group
/// that destructures in turn -- `for i, (k, v) in enumerate(d.items())`.
#[derive(Debug, Clone)]
pub enum Target {
    Name(String),
    Tuple(Vec<Target>),
}

impl Target {
    /// Every name bound, left to right.
    pub fn names(targets: &[Target]) -> Vec<String> {
        let mut out = Vec::new();
        for target in targets {
            match target {
                Target::Name(name) => out.push(name.clone()),
                Target::Tuple(inner) => out.extend(Target::names(inner)),
            }
        }
        out
    }
}

// 1. Expressions (Things that result in a value)
#[derive(Debug, Clone)]
pub enum Expr {
    Int(i64),
    /// An integer literal too large for an `i64`, in decimal.
    ///
    /// Kept as text rather than a parsed value so the AST stays free of the
    /// numeric representation; the compiler turns it into a `Value`.
    BigInt(String),
    Float(f64),
    String(String),
    /// A `b"..."` literal. Cooked to its bytes by the lexer, as a string is.
    Bytes(Vec<u8>),
    Bool(bool),
    /// The `nil` literal.
    Nil,
    /// `await e` — suspend this coroutine until `e` has a value.
    ///
    /// Compiles to the same `Yield` a generator uses: the coroutine hands the
    /// awaited thing out to whatever is driving it, and the value sent back in is
    /// the result. The event loop is that driver.
    Await(Box<Expr>),
    /// `yield v`, which suspends the enclosing function and hands `v` out.
    ///
    /// An expression rather than a statement, so it evaluates to whatever
    /// `send(gen, x)` passes back in — nil for a plain `next`. The operand is
    /// required: Blaze ignores newlines, so a bare `yield` would greedily swallow
    /// whatever statement followed it. Write `yield nil`.
    Yield(Box<Expr>),
    /// `yield from xs` — hand out every value of `xs` in turn, then evaluate to
    /// whatever it returned.
    ///
    /// Not sugar for `for v in xs { yield v }`, which is how delegation used to be
    /// spelled: a loop has no way to route a `send` value into the inner generator,
    /// and no way to see its return value at the end.
    YieldFrom(Box<Expr>),
    Variable(String),
    /// The receiver of a `?.`: if `value` is nil, the whole enclosing
    /// `OptionalChain` is nil. `temp` is a hidden local (named by the parser,
    /// holding a `#`) the compiler keeps the receiver in.
    NilCheck {
        value: Box<Expr>,
        temp: String,
    },
    /// A postfix chain containing at least one `?.`: `a?.b.c(x)` is nil if
    /// `a` is, without evaluating `.b`, `.c`, or `x`.
    OptionalChain(Box<Expr>),
    /// `lambda a, b: a + b`. Exists only between the parser's two halves:
    /// `lambda::hoist` turns each into a nested `def` with a hidden name, placed
    /// just before the statement that holds it, and leaves the name in its
    /// place. No pass after parsing ever sees one.
    Lambda {
        params: Vec<Param>,
        body: Box<Expr>,
    },
    /// `*xs` — or `**d` when `map` is set — in a call's argument list, and
    /// nowhere else. The parser only ever builds one inside `Call::arguments`,
    /// so no other position has to handle it. A `**d` is required to be the last
    /// argument written, which is why it can live in the positional list without
    /// disturbing the order of anything else.
    Spread { value: Box<Expr>, map: bool },
    /// `name := value`: binds `name` and is `value`. The name belongs to the
    /// enclosing function, as a comprehension's variable does.
    Walrus { name: String, value: Box<Expr> },
    List(Vec<Expr>),
    Tuple(Vec<Expr>),
    /// `{1, 2, 3}`. `{}` stays the empty dict, so a set literal needs an element.
    Set(Vec<Expr>),
    Dict(Vec<(Expr, Expr)>),
    /// One or more comparisons in a row: `a < b <= c`. Chains short-circuit and
    /// evaluate each operand exactly once, as in Python.
    Compare {
        first: Box<Expr>,
        rest: Vec<(Operator, Expr)>,
    },
    /// `then_val if condition else else_val`
    Conditional {
        condition: Box<Expr>,
        then_val: Box<Expr>,
        else_val: Box<Expr>,
    },
    UnaryOp {
        operator: Operator,
        operand: Box<Expr>,
    },
    Index {
        array: Box<Expr>,
        index: Box<Expr>,
    },
    /// `[f(x) for x in xs if cond]`, and the set and dict forms.
    ///
    /// The loop variable is an ordinary local of the enclosing scope, not a
    /// scope of its own as in Python 3 — so it stays visible after the loop.
    Comprehension {
        kind: CompKind,
        /// The element, or the key for a dict comprehension.
        element: Box<Expr>,
        /// Present only for a dict comprehension.
        value: Option<Box<Expr>>,
        variable: String,
        /// `for a, (b, c) in rows`: how each element is destructured, in
        /// order. Empty for a single loop variable. When present, `variable`
        /// is the first name in it, so a pass that only reads `variable`
        /// still sees a name the comprehension binds.
        unpack: Vec<Target>,
        iterable: Box<Expr>,
        condition: Option<Box<Expr>>,
    },
    /// `xs[start:end:step]` — every bound is optional, and an omitted one means
    /// "as far as this end goes", exactly as in Python.
    Slice {
        array: Box<Expr>,
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        step: Option<Box<Expr>>,
    },

    // For math: e.g., (x) + (5)
    BinaryOp {
        left: Box<Expr>,
        operator: Operator,
        right: Box<Expr>,
    },
    
    // For things like: print("hello") or math.sqrt(4)
    Call {
        callee: Box<Expr>,
        arguments: Vec<Expr>,
        /// `f(x=1)`. Kept separate from `arguments` so the compiler can emit
        /// the positional operands first and name only the trailing ones.
        keywords: Vec<(String, Expr)>,
    },
    
    // For module access: math.sqrt
    PropertyAccess {
        obj: Box<Expr>,
        property: String,
    },
    
    /// `super.method(...)` — the parent class's implementation, bound to self.
    Super,

    // new ClassName(args)
    Instantiate {
        class_name: String,
        arguments: Vec<Expr>,
        keywords: Vec<(String, Expr)>,
    },
    /// `&expr` or `&mut expr` (raw pointer address-of, used in freestanding/AOT).
    AddressOf {
        mutable: bool,
        target: Box<Expr>,
    },
    /// `expr as Type` (numeric / pointer / integer cast).
    Cast {
        value: Box<Expr>,
        ty: BlazeType,
    },
}

/// One `case` in a `match`: what to match, an optional guard, and a body.
#[derive(Debug, Clone)]
pub struct MatchArm {
    pub pattern: Pattern,
    /// `case p if cond { }`. Evaluated only once the pattern matched, so it can
    /// use the names the pattern bound.
    pub guard: Option<Expr>,
    pub body: Vec<Statement>,
}

/// A structural pattern.
///
/// Deliberately a *closed* language rather than arbitrary expressions: a pattern
/// is tested and destructured, not evaluated, and the two need different rules.
/// `case x` binds — it does not compare against a variable called `x` — which is
/// the single most confusing thing about pattern matching and is worth being
/// consistent about. To compare against a value, name it through a class or use a
/// guard.
#[derive(Debug, Clone)]
pub enum Pattern {
    /// `_` — matches anything, binds nothing.
    Wildcard,
    /// A bare name: matches anything and binds it.
    Capture(String),
    /// `1`, `"a"`, `true`, `nil`. Compared with `==`, so `1` matches `1.0` exactly
    /// as it does elsewhere in the language.
    Literal(Expr),
    /// `[a, b]`, `[first, ...rest]`. Matches a list *or* a tuple, since both are
    /// sequences and a pattern is about shape. At most one `...rest`, at any
    /// position — the elements after it are reached by negative index.
    Sequence {
        before: Vec<Pattern>,
        /// `Some(None)` is a bare `...` that matches without binding.
        rest: Option<Option<String>>,
        after: Vec<Pattern>,
    },
    /// `{"k": p, ...}`. Matches a dict that has *at least* these keys — a mapping
    /// pattern is about the keys you named, as in Python. A trailing `...` is
    /// therefore implicit and not written.
    Mapping(Vec<(Expr, Pattern)>),
    /// `Point(x=p, y=q)`, or `Point()` for a bare type test. Matches an instance of
    /// the class or of anything extending it.
    ///
    /// Keyword-only, which diverges from Python: `Point(a, b)` there is positional
    /// via `__match_args__`, and Blaze has no such protocol. Naming the field is
    /// clearer anyway when the class did not declare an order.
    Class {
        name: String,
        fields: Vec<(String, Pattern)>,
    },
    /// `p1 | p2`. Every alternative must bind the same names, or the body could
    /// read one that was never set.
    Or(Vec<Pattern>),
    /// `p as name` — match `p`, and bind the whole value too.
    As(Box<Pattern>, String),
    /// `Enum.Variant` or `Enum.Variant(p0, p1)` — algebraic enum match.
    Enum {
        enum_name: String,
        variant: String,
        args: Vec<Pattern>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CompKind {
    List,
    Set,
    Dict,
    /// `(x * x for x in xs)`: lazy. Exists only inside the parser --
    /// `lambda::hoist` turns it into a hidden generator function and a call,
    /// so no later pass sees one.
    Generator,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Operator {
    Add, Sub, Mul, Div, FloorDiv, Mod, Pow, Eq, NotEq, Gt, Lt, LessEq, GreaterEq, And, Or, Not,
    /// `a ?? b`: `a` unless it is nil, and then `b`, which is evaluated only
    /// then. Short-circuits, as `or` does, but tests for nil, not falsiness:
    /// `0 ?? 5` is 0.
    Coalesce,
    /// Unary negation (`-x`).
    Neg,
    In, NotIn,
    /// Reference identity, not structural equality.
    Is, IsNot,
    /// Bitwise operations on integers.
    BitAnd, BitOr, BitXor, Shl, Shr,
    /// Bitwise complement (unary `~`).
    BitNot,
}

// 2. Statements (Actions that do something)
#[derive(Debug, Clone)]
pub struct Statement {
    pub node: StatementNode,
    pub span: std::ops::Range<usize>,
}

#[derive(Debug, Clone)]
pub enum StatementNode {
    // x (int) = 10 or f = open(...)
    Assignment {
        names: Vec<String>,
        types: Vec<Option<BlazeType>>,
        values: Vec<Expr>,
        /// `first, *rest = xs`: the position of the starred name, which
        /// collects whatever the others leave, as a list.
        star: Option<usize>,
    },
    // obj.prop = 5
    SetProperty {
        obj: Expr,
        property: String,
        value: Expr,
    },
    // dict["key"] = 5
    SetIndex {
        target: Expr,
        index: Expr,
        value: Expr,
    },
    // xs[1:3] = ys
    SetSlice {
        target: Expr,
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        step: Option<Box<Expr>>,
        value: Expr,
    },
    // x += 1, obj.p *= 2, d[k] -= 3.
    // Kept as its own node rather than desugared, so the compiler can evaluate
    // the target exactly once.
    CompoundAssign {
        target: Expr,
        operator: Operator,
        value: Expr,
    },
    // if x > 10:{ ... }
    IfBlock {
        condition: Expr,
        body: Vec<Statement>, // Notice how it holds a list of more statements inside it!
        else_body: Option<Vec<Statement>>,
    },
    
    // while x < 10 { ... }
    WhileBlock {
        condition: Expr,
        body: Vec<Statement>,
    },

    // for i in b: { ... }
    ForBlock {
        loop_variable: String,
        iterable: Expr,
        body: Vec<Statement>,
    },

    // return x, or a bare `return` which yields Nil
    Return(Option<Expr>),

    // A function call on its own line
    ExprStatement(Expr), 

    // `import math`, or `import math as m`: `name` is what the module is bound
    // to, and equals `module` when there is no `as`. `import a, b` parses as
    // one of these per module.
    Import { module: String, name: String },

    // `from math import sqrt, pi as PI` -- binds each name directly, without
    // also binding the module. `names` are the bound names and `members` what
    // each is read from, in step and equal except where `as` renamed one; a
    // pass that only asks what is bound reads `names`. `*` is deliberately not
    // supported.
    ImportFrom { module: String, names: Vec<String>, members: Vec<String> },

    // break / continue, valid only inside a loop
    Break,
    Continue,

    // `global x, y` — assignments to these names write to the global scope
    // instead of the enclosing function's frame.
    Global(Vec<String>),

    // `nonlocal x` — assignments bind the enclosing function's variable rather
    // than creating a new local, as in Python.
    Nonlocal(Vec<String>),

    // `throw <expr>` — raise any value as an error.
    /// `throw e`; `None` is a bare `raise`, which re-throws the error the
    /// innermost enclosing `catch`/`except` is handling.
    Throw(Option<Expr>),

    // `assert <cond>` — raise if the condition is falsy. The optional second
    // expression becomes the error message.
    Assert(Expr, Option<Expr>),

    // `del d["k"]` — remove a key from a dict or an element from a list.
    Delete(Expr),

    // `with expr as name { ... }` — binds `__enter__`'s result (or the value
    // itself) and runs `__exit__` on the way out, however the block is left.
    WithBlock {
        value: Expr,
        name: Option<String>,
        body: Vec<Statement>,
    },

    /// `match subject { case p { ... } ... }` — the first arm whose pattern
    /// matches and whose guard holds runs, and no other.
    ///
    /// A statement rather than an expression: Blaze's blocks are statement
    /// blocks, so an arm body has no single value to be the result.
    Match {
        subject: Expr,
        arms: Vec<MatchArm>,
    },

    // A nested `def`. Binds a closure to the function's name in the enclosing
    // scope, capturing any variables it references from that scope.
    NestedFunction(Box<FunctionDef>),

    // try { ... } catch e (TypeError) { ... } catch e { ... } finally { ... }
    TryCatch {
        try_body: Vec<Statement>,
        /// Clauses in source order, tried top to bottom. Empty for
        /// `try { } finally { }`, where the error propagates after cleanup.
        catches: Vec<CatchClause>,
        /// Runs on both the normal and the exceptional path.
        finally_body: Option<Vec<Statement>>,
    },

    // `unsafe { ... }` — block permitting low-level/unchecked operations.
    Unsafe {
        body: Vec<Statement>,
    },
}

/// One `catch` of a `try`.
///
/// `types` are the error types this clause accepts, by name. **Empty means catch
/// everything**, which is the original one-clause form and still the only thing
/// that catches a thrown string — a bare string is not an error object and has
/// no type to match against.
#[derive(Debug, Clone)]
pub struct CatchClause {
    pub types: Vec<String>,
    pub name: String,
    pub body: Vec<Statement>,
}

// 3. High-Level Blocks

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub ty: BlazeType,
    /// Default value. Must be a constant expression — it is evaluated once at
    /// compile time, then deep-copied per call so a mutable default cannot leak
    /// state between invocations.
    pub default: Option<Expr>,
}

#[derive(Debug, Clone)]
pub struct FunctionDef {
    pub name: String,
    /// `@dec` lines above the `def`, outermost first. Applied bottom-up, so
    /// `@a @b def f` binds `f = a(b(f))`, as in Python.
    pub decorators: Vec<Expr>,
    pub params: Vec<Param>,
    /// How many of `params`, counted from the end, are keyword-only -- those
    /// written after `*args` or a bare `*`. They still occupy ordinary slots;
    /// only a positional argument cannot reach them.
    pub kwonly: usize,
    pub vararg: Option<(String, BlazeType)>,
    /// `**options`: keywords no named parameter claims, collected in a dict.
    pub kwarg: Option<String>,
    pub return_type: Option<BlazeType>,
    pub body: Vec<Statement>,
    /// `async def`. Calling one builds a coroutine rather than running it —
    /// exactly what a `yield` in the body does, which is why the two share
    /// `GenState` and every suspension mechanism beneath it.
    pub is_async: bool,
    /// Byte range of the whole definition, decorators included.
    pub span: std::ops::Range<usize>,
}

#[derive(Debug, Clone)]
pub struct ClassDef {
    pub name: String,
    /// Base classes, in declaration order. Method lookup follows a C3
    /// linearization of these, as in Python.
    pub extends: Vec<String>,
    pub fields: Vec<Statement>,
    pub methods: Vec<FunctionDef>,
    /// `@dataclass` and the like, above the `class`. Applied, or refused, by
    /// `dataclass::apply` once the whole program is parsed.
    pub decorators: Vec<Expr>,
    /// Annotated class-body names in declaration order -- `x: int` and
    /// `y: int = 0` -- with the value, if any. A dataclass's fields; for any
    /// other class an annotation alone declares nothing, as in Python.
    pub annotated: Vec<(String, BlazeType, Option<Expr>)>,
    /// Byte range of the whole class.
    pub span: std::ops::Range<usize>,
}

/// A value-type struct definition (`struct Name { field: Type ... }`).
#[derive(Debug, Clone)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<(String, BlazeType)>,
    pub methods: Vec<FunctionDef>,
    pub is_packed: bool,
    pub align: Option<usize>,
    pub span: std::ops::Range<usize>,
}

/// A sum/algebraic enum definition (`enum Name { Variant, Variant(Type) }`).
#[derive(Debug, Clone)]
pub struct EnumDef {
    pub name: String,
    pub variants: Vec<(String, Vec<BlazeType>)>,
    pub span: std::ops::Range<usize>,
}

/// A top-level `const NAME: Type = expr` or `static [mut] NAME: Type = expr`.
#[derive(Debug, Clone)]
pub struct GlobalDecl {
    pub name: String,
    pub ty: BlazeType,
    pub value: Expr,
    pub is_const: bool,
    pub is_mut: bool,
    pub span: std::ops::Range<usize>,
}

/// A top-level `extern def name(p: Type) -> RetType` C-interop declaration.
#[derive(Debug, Clone)]
pub struct ExternFn {
    pub name: String,
    pub params: Vec<Param>,
    pub return_type: Option<BlazeType>,
    pub span: std::ops::Range<usize>,
}

// 4. The Root of the Tree
#[derive(Debug, Clone)]
pub struct Program {
    pub classes: Vec<ClassDef>,
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
    pub globals: Vec<GlobalDecl>,
    pub externs: Vec<ExternFn>,
    pub functions: Vec<FunctionDef>,
    pub statements: Vec<Statement>, // Global variables/logic
}