//! Builtins that call a function the caller supplied.
//!
//! These cannot be ordinary `NativeFunction`s. That signature is
//! `fn(Vec<Value>) -> Result<Value, String>` — a flat vector of values and no
//! handle on the interpreter — so a builtin holding a Blaze function has no way
//! to *invoke* it. `sorted(xs, key=f)` needs one call per element, interleaved
//! with its own logic, which is also why the trick `dispatch_dunder` uses (return
//! a jump target and let the VM land the result on the stack) does not stretch
//! this far: it works only when the callback's value is the entire answer.
//!
//! So each entry here is a [`NativeVmDef`], which receives `&mut VM` and reaches
//! Blaze code through `VM::call_value`. The parameter names in each definition
//! are what make `key=` and `reverse=` work — a plain builtin has no names to
//! match a keyword against.
//!
//! `map`, `filter`, `enumerate`, and `zip` return **lazy iterators**, as CPython
//! does. They were lists until generators arrived, at which point being eager
//! stopped being a harmless simplification: `next(filter(p, naturals()))` consumed
//! an infinite generator forever instead of answering. Each is now an `IterState`
//! that pulls one element from its source, so a chain like
//! `map(f, filter(p, gen()))` does no work until something asks it to.
//!
//! `map` and `zip` take **several** iterables, as CPython's do. That needed
//! `NativeVmDef` to grow a variadic parameter — a trailing `*name` collects the
//! rest into a tuple — because a fixed parameter list is what keyword binding
//! depends on, and the two have to coexist: `map(f, a, b)` is variadic while
//! `sorted(xs, key=f)` still binds by name.
//!
//! `min`/`max` accept both of CPython's spellings — one iterable, or two or more
//! values compared against each other. That is what made the variadic marker
//! general: `key` and `default` have to be **keyword-only**, or the second and
//! third operands of `max(a, b, c)` would bind to them instead. `bind` therefore
//! allows `*rest` anywhere in the list and treats everything after it as
//! keyword-only, exactly as Python does.
//!
//! `reduce` is a global here rather than living in `functools`, because Blaze has
//! no `functools` module to put it in.

use crate::instructions::{IterState, NativeVmDef, Value};
use std::cell::RefCell;
use std::rc::Rc;
use crate::vm::{compare_values, is_truthy, type_name, VM};

/// An omitted argument arrives as `Nil` (see [`NativeVmDef::func`]), so this is
/// the "was it supplied?" test every entry below uses.
fn optional(v: &Value) -> Option<&Value> {
    match v {
        Value::Nil => None,
        other => Some(other),
    }
}

/// Every element of an iterable, or an error naming what was passed instead.
///
/// Goes through the VM rather than `sequence_items` directly, so an iterator or a
/// user class with `__iter__` counts as iterable here exactly as it does in a
/// `for` loop. One definition of "iterable", not two.
fn items_of(vm: &mut VM, v: &Value, who: &str) -> Result<Vec<Value>, String> {
    vm.iterable_to_vec(v)
        .map_err(|e| format!("{}() requires an iterable: {}", who, e))
}

/// A cursor over each of a variadic parameter's iterables.
///
/// `*iterables` arrives as a tuple (see [`NativeVmDef::bind`]), and each entry has
/// to become a `Value::Iterator` before it can be stepped — which is what lets
/// `map` and `zip` take several sources without giving up keyword binding on the
/// fixed parameters ahead of them.
fn iterators_of(vm: &mut VM, packed: Value, who: &str) -> Result<Vec<Value>, String> {
    let Value::Tuple(items) = packed else {
        return Err(format!("{}() expected its arguments as a tuple", who));
    };
    items
        .into_iter()
        .map(|v| {
            vm.make_iterator(v)
                .map_err(|e| format!("{}() requires iterables: {}", who, e))
        })
        .collect()
}

/// Apply `key` to every element, or hand back the elements themselves.
///
/// Called once per element, as CPython's `key` is — not once per comparison. That
/// is not just an optimisation: the comparator passed to Rust's `sort_by` cannot
/// borrow `&mut VM`, so decorate-sort-undecorate is the only shape available.
fn key_all(vm: &mut VM, items: &[Value], key: Option<&Value>) -> Result<Vec<Value>, String> {
    match key {
        None => Ok(items.to_vec()),
        Some(f) => {
            // The items may be a snapshot held nowhere else (`sort` empties its
            // list for the duration), and each key is held only here until the
            // sort — while every later key call can run a collection.
            for item in items {
                vm.root(item.clone());
            }
            let mut keys = Vec::with_capacity(items.len());
            for item in items {
                let key = vm.call_value(f, vec![item.clone()])?;
                vm.root(key.clone());
                keys.push(key);
            }
            Ok(keys)
        }
    }
}

