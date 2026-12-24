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

use crate::instructions::{IterState, NativeVmDef, StrKey, Value};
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
    vm.iterable_to_vec(v).map_err(|e| {
        if e.starts_with("MemoryError:")
            || e.starts_with("RecursionError:")
            || e.starts_with("OverflowError:")
            || e.starts_with("TimeoutError:")
            || e.starts_with("KeyboardInterrupt:")
        {
            e
        } else {
            format!("{}() requires an iterable: {}", who, e)
        }
    })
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
        .iter()
        .cloned()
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

/// `compare_values`, plus a user class's `__lt__` -- the one comparison
/// Python's `sorted`, `min`, and `max` use. `a < b` decides Less, then
/// `b < a` decides Greater, and otherwise the two are equal.
fn compare_for_sort(vm: &mut VM, a: &Value, b: &Value, who: &str) -> Result<std::cmp::Ordering, String> {
    let defines_lt = |vm: &VM, v: &Value| match v {
        Value::Object(class, _) => vm.method_entry(class, "__lt__").is_some(),
        _ => false,
    };
    if defines_lt(vm, a) || defines_lt(vm, b) {
        let less = |vm: &mut VM, x: &Value, y: &Value| -> Result<bool, String> {
            Ok(is_truthy(&vm.call_dunder_value(x, "__lt__", vec![y.clone()])?))
        };
        let (first, second) = if defines_lt(vm, a) { (a, b) } else { (b, a) };
        let flipped = !std::ptr::eq(first, a);
        let ord = if less(vm, first, second)? {
            std::cmp::Ordering::Less
        } else if defines_lt(vm, second) && less(vm, second, first)? {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        };
        return Ok(if flipped { ord.reverse() } else { ord });
    }
    compare_values(a, b, who)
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
    order.sort_by(|&a, &b| match compare_for_sort(vm, &keys[a], &keys[b], who) {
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
        Value::Tuple(rest) => rest.to_vec(),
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
        let ord = compare_for_sort(vm, &keys[i], &keys[best], who)?;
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

/// `chain#builtin(iterables)`: every element of each iterable in turn, lazily.
/// Reached only through the hidden name, by the parser's desugaring of a
/// comprehension with several `for` clauses.
pub static CHAIN: NativeVmDef = NativeVmDef {
    name: crate::parser::CHAIN_BUILTIN,
    params: &["iterables"],
    func: |vm, args| {
        let outer = vm.make_iterator(args[0].clone())?;
        Ok(lazy(IterState::Chained { outer, inner: None }))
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
    // Variadic, as `getattr`'s default is: an omitted argument arrives as nil,
    // and `next(it, nil)` -- the usual sentinel -- must return nil rather than
    // raise.
    params: &["iterator", "*default"],
    func: |vm, args| {
        // Accepts any iterable, not just an iterator, so `next([1, 2])` works as
        // it does in Python via `iter`.
        let iter = vm.make_iterator(args[0].clone())?;
        match vm.next_of(&iter)? {
            Some(v) => Ok(v),
            None => match &args[1] {
                Value::Tuple(default) if !default.is_empty() => Ok(default[0].clone()),
                _ => Err("StopIteration".to_string()),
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
        Value::Str(name) => Ok(String::from(name.clone())),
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
        None => Ok(Value::Tuple(Rc::from(Vec::new()))),
        Some(v) => Ok(Value::Tuple((items_of(vm, v, "tuple")?).into())),
    },
};

pub static SET: NativeVmDef = NativeVmDef {
    name: "set",
    params: &["iterable"],
    func: |vm, args| match optional(&args[0]) {
        // `{}` is the empty dict, so `set()` is how the empty set is spelled.
        None => Value::new_set(Vec::new()),
        Some(v) => {
            let items = items_of(vm, v, "set")?;
            vm.set_of(items)
        }
    },
};

/// `dict()`, `dict(mapping)` (a shallow copy), or `dict(pairs)` from any
/// iterable of two-element sequences -- `dict(zip(keys, values))` above all.
/// Positional only: a plain `NativeVmDef` cannot collect arbitrary keywords.
pub static DICT: NativeVmDef = NativeVmDef {
    name: "dict",
    // `dict(pairs, a=1)`: the keywords are added after the pairs, so they
    // win a clash, as in Python.
    params: &["iterable", "**kwargs"],
    func: |vm, args| {
        let mut out = crate::instructions::FieldMap::default();
        match optional(&args[0]) {
            None => {}
            Some(Value::Dict(source)) => {
                out.extend(source.borrow().iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            // Python's rule: anything with `keys()` is a mapping, copied key by
            // key through `__getitem__` -- `dict(defaultdict(...))`,
            // `dict(Counter(...))`. Read as pairs, those failed or never ended.
            Some(source @ Value::Object(class, _))
                if vm.find_method(class, "keys").is_some()
                    && vm.find_method(class, "__getitem__").is_some() =>
            {
                let keys = vm.call_dunder_value(source, "keys", Vec::new())?;
                vm.root(keys.clone());
                for key in vm.iterable_to_vec(&keys)? {
                    let value = vm.call_dunder_value(source, "__getitem__", vec![key.clone()])?;
                    vm.root(value.clone());
                    let key = vm.key_of(key)?;
                    out.insert(key, value);
                }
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
                        Value::Tuple(items) => items.to_vec(),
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
                    out.insert(vm.key_of(key)?, value);
                }
            }
        }
        if let Value::Dict(keywords) = &args[1] {
            for (k, v) in keywords.borrow().iter() {
                out.insert(k.clone(), v.clone());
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
        let is_number = |v: &Value| {
            matches!(v, Value::Int(_) | Value::Bool(_) | Value::BigInt(_) | Value::Float(_))
        };
        // Anything else is summed by `+`, as Python's `sum` does: objects with
        // `__add__`/`__radd__`, or lists and tuples from a list or tuple start.
        if !items.iter().chain(optional(&args[1])).all(is_number) {
            let mut total = optional(&args[1]).cloned().unwrap_or(Value::Int(0));
            for item in items {
                total = add_any(vm, total, item)?;
            }
            return Ok(total);
        }
        // CPython's algorithm, phase for phase, so the answers agree to the last
        // bit (checked against CPython 3.14 on 60,000 random lists):
        //
        // - integers that fit an `i64` are summed in one, until an element is a
        //   float, a bigger integer, or the total overflows;
        // - an overflow or a big integer continues exactly in a big integer,
        //   and a float met there is added plainly, as is everything after it;
        // - a float met while the total was still an `i64` switches to
        //   Neumaier's compensated sum for every element after, integers
        //   included as doubles -- which is why `sum([0.1] * 10)` is `1.0`.
        use num_traits::ToPrimitive;
        enum Total {
            Small(i64),
            Big(num_bigint::BigInt),
            Compensated(f64, f64),
            Plain(f64),
        }
        let as_float = |v: &Value| -> Result<f64, String> {
            Ok(match v {
                Value::Float(f) => *f,
                Value::Int(n) => *n as f64,
                Value::Bool(b) => f64::from(u8::from(*b)),
                Value::BigInt(n) => match n.to_f64() {
                    Some(f) if f.is_finite() => f,
                    _ => return Err("OverflowError: int too large to convert to float".to_string()),
                },
                other => return Err(format!("sum() expects numbers, got {}", type_name(other))),
            })
        };
        let small = |v: &Value| match v {
            Value::Int(n) => Some(*n),
            Value::Bool(b) => Some(i64::from(*b)),
            _ => None,
        };
        let start = optional(&args[1]).cloned().unwrap_or(Value::Int(0));
        let mut total = match &start {
            Value::Float(f) => Total::Compensated(*f, 0.0),
            Value::BigInt(n) => Total::Big((**n).clone()),
            other => Total::Small(small(other).expect("checked as a number above")),
        };
        for v in &items {
            total = match total {
                Total::Small(i) => match small(v).and_then(|n| i.checked_add(n)) {
                    Some(t) => Total::Small(t),
                    None => match v {
                        Value::Float(f) => Total::Compensated(i as f64 + f, 0.0),
                        _ => {
                            let n = v.as_bigint().ok_or_else(|| {
                                format!("sum() expects numbers, got {}", type_name(v))
                            })?;
                            Total::Big(num_bigint::BigInt::from(i) + n)
                        }
                    },
                },
                Total::Big(b) => match v {
                    Value::Float(f) => Total::Plain(as_float(&Value::integer(b))? + f),
                    _ => Total::Big(b + v.as_bigint().expect("checked as a number above")),
                },
                Total::Compensated(sum, c) => {
                    let x = as_float(v)?;
                    let t = sum + x;
                    let c = c + if sum.abs() >= x.abs() { (sum - t) + x } else { (x - t) + sum };
                    Total::Compensated(t, c)
                }
                Total::Plain(sum) => Total::Plain(sum + as_float(v)?),
            };
        }
        Ok(match total {
            Total::Small(i) => Value::Int(i),
            Total::Big(b) => Value::integer(b),
            // The compensation is left out when it is not finite, so an
            // infinite sum is not turned into a NaN.
            Total::Compensated(sum, c) => Value::Float(if c != 0.0 && c.is_finite() { sum + c } else { sum }),
            Total::Plain(sum) => Value::Float(sum),
        })
    },
};

/// `a + b` from inside a builtin, for `sum` over things that are not numbers:
/// a dunder (`__add__`, then the reflected `__radd__`), sequence concatenation,
/// or the numeric sum.
fn add_any(vm: &mut VM, a: Value, b: Value) -> Result<Value, String> {
    if let Value::Object(class, _) = &a {
        if vm.method_entry(class, "__add__").is_some() {
            return vm.call_dunder_value(&a, "__add__", vec![b]);
        }
    }
    if let Value::Object(class, _) = &b {
        if vm.method_entry(class, "__radd__").is_some() {
            return vm.call_dunder_value(&b, "__radd__", vec![a]);
        }
    }
    match (&a, &b) {
        (Value::Str(_), _) | (_, Value::Str(_)) => {
            let message = "sum() can't sum strings [use ''.join(seq) instead]".to_string();
            vm.pending_error = Some(crate::vm::typed_error("TypeError", &message));
            Err(message)
        }
        (Value::List(x), Value::List(y)) => {
            let mut out = x.borrow().clone();
            out.extend(y.borrow().iter().cloned());
            Ok(Value::new_list(out))
        }
        (Value::Tuple(x), Value::Tuple(y)) => {
            let mut out = x.to_vec();
            out.extend(y.iter().cloned());
            Ok(Value::Tuple(out.into()))
        }
        _ => {
            let pair = Value::Tuple((vec![a, b]).into());
            (SUM.func)(vm, vec![pair, Value::Nil]).map_err(|_| {
                let message = "unsupported operand types for + in sum()".to_string();
                vm.pending_error = Some(crate::vm::typed_error("TypeError", &message));
                message
            })
        }
    }
}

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
    // `sep` and `end` are keyword-only, as in Python: they follow the `*`.
    // `flush` is accepted and honoured.
    params: &["*values", "sep", "end", "flush"],
    func: |vm, mut args| {
        // Moved out rather than borrowed: `render` needs `&mut vm`, and cloning the
        // vector just to release the borrow would cost an allocation per `print`.
        let flush = is_truthy(&args.pop().unwrap_or(Value::Nil));
        let text_arg = |v: Value, default: &str, name: &str| match v {
            Value::Nil => Ok(default.to_string()),
            Value::Str(s) => Ok(s.to_string()),
            other => Err(format!("{} must be None or a string, not {}", name, type_name(&other))),
        };
        let end = text_arg(args.pop().unwrap_or(Value::Nil), "\n", "end")?;
        let sep = text_arg(args.pop().unwrap_or(Value::Nil), " ", "sep")?;
        let Value::Tuple(items) = args.remove(0) else {
            return Err("print() expected its arguments as a tuple".to_string());
        };
        let mut parts = Vec::with_capacity(items.len());
        for v in items.iter() {
            parts.push(vm.render(v, false)?);
        }
        // Through the sandbox's sink: standard output, unless a host
        // embedding this interpreter captures it.
        let mut text = parts.join(&sep);
        text.push_str(&end);
        vm.isolate.sandbox.write_output(&text);
        if flush {
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }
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
            Value::Str(spec) => String::from(spec.clone()),
            other => {
                return Err(format!(
                    "format() argument 2 must be str, not {}",
                    type_name(other)
                ))
            }
        };
        let text = vm.render(&args[0], false)?;
        crate::format_spec::format_value_with(&args[0], &spec, &text).map(|s| Value::Str(s.into()))
    },
};

/// The name an f-string's formatted hole calls. It holds a `#`, which starts
/// a comment, so no program can spell -- or shadow -- it: a module defining
/// its own `format` (csv does) must not capture the f-strings inside it.
pub const FSTRING_FORMAT: &str = "fstring#format";

/// `sep.join(iterable)`, and the free form `join(iterable, sep)` in either
/// order. Here rather than among the plain `str` methods because it takes
/// any iterable -- `"".join(reversed(s))`, `", ".join(map(str, xs))` -- and
/// draining an iterator needs the VM.
pub static JOIN: NativeVmDef = NativeVmDef {
    name: "join",
    params: &["separator", "iterable"],
    func: |vm, args| {
        let (sep, source) = match (&args[0], &args[1]) {
            (Value::Str(sep), source) => (sep.clone(), source),
            (source, Value::Str(sep)) => (sep.clone(), source),
            _ => return Err("join() requires a separator and a sequence".to_string()),
        };
        let items = items_of(vm, source, "join")?;
        // One buffer, sized for the strings up front: a `String` per part and
        // then `parts.join` copied every character twice.
        let size: usize = items
            .iter()
            .map(|v| if let Value::Str(s) = v { s.len() } else { 0 })
            .sum::<usize>()
            + sep.len() * items.len().saturating_sub(1);
        let mut out = String::with_capacity(size);
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(&sep);
            }
            match item {
                Value::Str(s) => out.push_str(s),
                other => out.push_str(&crate::builtins::as_text(other)),
            }
        }
        Ok(Value::Str(crate::text::Text::from(out)))
    },
};

// --- introspection and number builtins -----------------------------------------

/// The type a `classinfo` argument names: a class, a type builtin (`int`,
/// `str`, ...), or -- since `type(x)` answers with a string -- a type's name.
fn type_name_of_classinfo(vm: &VM, info: &Value) -> Option<String> {
    match info {
        Value::Class(class) => Some(class.name.clone()),
        Value::Type(name) => Some(name.to_string()),
        Value::Str(name) => Some(String::from(name.clone())),
        Value::NativeVm(def, None) => Some(def.name.to_string()),
        Value::NativeFunction(f) => vm.globals.iter().find_map(|(name, v)| match v {
            Value::NativeFunction(g) if std::ptr::fn_addr_eq(*g, *f) => Some(name.clone()),
            _ => None,
        }),
        _ => None,
    }
}

/// Whether `value` is an instance of the type called `name`. A bool is an
/// int, as in Python; everything is an `object`.
fn is_instance_named(vm: &VM, value: &Value, name: &str) -> bool {
    match name {
        "object" => true,
        "int" => matches!(value, Value::Int(_) | Value::BigInt(_) | Value::Bool(_)),
        "float" => matches!(value, Value::Float(_)),
        "str" => matches!(value, Value::Str(_)),
        "bool" => matches!(value, Value::Bool(_)),
        "list" => matches!(value, Value::List(_)),
        "tuple" => matches!(value, Value::Tuple(_)),
        "dict" => matches!(value, Value::Dict(_)),
        "set" => matches!(value, Value::Set(_)),
        "bytes" => matches!(value, Value::Bytes(_)),
        _ => {
            let wanted = vm.resolve_class_name(name);
            crate::vm::error_lineage_of(vm, value).contains(&wanted)
        }
    }
}

/// The names a `classinfo` stands for: one type, or a tuple of them.
fn classinfo_names(vm: &VM, info: &Value, who: &str) -> Result<Vec<String>, String> {
    let infos = match info {
        Value::Tuple(items) => items.clone(),
        other => (vec![other.clone()]).into(),
    };
    infos
        .iter()
        .map(|i| {
            type_name_of_classinfo(vm, i).ok_or_else(|| {
                format!("{}() arg 2 must be a type or tuple of types, not {}", who, type_name(i))
            })
        })
        .collect()
}

/// `type(x)`: an instance's class, or a built-in type object. Either compares
/// equal to the type's name, so `type(x) == "int"` -- the spelling that
/// predates type objects -- still works alongside `type(x) == int`.
pub static TYPE: NativeVmDef = NativeVmDef {
    name: "type",
    params: &["object"],
    func: |vm, args| {
        Ok(match &args[0] {
            Value::Object(class, fields) => match vm.globals.get(&**class) {
                Some(found @ Value::Class(_)) => found.clone(),
                // A built-in error is one shape for every kind, so its type is
                // its kind -- `type(e).__name__` is "ValueError", as in Python.
                _ if &**class == "Error" => match fields.borrow().get(StrKey("kind").view()) {
                    Some(Value::Str(kind)) => Value::Type(Rc::from(kind.as_str())),
                    _ => Value::Type(Rc::clone(class)),
                },
                // A file: no class value to hand back.
                _ => Value::Type(Rc::clone(class)),
            },
            other => Value::Type(Rc::from(crate::vm::python_type_name(other))),
        })
    },
};

/// `{**a, "k": v, **b}`: the parts merged left to right into a new dict, so a
/// later key wins. Reached only through the hidden `dict#merge`.
pub static DICT_MERGE: NativeVmDef = NativeVmDef {
    name: crate::parser::DICT_MERGE,
    params: &["*parts"],
    func: |vm, args| {
        let Value::Tuple(parts) = &args[0] else {
            return Err("dict#merge expects its parts".into());
        };
        let mut out = crate::instructions::FieldMap::default();
        for part in parts.iter() {
            match part {
                Value::Dict(d) => {
                    for (k, v) in d.borrow().iter() {
                        out.insert(k.clone(), v.clone());
                    }
                }
                other => {
                    let message = format!("'{}' object is not a mapping", type_name(other));
                    vm.pending_error = Some(crate::vm::typed_error("TypeError", &message));
                    return Err(message);
                }
            }
        }
        Ok(Value::new_dict(out))
    },
};

pub static ISINSTANCE: NativeVmDef = NativeVmDef {
    name: "isinstance",
    params: &["object", "classinfo"],
    func: |vm, args| {
        let names = classinfo_names(vm, &args[1], "isinstance")?;
        Ok(Value::Bool(names.iter().any(|n| is_instance_named(vm, &args[0], n))))
    },
};

pub static ISSUBCLASS: NativeVmDef = NativeVmDef {
    name: "issubclass",
    params: &["class", "classinfo"],
    func: |vm, args| {
        let Value::Class(class) = &args[0] else {
            return Err(format!("issubclass() arg 1 must be a class, not {}", type_name(&args[0])));
        };
        let lineage = crate::vm::class_lineage(vm, &class.name);
        let names = classinfo_names(vm, &args[1], "issubclass")?;
        Ok(Value::Bool(names.iter().any(|n| {
            let wanted = vm.resolve_class_name(n);
            n == "object" || lineage.contains(&wanted)
        })))
    },
};

pub static CALLABLE: NativeVmDef = NativeVmDef {
    name: "callable",
    params: &["object"],
    func: |vm, args| {
        if let Value::Object(class, _) = &args[0] {
            return Ok(Value::Bool(vm.method_entry(class, "__call__").is_some()));
        }
        Ok(Value::Bool(matches!(
            args[0],
            Value::Function(_)
                | Value::Closure(_)
                | Value::Class(_)
                | Value::BoundMethod(_)
                | Value::BoundClassMethod(_)
                | Value::BoundNative(..)
                | Value::NativeFunction(_)
                | Value::NativeVm(..)
        )))
    },
};

/// `reversed(xs)`: an iterator over a sequence's elements, last first.
pub static REVERSED: NativeVmDef = NativeVmDef {
    name: "reversed",
    params: &["sequence"],
    func: |vm, args| {
        let mut items = items_of(vm, &args[0], "reversed")?;
        items.reverse();
        vm.make_iterator(Value::new_list(items))
    },
};

/// `divmod(a, b)`: `(a // b, a % b)`, by the same arithmetic as the operators.
pub static DIVMOD: NativeVmDef = NativeVmDef {
    name: "divmod",
    params: &["a", "b"],
    func: |_, args| {
        let quotient = crate::vm::floor_div_values(args[0].clone(), args[1].clone())?;
        let remainder = crate::vm::mod_values(args[0].clone(), args[1].clone())?;
        Ok(Value::Tuple((vec![quotient, remainder]).into()))
    },
};

/// `pow(base, exp)` is `base ** exp`; `pow(base, exp, mod)` is modular
/// exponentiation on integers, done without building the full power -- and
/// with a negative exponent, the modular inverse, as Python 3.8+ allows.
pub static POW: NativeVmDef = NativeVmDef {
    name: "pow",
    params: &["base", "exp", "mod"],
    func: |vm, args| {
        if matches!(args[2], Value::Nil) {
            return crate::vm::pow_values(args[0].clone(), args[1].clone());
        }
        let (Some(base), Some(exp), Some(modulus)) =
            (int_arg(&args[0]), int_arg(&args[1]), int_arg(&args[2]))
        else {
            return Err("pow() 3rd argument not allowed unless all arguments are integers".to_string());
        };
        use num_traits::{Signed, Zero};
        if modulus.is_zero() {
            vm.pending_error = Some(crate::vm::typed_error("ValueError", "pow() 3rd argument cannot be 0"));
            return Err("pow() 3rd argument cannot be 0".to_string());
        }
        let m = modulus.abs();
        let reduce = |n: num_bigint::BigInt| {
            let r = ((n % &m) + &m) % &m;
            // The result takes the modulus's sign, as Python's `%` does.
            if modulus.is_negative() && !r.is_zero() { r - &m } else { r }
        };
        let base = ((base % &m) + &m) % &m;
        if exp.is_negative() {
            let Some(inverse) = mod_inverse(&base, &m) else {
                vm.pending_error = Some(crate::vm::typed_error("ValueError", "base is not invertible for the given modulus"));
                return Err("base is not invertible for the given modulus".to_string());
            };
            return Ok(Value::integer(reduce(inverse.modpow(&(-exp), &m))));
        }
        Ok(Value::integer(reduce(base.modpow(&exp, &m))))
    },
};

fn int_arg(v: &Value) -> Option<num_bigint::BigInt> {
    match v {
        Value::Int(n) => Some((*n).into()),
        Value::Bool(b) => Some(i64::from(*b).into()),
        Value::BigInt(n) => Some((**n).clone()),
        _ => None,
    }
}

/// The inverse of `a` modulo `m`, by the extended Euclidean algorithm.
fn mod_inverse(a: &num_bigint::BigInt, m: &num_bigint::BigInt) -> Option<num_bigint::BigInt> {
    use num_traits::{One, Zero};
    let (mut old_r, mut r) = (a.clone(), m.clone());
    let (mut old_s, mut s) = (num_bigint::BigInt::one(), num_bigint::BigInt::zero());
    while !r.is_zero() {
        let q = &old_r / &r;
        let next_r = &old_r - &q * &r;
        old_r = std::mem::replace(&mut r, next_r);
        let next_s = &old_s - &q * &s;
        old_s = std::mem::replace(&mut s, next_s);
    }
    if !old_r.is_one() {
        return None;
    }
    Some(((old_s % m) + m) % m)
}

/// `hash(x)`: an integer equal for equal keys -- `hash(1) == hash(1.0) ==
/// hash(true)` -- and an error for an unhashable value, as in Python.
pub static HASH: NativeVmDef = NativeVmDef {
    name: "hash",
    params: &["object"],
    func: |vm, args| {
        use std::hash::{Hash, Hasher};
        let key = vm.key_of(args[0].clone())?;
        let mut hasher = crate::fxhash::FxHasher::default();
        key.hash(&mut hasher);
        Ok(Value::Int(hasher.finish() as i64))
    },
};

/// `id(x)`: an identity -- equal exactly when `a is b`. A container, object,
/// or function is its allocation; an immutable value is identified by its
/// value, since that is what `is` compares for one.
pub static ID: NativeVmDef = NativeVmDef {
    name: "id",
    params: &["object"],
    func: |_, args| {
        let address = match &args[0] {
            Value::List(l) => Rc::as_ptr(l) as usize,
            Value::Dict(d) | Value::Object(_, d) => Rc::as_ptr(d) as usize,
            Value::Set(s) => Rc::as_ptr(s) as usize,
            Value::Closure(c) => Rc::as_ptr(c) as usize,
            Value::Class(c) => Rc::as_ptr(c) as usize,
            Value::BoundMethod(b) => Rc::as_ptr(b) as usize,
            Value::Generator(g) | Value::Coroutine(g) => Rc::as_ptr(g) as usize,
            Value::Iterator(i) => Rc::as_ptr(i) as usize,
            other => {
                use std::hash::{Hash, Hasher};
                let mut hasher = crate::fxhash::FxHasher::default();
                crate::vm::type_name(other).hash(&mut hasher);
                if let Ok(key) = crate::instructions::Key::of(other) {
                    key.hash(&mut hasher);
                } else {
                    crate::instructions::format_value(other, true).hash(&mut hasher);
                }
                return Ok(Value::Int((hasher.finish() >> 1) as i64));
            }
        };
        Ok(Value::Int(address as i64))
    },
};

/// `dir(x)`: the names `x.name` can reach, sorted -- fields, then methods up
/// the class hierarchy for an object; a module's names; a built-in type's
/// methods.
pub static DIR: NativeVmDef = NativeVmDef {
    name: "dir",
    params: &["object"],
    func: |vm, args| {
        let mut names: Vec<String> = Vec::new();
        match &args[0] {
            Value::Object(class, fields) => {
                names.extend(fields.borrow().keys().filter_map(|k| match k {
                    crate::instructions::Key::Str(s) => Some(s.to_string()),
                    _ => None,
                }));
                for owner in vm.mro(class) {
                    let prefix = format!("{}.", owner);
                    names.extend(vm.functions.keys().filter_map(|f| {
                        f.strip_prefix(&prefix).filter(|m| !m.contains('.')).map(str::to_string)
                    }));
                }
            }
            Value::Class(class) => {
                for owner in vm.mro(&class.name) {
                    let prefix = format!("{}.", owner);
                    names.extend(vm.functions.keys().filter_map(|f| {
                        f.strip_prefix(&prefix).filter(|m| !m.contains('.')).map(str::to_string)
                    }));
                }
            }
            Value::Dict(d) if vm.is_module_namespace(d) => {
                names.extend(d.borrow().keys().filter_map(|k| match k {
                    crate::instructions::Key::Str(s) => Some(s.to_string()),
                    _ => None,
                }));
            }
            other => names.extend(crate::builtins::method_names(other).iter().map(|s| s.to_string())),
        }
        names.retain(|n| !n.contains('#'));
        names.sort();
        names.dedup();
        Ok(Value::new_list(names.into_iter().map(|s| Value::Str(s.into())).collect()))
    },
};

/// `vars(obj)`: an object's fields as a dict -- the object's own storage, so
/// a write through either is seen by both, as `__dict__` is in Python.
pub static VARS: NativeVmDef = NativeVmDef {
    name: "vars",
    params: &["object"],
    func: |vm, args| match &args[0] {
        Value::Object(_, fields) => Ok(Value::Dict(Rc::clone(fields))),
        Value::Dict(d) if vm.is_module_namespace(d) => Ok(Value::Dict(Rc::clone(d))),
        other => Err(format!("vars() argument must have __dict__ attribute, not {}", type_name(other))),
    },
};

/// `globals()`: the program's module-level names and values, as a new dict.
/// Builtins are left out, as Python keeps them in `__builtins__` instead.
pub static GLOBALS: NativeVmDef = NativeVmDef {
    name: "globals",
    params: &[],
    func: |vm, _| {
        let entries: crate::instructions::FieldMap = vm
            .globals
            .iter()
            .filter(|(name, value)| {
                !name.contains('#')
                    && !name.starts_with("__")
                    && !matches!(value, Value::NativeFunction(_) | Value::NativeVm(..))
                    && !crate::names::is_builtin(name)
            })
            .map(|(name, value)| (crate::instructions::Key::from(name.as_str()), value.clone()))
            .collect();
        Ok(Value::new_dict(entries))
    },
};

/// `repr(x)`: the form a value takes inside a collection -- strings quoted,
/// an object's `__repr__` preferred -- which is also what the REPL echoes.
pub static REPR: NativeVmDef = NativeVmDef {
    name: "repr",
    params: &["value"],
    func: |vm, args| Ok(Value::Str(crate::text::Text::from(vm.render(&args[0], true)?))),
};

pub static STR: NativeVmDef = NativeVmDef {
    name: "str",
    // Variadic, so `str()` -- the empty string, as in Python -- is told apart
    // from `str(nil)`.
    params: &["*value"],
    func: |vm, args| match &args[0] {
        Value::Tuple(items) if items.is_empty() => Ok(Value::Str(crate::text::Text::from(String::new()))),
        // A string is itself, shared rather than copied, and an integer's
        // digits go straight into the result: the two that loops convert.
        Value::Tuple(items) if items.len() == 1 => match &items[0] {
            Value::Str(s) => Ok(Value::Str(s.clone())),
            Value::Int(n) => Ok(Value::Str(crate::text::Text::of_int(*n))),
            other => Ok(Value::Str(crate::text::Text::from(vm.render(other, false)?))),
        },
        _ => Err("str() takes at most 1 argument".to_string()),
    },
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
        (Value::Str(_), "join") => Some(&JOIN),
        // The generator protocol reads as methods, which is both Python's spelling
        // and the only one available to `throw`.
        (Value::Generator(_), "send") => Some(&SEND),
        (Value::Generator(_), "throw") => Some(&GEN_THROW),
        (Value::Generator(_), "close") => Some(&GEN_CLOSE),
        (Value::Object(..), name) if crate::files::is_file(receiver) => crate::files::method_for(name),
        (Value::Object(..), name) if crate::aio::is_channel(receiver) => {
            crate::aio::channel_method_for(name)
        }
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
        &HASATTR, &SETATTR, &REPR, &DICT, &FORMAT, &JOIN, &ISINSTANCE, &ISSUBCLASS, &CALLABLE,
        &REVERSED, &DIVMOD, &POW, &HASH, &ID, &DIR, &VARS, &GLOBALS, &TYPE,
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
        // The values, then the keyword-only `sep`, `end`, `flush`, unset.
        assert_eq!(bound.len(), 4);
        assert!(bound[1..].iter().all(|v| matches!(v, Value::Nil)));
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