/// Sort by key, stably, bailing on the first incomparable pair.
///
/// Sorting a permutation of indices rather than the pairs keeps CPython's
/// guarantee that equal keys retain their input order: Rust's `sort_by` is
/// stable, so equal keys leave the indices in ascending order.
fn sort_by_key(
    vm: &mut VM,
    items: &[Value],
    key: Option<&Value>,
    reverse: bool,
    who: &str,
) -> Result<Vec<Value>, String> {
    let keys = key_all(vm, items, key)?;
    let mut order: Vec<usize> = (0..items.len()).collect();
    let mut failure = None;
    order.sort_by(|&a, &b| match compare_values(&keys[a], &keys[b], who) {
        Ok(ord) => {
            if reverse {
                ord.reverse()
            } else {
                ord
            }
        }
        Err(e) => {
            failure.get_or_insert(e);
            std::cmp::Ordering::Equal
        }
    });
    match failure {
        Some(e) => Err(e),
        // `reverse` flips the comparator rather than reversing afterwards, which
        // is what CPython does too: reversing a sorted list would also reverse
        // the order of equal elements, losing stability.
        None => Ok(order.into_iter().map(|i| items[i].clone()).collect()),
    }
}

/// Wrap a derived iterator state as a value.
fn lazy(state: IterState) -> Value {
    Value::Iterator(Rc::new(RefCell::new(state)))
}

// --- the definitions ---------------------------------------------------------

pub static SORTED: NativeVmDef = NativeVmDef {
    name: "sorted",
    params: &["iterable", "key", "reverse"],
    func: |vm, args| {
        let items = items_of(vm, &args[0], "sorted")?;
        let reverse = is_truthy(&args[2]);
        let sorted = sort_by_key(vm, &items, optional(&args[1]), reverse, "sorted")?;
        Ok(Value::new_list(sorted))
    },
};

pub static SORT: NativeVmDef = NativeVmDef {
    name: "sort",
    params: &["self", "key", "reverse"],
    func: |vm, args| {
        let Value::List(list) = &args[0] else {
            return Err(format!(
                "sort() requires a list, got {}",
                type_name(&args[0])
            ));
        };
        let list = list.clone();
        // Snapshot and release the borrow *before* calling back: the key function
        // is arbitrary Blaze code and may well touch this same list, which would
        // panic on a second `borrow_mut` rather than raise.
        let items = list.borrow().clone();
        // Emptied for the duration, which is what CPython does and for the same
        // two reasons: a key function cannot observe a half-sorted list, and any
        // element it adds is left behind as evidence that it meddled.
        list.borrow_mut().clear();

        let reverse = is_truthy(&args[2]);
        let outcome = sort_by_key(vm, &items, optional(&args[1]), reverse, "sort");
        let meddled = !list.borrow().is_empty();

        match outcome {
            // A failed key leaves the list as it was found, rather than empty.
            Err(e) => {
                *list.borrow_mut() = items;
                Err(e)
            }
            Ok(sorted) => {
                // The sorted result is installed either way — CPython reports the
                // mutation *after* restoring the list, not instead of it.
                *list.borrow_mut() = sorted;
                if meddled {
                    return Err("list modified during sort".to_string());
                }
                Ok(Value::Nil)
            }
        }
    },
};

/// `min` and `max` share everything but a direction.
fn extremum(vm: &mut VM, args: Vec<Value>, want_max: bool, who: &str) -> Result<Value, String> {
    // Two calls in one, as in CPython: a single iterable, or two or more values
    // compared against each other. `max([1, 2])` is 2 and `max(1, 2)` is also 2,
    // and `max([1, 2], [3])` compares the two *lists*.
    let more = match &args[1] {
        Value::Tuple(rest) => rest.clone(),
        _ => Vec::new(),
    };
    let items = if more.is_empty() {
        items_of(vm, &args[0], who)?
    } else {
        let mut all = vec![args[0].clone()];
        all.extend(more);
        all
    };
    if items.is_empty() {
        return match optional(&args[3]) {
            Some(d) => Ok(d.clone()),
            None => Err(format!("{}() of an empty sequence", who)),
        };
    }
    let keys = key_all(vm, &items, optional(&args[2]))?;
    let mut best = 0;
    for i in 1..items.len() {
        let ord = compare_values(&keys[i], &keys[best], who)?;
        // Strictly better only, so the *first* of several equal extremes wins —
        // CPython's rule.
        if (want_max && ord.is_gt()) || (!want_max && ord.is_lt()) {
            best = i;
        }
    }
    Ok(items[best].clone())
}

pub static MIN: NativeVmDef = NativeVmDef {
    name: "min",
    params: &["iterable", "*rest", "key", "default"],
    func: |vm, args| extremum(vm, args, false, "min"),
};

pub static MAX: NativeVmDef = NativeVmDef {
    name: "max",
    params: &["iterable", "*rest", "key", "default"],
    func: |vm, args| extremum(vm, args, true, "max"),
};

pub static MAP: NativeVmDef = NativeVmDef {
    name: "map",
    params: &["function", "*iterables"],
    func: |vm, mut args| {
        let sources = iterators_of(vm, args.remove(1), "map")?;
        if sources.is_empty() {
            return Err("map() requires at least one iterable".to_string());
        }
        Ok(lazy(IterState::Mapped {
            sources,
            func: args[0].clone(),
        }))
    },
};

pub static FILTER: NativeVmDef = NativeVmDef {
    name: "filter",
    params: &["function", "iterable"],
    func: |vm, args| {
        let source = vm.make_iterator(args[1].clone())?;
        Ok(lazy(IterState::Filtered {
            source,
            // Nil means "keep the truthy ones", which the state handles directly.
            pred: args[0].clone(),
        }))
    },
};

pub static REDUCE: NativeVmDef = NativeVmDef {
    name: "reduce",
    params: &["function", "iterable", "initial"],
    func: |vm, args| {
        let items = items_of(vm, &args[1], "reduce")?;
        let mut iter = items.into_iter();
        // With no initial value the first element becomes it, so an empty
        // sequence has no answer to give — CPython raises here too.
        let mut acc = match optional(&args[2]) {
            Some(v) => v.clone(),
            None => iter
                .next()
                .ok_or("reduce() of an empty sequence with no initial value")?,
        };
        for item in iter {
            acc = vm.call_value(&args[0], vec![acc, item])?;
        }
        Ok(acc)
    },
};

/// Call a function with an argument *list*, which is the one thing call syntax
/// cannot express: `f(*args)` does not parse, since a call's argument count is
/// fixed at compile time by `CallDynamic(argc)`.
///
/// This is what makes `functools.partial` and `itertools.starmap` expressible in
/// Blaze at all — each has to forward arguments it never saw the shape of.
pub static APPLY: NativeVmDef = NativeVmDef {
    name: "apply",
    params: &["function", "args"],
    func: |vm, args| {
        let arguments = match &args[1] {
            Value::Nil => Vec::new(),
            other => items_of(vm, other, "apply")?,
        };
        vm.call_value(&args[0], arguments)
    },
};

/// `any` and `all`, which take a predicate in neither CPython nor here — they
/// live in this module only because they share `keep`'s truthiness rule.
pub static ANY: NativeVmDef = NativeVmDef {
    name: "any",
    params: &["iterable"],
    func: |vm, args| {
        let items = items_of(vm, &args[0], "any")?;
        Ok(Value::Bool(items.iter().any(is_truthy)))
    },
};

pub static ALL: NativeVmDef = NativeVmDef {
    name: "all",
    params: &["iterable"],
    func: |vm, args| {
        let items = items_of(vm, &args[0], "all")?;
        Ok(Value::Bool(items.iter().all(is_truthy)))
    },
};

pub static ENUMERATE: NativeVmDef = NativeVmDef {
    name: "enumerate",
    params: &["iterable", "start"],
    func: |vm, args| {
        let next = match optional(&args[1]) {
            Some(Value::Int(n)) => *n,
            None => 0,
            Some(other) => {
                return Err(format!(
                    "enumerate() start must be an integer, got {}",
                    type_name(other)
                ))
            }
        };
        let source = vm.make_iterator(args[0].clone())?;
        Ok(lazy(IterState::Enumerated { source, next }))
    },
};

pub static ZIP: NativeVmDef = NativeVmDef {
    name: "zip",
    params: &["*iterables"],
    func: |vm, mut args| {
        // `zip()` with nothing is empty, as in Python — not an error.
        let sources = iterators_of(vm, args.remove(0), "zip")?;
        Ok(lazy(IterState::Zipped { sources }))
    },
};

/// `iter(x)` — the cursor `for` builds implicitly, exposed so it can be driven by
/// hand and passed around.
pub static ITER: NativeVmDef = NativeVmDef {
    name: "iter",
    params: &["iterable"],
    func: |vm, args| vm.make_iterator(args[0].clone()),
};

/// `next(it)`, or `next(it, default)` — the two-argument form being how CPython
/// asks for a value without having to catch `StopIteration`.
pub static NEXT: NativeVmDef = NativeVmDef {
    name: "next",
    params: &["iterator", "default"],
    func: |vm, args| {
        // Accepts any iterable, not just an iterator, so `next([1, 2])` works as
        // it does in Python via `iter`.
        let iter = vm.make_iterator(args[0].clone())?;
        match vm.next_of(&iter)? {
            Some(v) => Ok(v),
            None => match optional(&args[1]) {
                Some(d) => Ok(d.clone()),
                None => Err("StopIteration".to_string()),
            },
        }
    },
};


// --- attributes by name -------------------------------------------------------
//
// `obj.name` with the name computed. Each goes through the same VM routine the
// `.` syntax compiles to, so a `@property` runs, a method comes back bound,
// and a module's members and a dict's keys are reached exactly as written out.

fn attribute_name(value: &Value, function: &str) -> Result<String, String> {
    match value {
        Value::Str(name) => Ok(name.clone()),
        other => Err(format!(
            "{}(): attribute name must be a string, not {}",
            function,
            crate::vm::type_name(other)
        )),
    }
}

/// Whether an error from reading an attribute means "there is no such
/// attribute" -- the one failure `hasattr` and a `getattr` default absorb. A
/// property whose getter raises something else still raises, as in Python.
fn is_missing_attribute(vm: &VM, message: &str) -> bool {
    // A thrown value is the error itself; otherwise the message is classified
    // as the VM would classify it on its way to a `catch`.
    let error = match &vm.pending_error {
        Some(thrown) => thrown.clone(),
        None => crate::vm::make_error_value(message),
    };
    crate::vm::error_lineage_of(vm, &error)
        .iter()
        .any(|kind| kind == "AttributeError")
}

/// Absorb the failure `is_missing_attribute` approved. A thrown value would
/// otherwise stay parked and be re-raised by some later, unrelated error.
fn absorb(vm: &mut VM) {
    vm.pending_error = None;
}

pub static GETATTR: NativeVmDef = NativeVmDef {
    name: "getattr",
    // Variadic, so an explicit `nil` default is told apart from none at all:
    // `getattr(o, "x", nil)` answers nil where `getattr(o, "x")` raises.
    params: &["object", "name", "*default"],
    func: |vm, args| {
        let name = attribute_name(&args[1], "getattr")?;
        let default = match &args[2] {
            Value::Tuple(rest) if rest.len() > 1 => {
                return Err(format!(
                    "getattr() takes at most 3 arguments ({} given)",
                    rest.len() + 2
                ))
            }
            Value::Tuple(rest) => rest.first().cloned(),
            _ => None,
        };
        match vm.get_attribute(args[0].clone(), &name) {
            Ok(value) => Ok(value),
            Err(message) => match default {
                Some(default) if is_missing_attribute(vm, &message) => {
                    absorb(vm);
                    Ok(default)
                }
                _ => Err(message),
            },
        }
    },
};

pub static HASATTR: NativeVmDef = NativeVmDef {
    name: "hasattr",
    params: &["object", "name"],
    func: |vm, args| {
        let name = attribute_name(&args[1], "hasattr")?;
        match vm.get_attribute(args[0].clone(), &name) {
            Ok(_) => Ok(Value::Bool(true)),
            Err(message) if is_missing_attribute(vm, &message) => {
                absorb(vm);
                Ok(Value::Bool(false))
            }
            Err(message) => Err(message),
        }
    },
};

pub static SETATTR: NativeVmDef = NativeVmDef {
    name: "setattr",
    params: &["object", "name", "value"],
    func: |vm, args| {
        let name = attribute_name(&args[1], "setattr")?;
        let mut args = args.into_iter();
        let (object, value) = (args.next().unwrap_or(Value::Nil), args.nth(1).unwrap_or(Value::Nil));
        vm.set_attribute(object, &name, value)?;
        Ok(Value::Nil)
    },
};

// --- the conversions ---------------------------------------------------------
//
// These take no callback, but they need every element, and "every element" now
// means the iterator protocol — so they live here rather than among the plain
// builtins. `list(my_iterable)` and `sum(iter(xs))` work as a result.

pub static LIST: NativeVmDef = NativeVmDef {
    name: "list",
    params: &["iterable"],
    func: |vm, args| match optional(&args[0]) {
        // `list()` is the empty list, as in Python.
        None => Ok(Value::new_list(Vec::new())),
        Some(v) => Ok(Value::new_list(items_of(vm, v, "list")?)),
    },
};

pub static TUPLE: NativeVmDef = NativeVmDef {
    name: "tuple",
    params: &["iterable"],
    func: |vm, args| match optional(&args[0]) {
        None => Ok(Value::Tuple(Vec::new())),
        Some(v) => Ok(Value::Tuple(items_of(vm, v, "tuple")?)),
    },
};

pub static SET: NativeVmDef = NativeVmDef {
    name: "set",
    params: &["iterable"],
    func: |vm, args| match optional(&args[0]) {
        // `{}` is the empty dict, so `set()` is how the empty set is spelled.
        None => Value::new_set(Vec::new()),
        Some(v) => Value::new_set(items_of(vm, v, "set")?),
    },
};

/// `dict()`, `dict(mapping)` (a shallow copy), or `dict(pairs)` from any
/// iterable of two-element sequences -- `dict(zip(keys, values))` above all.
/// Positional only: a plain `NativeVmDef` cannot collect arbitrary keywords.
pub static DICT: NativeVmDef = NativeVmDef {
    name: "dict",
    params: &["iterable"],
    func: |vm, args| {
        let mut out = crate::instructions::FieldMap::default();
        match optional(&args[0]) {
            None => {}
            Some(Value::Dict(source)) => {
                out.extend(source.borrow().iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            Some(source) => {
                for (position, item) in items_of(vm, source, "dict")?.into_iter().enumerate() {
                    // A `TypeError` and a `ValueError`, as CPython raises --
                    // typed explicitly, since neither message is one the
                    // VM's classifier would recognise.
                    let fail = |vm: &mut VM, kind: &str, message: String| {
                        vm.pending_error = Some(crate::vm::typed_error(kind, &message));
                        Err(message)
                    };
                    let pair = match &item {
                        Value::Tuple(items) => items.clone(),
                        Value::List(items) => items.borrow().clone(),
                        other => {
                            let message = format!(
                                "cannot convert dictionary update sequence element #{} ({}) to a sequence",
                                position,
                                type_name(other)
                            );
                            return fail(vm, "TypeError", message);
                        }
                    };
                    let length = pair.len();
                    let Ok([key, value]) = <[Value; 2]>::try_from(pair) else {
                        let message = format!(
                            "dictionary update sequence element #{} has length {}; 2 is required",
                            position, length
                        );
                        return fail(vm, "ValueError", message);
                    };
                    out.insert(crate::instructions::Key::from_owned(key)?, value);
                }
            }
        }
        Ok(Value::new_dict(out))
    },
};

pub static SUM: NativeVmDef = NativeVmDef {
    name: "sum",
    params: &["iterable", "start"],
    func: |vm, args| {
        let items = items_of(vm, &args[0], "sum")?;
        // Integers are summed exactly and floats separately, so a list of ints
        // cannot drift through f64. An `i64` total that outgrows its type
        // promotes rather than reporting an overflow.
        let mut int_total = num_bigint::BigInt::from(0);
        let mut small_total: i64 = 0;
        let mut float_total = 0.0f64;
        let mut saw_float = false;
        for v in [optional(&args[1]).cloned().unwrap_or(Value::Int(0))]
            .iter()
            .chain(items.iter())
        {
            match v {
                Value::Float(f) => {
                    saw_float = true;
                    float_total += f;
                }
                // A bool is 0 or 1, as it is everywhere else now — `sum` of a
                // list of flags counts them, which is what it does in Python.
                Value::Int(_) | Value::Bool(_) | Value::BigInt(_) => {
                    match (v, small_total.checked_add(match v {
                        Value::Bool(b) => i64::from(*b),
                        Value::Int(n) => *n,
                        _ => 0,
                    })) {
                        // The fast path: still an `i64`, and nothing allocated.
                        (Value::Int(_) | Value::Bool(_), Some(t)) => small_total = t,
                        // Either the running total overflowed or the element is
                        // already big. Fold the small total in and carry on wide.
                        _ => {
                            int_total += num_bigint::BigInt::from(small_total);
                            small_total = 0;
                            int_total += v.as_bigint().expect("checked by the match arm");
                        }
                    }
                }
                other => {
                    return Err(format!("sum() expects numbers, got {}", type_name(other)))
                }
            }
        }
        int_total += num_bigint::BigInt::from(small_total);
        if saw_float {
            use num_traits::ToPrimitive;
            Ok(Value::Float(
                int_total.to_f64().unwrap_or(f64::INFINITY) + float_total,
            ))
        } else {
            Ok(Value::integer(int_total))
        }
    },
};

/// `send(gen, value)` — resume a generator, making `value` the result of the
/// `yield` that suspended it.
///
/// A generator that has not started yet has no pending `yield` to receive the
/// value, so CPython requires the first `send` to pass `None`. Blaze does not
/// enforce that: the value is simply discarded, which is the same outcome without
/// an error to explain.
pub static SEND: NativeVmDef = NativeVmDef {
    name: "send",
    params: &["generator", "value"],
    func: |vm, args| {
        let Value::Generator(state) = &args[0] else {
            return Err(format!(
                "send() requires a generator, got {}",
                type_name(&args[0])
            ));
        };
        let state = state.clone();
        match vm.resume_generator(&state, args[1].clone())? {
            Some(v) => Ok(v),
            None => Err("StopIteration".to_string()),
        }
    },
};

// --- rendering ---------------------------------------------------------------
//
// `print` and `str` are here rather than among the plain builtins because a user
// class's `__str__` is Blaze code, so rendering one needs the VM. They used to be
// `NativeFunction`s that the *compiler* special-cased: every argument of a `print`
// and the operand of a one-argument `str` were wrapped in a dedicated
// `Instruction::Str`, which dispatched the dunder by jumping into the method body.
//
// That worked only for a value at the top level — `print([obj])` could not reach
// an object nested inside the list — and only when the call was spelled literally,
// so `map(str, xs)` silently took the un-hooked path. Both problems go away here:
// `VM::render` runs `__str__` through a nested `run_until`, wherever the object
// sits, however the builtin was reached.

pub static PRINT: NativeVmDef = NativeVmDef {
    name: "print",
    params: &["*values"],
    func: |vm, mut args| {
        // Moved out rather than borrowed: `render` needs `&mut vm`, and cloning the
        // vector just to release the borrow would cost an allocation per `print`.
        let Value::Tuple(items) = args.remove(0) else {
            return Err("print() expected its arguments as a tuple".to_string());
        };
        let mut parts = Vec::with_capacity(items.len());
        for v in &items {
            parts.push(vm.render(v, false)?);
        }
        println!("{}", parts.join(" "));
        Ok(Value::Nil)
    },
};

/// `format(value, spec)`: Python's builtin, and what an f-string hole with a
/// `:spec` compiles to. The free-function form of `str.format` used to hold
/// this name; `"{}".format(x)` is unaffected, since methods dispatch directly.
pub static FORMAT: NativeVmDef = NativeVmDef {
    name: "format",
    params: &["value", "spec"],
    func: |vm, args| {
        let spec = match &args[1] {
            Value::Nil => String::new(),
            Value::Str(spec) => spec.clone(),
            other => {
                return Err(format!(
                    "format() argument 2 must be str, not {}",
                    type_name(other)
                ))
            }
        };
        let text = vm.render(&args[0], false)?;
        crate::format_spec::format_value_with(&args[0], &spec, &text).map(Value::Str)
    },
};

/// The name an f-string's formatted hole calls. It holds a `#`, which starts
/// a comment, so no program can spell -- or shadow -- it: a module defining
/// its own `format` (csv does) must not capture the f-strings inside it.
pub const FSTRING_FORMAT: &str = "fstring#format";

/// `repr(x)`: the form a value takes inside a collection -- strings quoted,
/// an object's `__repr__` preferred -- which is also what the REPL echoes.
pub static REPR: NativeVmDef = NativeVmDef {
    name: "repr",
    params: &["value"],
    func: |vm, args| Ok(Value::Str(vm.render(&args[0], true)?)),
};

pub static STR: NativeVmDef = NativeVmDef {
    name: "str",
    params: &["value"],
    func: |vm, args| Ok(Value::Str(vm.render(&args[0], false)?)),
};

/// `gen.throw(e)` — raise `e` at the suspension point, so the generator's own
/// `try`/`catch` handles it. Returns the next yielded value if the body caught the
/// error and carried on; propagates otherwise.
///
/// Method-only, with no free-function spelling: `throw` is a *keyword* in Blaze,
/// so `throw(gen, e)` cannot parse.
pub static GEN_THROW: NativeVmDef = NativeVmDef {
    name: "throw",
    params: &["generator", "error"],
    func: |vm, args| {
        let Value::Generator(state) = &args[0] else {
            return Err(format!(
                "throw() requires a generator, got {}",
                type_name(&args[0])
            ));
        };
        let state = state.clone();
        match vm.resume_with(&state, crate::vm::Resume::Throw(args[1].clone()))? {
            Some(v) => Ok(v),
            None => Err("StopIteration".to_string()),
        }
    },
};

/// `gen.close()` — run the body's cleanup and finish it.
pub static GEN_CLOSE: NativeVmDef = NativeVmDef {
    name: "close",
    params: &["generator"],
    func: |vm, args| {
        let Value::Generator(state) = &args[0] else {
            return Err(format!(
                "close() requires a generator, got {}",
                type_name(&args[0])
            ));
        };
        let state = state.clone();
        vm.close_generator(&state)
    },
};

/// Methods that may take a callback. Consulted before `builtins::method_for`, so
/// the callback-capable `sort` is the one `xs.sort` finds.
pub fn method_for(receiver: &Value, prop: &str) -> Option<&'static NativeVmDef> {
    match (receiver, prop) {
        (Value::List(_), "sort") => Some(&SORT),
        // The generator protocol reads as methods, which is both Python's spelling
        // and the only one available to `throw`.
        (Value::Generator(_), "send") => Some(&SEND),
        (Value::Generator(_), "throw") => Some(&GEN_THROW),
        (Value::Generator(_), "close") => Some(&GEN_CLOSE),
        _ => None,
    }
}

/// The free-function forms. Registered after `builtins::install` so that these
/// win for the names both define — `sorted`, `min`, and `max` already existed as
/// plain builtins and are replaced, not duplicated.
pub fn install(globals: &mut crate::fxhash::FastMap<String, Value>) {
    for def in [
        &SORTED, &MIN, &MAX, &MAP, &FILTER, &REDUCE, &ANY, &ALL, &ENUMERATE, &ZIP, &SORT,
        &ITER, &NEXT, &LIST, &TUPLE, &SET, &SUM, &SEND, &PRINT, &STR, &APPLY, &GETATTR,
        &HASATTR, &SETATTR, &REPR, &DICT, &FORMAT,
    ] {
        globals.insert(def.name.to_string(), Value::NativeVm(def, None));
    }
    globals.insert(FSTRING_FORMAT.to_string(), Value::NativeVm(&FORMAT, None));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names a call site would have pushed for `f(a, b, key=..., x=...)`.
    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn positional_arguments_pad_to_the_parameter_count() {
        // The body indexes `args` positionally, so every parameter must be
        // present — an omitted one arrives as `Nil`.
        let bound = SORTED.bind(vec![Value::Int(1)], None).unwrap();
        assert_eq!(bound.len(), 3);
        assert!(matches!(bound[1], Value::Nil));
        assert!(matches!(bound[2], Value::Nil));
    }

    #[test]
    fn a_variadic_parameter_collects_the_rest() {
        // `print(a, b, c)` — every positional argument lands in the one list.
        let bound = PRINT
            .bind(vec![Value::Int(1), Value::Int(2), Value::Int(3)], None)
            .unwrap();
        assert_eq!(bound.len(), 1);
        let Value::Tuple(items) = &bound[0] else {
            panic!("variadic parameter should be a tuple");
        };
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn a_variadic_parameter_can_be_empty() {
        // `zip()` and `print()` are legal; the list is just empty. Without this the
        // body would index a missing argument.
        let bound = ZIP.bind(Vec::new(), None).unwrap();
        assert_eq!(bound.len(), 1);
        let Value::Tuple(items) = &bound[0] else {
            panic!("variadic parameter should be a tuple");
        };
        assert!(items.is_empty());
    }

    #[test]
    fn fixed_parameters_still_bind_ahead_of_a_variadic_one() {
        // `map(f, a, b)`: `function` is positional and fixed, the iterables are not.
        let bound = MAP
            .bind(
                vec![Value::Int(0), Value::Int(1), Value::Int(2)],
                None,
            )
            .unwrap();
        assert_eq!(bound.len(), 2);
        assert!(matches!(bound[0], Value::Int(0)));
        let Value::Tuple(rest) = &bound[1] else {
            panic!("variadic parameter should be a tuple");
        };
        assert_eq!(rest.len(), 2);
    }

    #[test]
    fn a_variadic_parameter_rejects_being_named() {
        // `print(values=1)` is not a way to pass one positional argument.
        let err = PRINT
            .bind(vec![Value::Int(1)], Some(&names(&["values"])))
            .unwrap_err();
        assert!(err.contains("unexpected keyword"), "{}", err);
    }

    #[test]
    fn a_keyword_lands_in_its_named_slot() {
        // `sorted(xs, reverse=true)` must skip `key`, not shift into it.
        let bound = SORTED
            .bind(
                vec![Value::Int(1), Value::Bool(true)],
                Some(&names(&["reverse"])),
            )
            .unwrap();
        assert!(matches!(bound[1], Value::Nil), "key must stay unset");
        assert!(matches!(bound[2], Value::Bool(true)));
    }

    #[test]
    fn keywords_bind_by_name_not_by_order() {
        let bound = SORTED
            .bind(
                vec![Value::Int(1), Value::Bool(true), Value::Int(9)],
                Some(&names(&["reverse", "key"])),
            )
            .unwrap();
        assert!(matches!(bound[1], Value::Int(9)));
        assert!(matches!(bound[2], Value::Bool(true)));
    }

    #[test]
    fn an_unknown_keyword_is_rejected() {
        let err = SORTED
            .bind(vec![Value::Int(1), Value::Int(2)], Some(&names(&["nope"])))
            .unwrap_err();
        assert!(err.contains("unexpected keyword argument 'nope'"), "{}", err);
    }

    #[test]
    fn a_keyword_cannot_refill_a_positional() {
        // `sorted(xs, f, key=g)` names `key` twice over.
        let err = SORTED
            .bind(
                vec![Value::Int(1), Value::Int(2), Value::Int(3)],
                Some(&names(&["key"])),
            )
            .unwrap_err();
        assert!(err.contains("multiple values for argument 'key'"), "{}", err);
    }

    #[test]
    fn too_many_positionals_are_rejected() {
        let err = SORTED
            .bind(
                vec![Value::Int(1), Value::Int(2), Value::Int(3), Value::Int(4)],
                None,
            )
            .unwrap_err();
        assert!(err.contains("takes at most 3 arguments, got 4"), "{}", err);
    }

    #[test]
    fn a_one_parameter_builtin_still_binds() {
        let bound = ANY.bind(vec![Value::Bool(false)], None).unwrap();
        assert_eq!(bound.len(), 1);
    }

    #[test]
    fn every_installed_name_is_reachable_and_unique() {
        let mut globals = crate::fxhash::FastMap::default();
        install(&mut globals);
        for name in [
            "sorted", "min", "max", "map", "filter", "reduce", "any", "all", "enumerate", "zip",
            "sort", "iter", "next", "list", "tuple", "set", "sum", "send",
        ] {
            match globals.get(name) {
                Some(Value::NativeVm(def, None)) => assert_eq!(def.name, name),
                other => panic!("{} installed as {:?}", name, other),
            }
        }
    }

    #[test]
    fn a_definitions_first_parameter_is_never_a_keyword_target_by_accident() {
        // `bind` matches keywords against every name including the first, which is
        // correct for `sorted(iterable=xs)` but would be wrong for a *method*: the
        // receiver already occupies slot 0, so `xs.sort(self=ys)` must collide
        // rather than silently replace the receiver.
        let err = SORT
            .bind(
                vec![Value::Int(0), Value::Int(1)],
                Some(&names(&["self"])),
            )
            .unwrap_err();
        assert!(err.contains("multiple values for argument 'self'"), "{}", err);
    }
}
