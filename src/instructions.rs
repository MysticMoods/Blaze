use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::collections::{HashMap, HashSet};
pub use crate::fieldmap::FieldMap;
pub use crate::text::Text;

/// A dict key.
///
/// `Value` cannot be one itself: it holds an `f64`, which is not `Eq` or `Hash`,
/// and `Rc<RefCell<..>>` containers, whose contents can change after insertion
/// and would strand an entry under a hash that no longer matches. So keys are
/// projected into this closed set of immutable, hashable shapes, and the types
/// that cannot be projected are rejected — as Python rejects them.
///
/// Object fields use `Key::Str`, so an object and a dict share one
/// representation and one garbage-collector registry.
#[derive(Debug, Clone, Eq)]
pub enum Key {
    Nil,
    Int(i64),
    /// Kept distinct from `Int` for the same reason as `Float`: `true` and `1`
    /// are one key, but a dict built with `true` must still print `true`.
    Bool(bool),
    /// Bits rather than the `f64`, which is neither `Eq` nor `Hash`.
    ///
    /// An integral float keeps this variant rather than folding into `Int`, so
    /// that `{1.0: ..}` still *displays* as `1.0`. The two are made equal by
    /// `PartialEq` and `Hash` below instead — which is what lets a `HashMap`
    /// retain the first key inserted while replacing its value, exactly as
    /// CPython does: `{1.0: "a", 1: "b"}` is `{1.0: "b"}`.
    Float(u64),
    Str(crate::text::Text),
    /// Kept apart from `Str` for the reason the values are: `b"a"` and `"a"` are
    /// different types, so they must be different keys.
    Bytes(Vec<u8>),
    Tuple(Vec<Key>),
    /// A function reference, kept apart from `Str` so `{f: 1}` and `{"f": 1}` are
    /// different keys — which they must be, now that the two are different types.
    /// Carries the whole reference so the key can give the function back; it
    /// hashes and compares by name alone.
    Func(Rc<FunctionRef>),
    /// An integer too large for an `i64`.
    ///
    /// Distinct from `Int` only because it has to be; the `Value` invariant that
    /// a `BigInt` never holds an `i64`-sized number carries over, so a `Big` key
    /// can never be equal to an `Int` key and the two need no unification. A
    /// `Big` *can* equal a `Float`, though, when the float is integral and huge.
    Big(num_bigint::BigInt),
    /// An instance: by identity, or by its `__hash__` -- see [`ObjectKey`].
    Object(Rc<ObjectKey>),
    /// A built-in type, `{int: .., str: ..}`. Kept apart from `Str`: a type
    /// compares equal to its name for compatibility, but as a key it is its
    /// own thing, as it is in Python.
    Type(Rc<str>),
}

/// An instance used as a dict key or set member.
///
/// It carries the instance, so `keys()` and iteration give back the object
/// itself, and so the key keeps it alive -- which also makes it something the
/// collector has to look inside, unlike every other key.
#[derive(Debug)]
pub struct ObjectKey {
    pub identity: ObjectIdentity,
    pub value: Value,
}

/// By identity alone; the instance is carried, not compared.
impl PartialEq for ObjectKey {
    fn eq(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}
impl Eq for ObjectKey {}

/// What makes two instance keys the same key.
#[derive(Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ObjectIdentity {
    /// A class with neither `__eq__` nor `__hash__`: the same allocation, as
    /// Python's default.
    Address(usize),
    /// A class with `__hash__`: its class and what `__hash__` returned. Two such
    /// keys are taken to be equal when those agree -- `__eq__` is not consulted,
    /// because a map cannot call back into Blaze.
    Hashed(Rc<str>, Key),
}

/// How a class's instances hash, by Python's rule: `__hash__` if there is one;
/// otherwise `__eq__` with no `__hash__` makes them unhashable; otherwise
/// identity. Only the first two are recorded -- identity is the default.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HashRule {
    Dunder,
    Unhashable,
}


impl Key {
    /// The key for an instance that hashes by identity, or why it cannot be one.
    fn of_object(v: &Value, class: &str, fields: &Rc<RefCell<FieldMap>>) -> Result<Key, String> {
        match with_isolate(|isolate| isolate.hash_rules.borrow().get(class).copied()) {
            None => Ok(Key::Object(Rc::new(ObjectKey {
                identity: ObjectIdentity::Address(Rc::as_ptr(fields) as *const () as usize),
                value: v.clone(),
            }))),
            Some(HashRule::Unhashable) => Err(format!(
                "unhashable type: '{}' (it defines __eq__ but not __hash__)",
                class
            )),
            // Only the VM can run `__hash__`. A native call's arguments were
            // hashed before it began; anything else says so rather than
            // quietly hashing by identity.
            Some(HashRule::Dunder) => {
                let address = Rc::as_ptr(fields) as *const () as usize;
                if let Some(key) = with_isolate(|isolate| {
                    isolate.prehashed.borrow().iter().find(|(a, _)| *a == address).map(|(_, k)| k.clone())
                }) {
                    return Ok(key);
                }
                Err(format!(
                "'{}' is hashed by its __hash__, which this operation cannot call; \
                 use d[k], k in d, or a set literal",
                class
            ))
            }
        }
    }

    /// Project a value into a key, or explain why it cannot be one.
    pub fn of(v: &Value) -> Result<Key, String> {
        Ok(match v {
            Value::Nil => Key::Nil,
            Value::Bool(b) => Key::Bool(*b),
            Value::Int(n) => Key::Int(*n),
            Value::Float(f) => Key::Float(f.to_bits()),
            Value::Str(s) => Key::Str(s.clone()),
            Value::Bytes(b) => Key::Bytes((**b).clone()),
            Value::Function(f) => Key::Func(Rc::clone(f)),
            Value::BigInt(n) => Key::Big((**n).clone()),
            Value::Object(class, fields) => return Key::of_object(v, class, fields),
            Value::Type(name) => Key::Type(Rc::clone(name)),
            // A tuple is immutable, so it is hashable exactly when every
            // element is — again matching Python.
            Value::Tuple(items) => {
                Key::Tuple(items.iter().map(Key::of).collect::<Result<_, _>>()?)
            }
            other => return Err(format!("unhashable type: {}", crate::vm::type_name(other))),
        })
    }

    /// `Key::of` for a value the caller owns, which moves the string instead of
    /// copying it.
    ///
    /// The dict instructions all pop their index off the stack, so they own it.
    /// Using `of` there instead costs a heap allocation on every single lookup —
    /// measured at 7% on a tight `d["k"]` loop.
    pub fn from_owned(v: Value) -> Result<Key, String> {
        Ok(match v {
            Value::Nil => Key::Nil,
            Value::Bool(b) => Key::Bool(b),
            Value::Int(n) => Key::Int(n),
            Value::Float(f) => Key::Float(f.to_bits()),
            Value::Str(s) => Key::Str(s),
            Value::Bytes(b) => Key::Bytes(std::rc::Rc::try_unwrap(b).unwrap_or_else(|rc| (*rc).clone())),
            Value::Function(f) => Key::Func(f),
            Value::BigInt(n) => Key::Big(Rc::try_unwrap(n).unwrap_or_else(|rc| (*rc).clone())),
            Value::Object(ref class, ref fields) => return Key::of_object(&v, class, fields),
            Value::Type(name) => Key::Type(name),
            Value::Tuple(items) => Key::Tuple(
                items
                    .iter()
                    .cloned()
                    .map(Key::from_owned)
                    .collect::<Result<_, _>>()?,
            ),
            other => return Err(format!("unhashable type: {}", crate::vm::type_name(&other))),
        })
    }

    /// The numeric value of an `Int` or `Float` key, for the comparisons that
    /// have to see across the two.
    fn as_number(&self) -> Option<f64> {
        match self {
            Key::Int(n) => Some(*n as f64),
            Key::Bool(b) => Some(f64::from(u8::from(*b))),
            Key::Float(bits) => Some(f64::from_bits(*bits)),
            // Lossy above 2^53, which is why `PartialEq` compares a `Big` exactly
            // rather than going through here.
            Key::Big(n) => {
                use num_traits::ToPrimitive;
                n.to_f64()
            }
            _ => None,
        }
    }

    /// The `i64` an integral float is equal to, if there is one. This is the
    /// bridge between the two numeric variants: when it returns `Some`, the key
    /// must hash and compare as that integer.
    fn integral(&self) -> Option<i64> {
        match self {
            Key::Int(n) => Some(*n),
            Key::Bool(b) => Some(i64::from(*b)),
            Key::Float(bits) => {
                let f = f64::from_bits(*bits);
                // The bounds matter: `as i64` saturates rather than wrapping,
                // so without them 1e300 would collide with i64::MAX.
                (f.is_finite()
                    && f.fract() == 0.0
                    && f >= -(2f64.powi(63))
                    && f < 2f64.powi(63))
                .then_some(f as i64)
            }
            _ => None,
        }
    }

    /// A key as a value again, for `keys()`, `items()`, and iteration.
    pub fn to_value(&self) -> Value {
        match self {
            Key::Nil => Value::Nil,
            Key::Int(n) => Value::Int(*n),
            Key::Bool(b) => Value::Bool(*b),
            Key::Float(bits) => Value::Float(f64::from_bits(*bits)),
            Key::Str(s) => Value::Str(s.clone()),
            Key::Bytes(b) => Value::Bytes(std::rc::Rc::new(b.clone())),
            Key::Tuple(items) => Value::Tuple(items.iter().map(Key::to_value).collect()),
            Key::Func(f) => Value::Function(Rc::clone(f)),
            Key::Big(n) => Value::integer(n.clone()),
            Key::Object(o) => o.value.clone(),
            Key::Type(name) => Value::Type(Rc::clone(name)),
        }
    }

    /// The `&str` this key holds, if it is a string. Field lookups and the
    /// string-keyed corners (JSON, module namespaces) use this to avoid
    /// rebuilding a `String`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Key::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
}

/// Equality across the two numeric representations, so `1`, `1.0`, and `true`
/// are one key. `Hash` below must agree with this, or a unified entry becomes
/// unreachable.
impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Key::Nil, Key::Nil) => true,
            (Key::Str(a), Key::Str(b)) => a == b,
            (Key::Bytes(a), Key::Bytes(b)) => a == b,
            (Key::Tuple(a), Key::Tuple(b)) => a == b,
            (Key::Func(a), Key::Func(b)) => a.name == b.name,
            (Key::Big(a), Key::Big(b)) => a == b,
            (Key::Object(a), Key::Object(b)) => a.identity == b.identity,
            (Key::Object(_), _) | (_, Key::Object(_)) => false,
            (Key::Type(a), Key::Type(b)) => a == b,
            (Key::Type(_), _) | (_, Key::Type(_)) => false,
            // A huge integer and a float can still be the same number, and the
            // comparison has to be exact: going through `as_number` would round
            // the integer to 53 bits and call two different numbers equal.
            (Key::Big(a), Key::Float(bits)) | (Key::Float(bits), Key::Big(a)) => {
                float_eq_bigint(f64::from_bits(*bits), a)
            }
            // A `Big` never fits in an i64, so it cannot equal an `Int` or a
            // `Bool`; the fallthrough below would ask `as_number` and could round
            // 2^63 into equality with `i64::MAX`.
            (Key::Big(_), _) | (_, Key::Big(_)) => false,
            // Identical bits first, so a NaN key stays reachable. Numeric
            // equality would say NaN != NaN and break reflexivity, which a
            // `HashMap` relies on.
            (Key::Float(a), Key::Float(b)) if a == b => true,
            (a, b) => match (a.as_number(), b.as_number()) {
                (Some(x), Some(y)) => x == y,
                _ => false,
            },
        }
    }
}

/// Whether a float is exactly this integer.
///
/// Exact on purpose. Rounding the integer to `f64` first would call `2^64` and
/// `2^64 + 1` the same number, which would then have to hash the same too.
fn float_eq_bigint(f: f64, n: &num_bigint::BigInt) -> bool {
    use num_traits::FromPrimitive;
    if !f.is_finite() || f.fract() != 0.0 {
        return false;
    }
    num_bigint::BigInt::from_f64(f).is_some_and(|as_int| as_int == *n)
}

/// The `BigInt` an integral float is exactly equal to, if it is integral.
fn bigint_of_float(f: f64) -> Option<num_bigint::BigInt> {
    use num_traits::FromPrimitive;
    if !f.is_finite() || f.fract() != 0.0 {
        return None;
    }
    num_bigint::BigInt::from_f64(f)
}

impl std::hash::Hash for Key {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // The tag keeps unrelated types apart; numbers deliberately share one,
        // since an `Int` and an integral `Float` compare equal.
        match self {
            Key::Nil => 0u8.hash(state),
            Key::Str(s) => {
                2u8.hash(state);
                s.hash(state);
            }
            Key::Tuple(t) => {
                3u8.hash(state);
                t.hash(state);
            }
            // A distinct tag, so a function and the string of its name cannot
            // collide -- the `PartialEq` above keeps them unequal, and `Hash` has
            // to agree or one of them becomes unreachable.
            Key::Func(f) => {
                let name = &f.name;
                4u8.hash(state);
                name.hash(state);
            }
            // Its own tag, so `b"a"` and `"a"` cannot collide -- they are not
            // equal, and `Hash` must agree with `PartialEq` or one of them
            // becomes unreachable in a map.
            Key::Bytes(b) => {
                5u8.hash(state);
                b.hash(state);
            }
            Key::Object(o) => {
                6u8.hash(state);
                o.identity.hash(state);
            }
            Key::Type(name) => {
                7u8.hash(state);
                name.hash(state);
            }
            // The numeric tag, because a `Big` can equal an integral `Float` and
            // equal keys must hash equally. A float that large is integral by
            // construction, so both sides reach the same `Big` here.
            Key::Big(n) => {
                1u8.hash(state);
                n.hash(state);
            }
            numeric => {
                1u8.hash(state);
                match numeric.integral() {
                    // An integral value hashes as the integer, whichever
                    // variant carries it.
                    Some(n) => n.hash(state),
                    // Otherwise by bits. For a finite non-integral float,
                    // equal value implies equal bits, so this agrees with
                    // `PartialEq`. (-0.0 and 0.0 are integral, so they take
                    // the branch above and unify there.)
                    // Only a non-integral float reaches here; `Int` and
                    // `Bool` always have an integral value.
                    None => match numeric {
                        Key::Float(bits) => {
                            // A float too large for an `i64` may still equal a
                            // `Big` key, and equal keys must hash equally -- so an
                            // integral one hashes as the integer it is, which is
                            // exactly what the `Big` arm above does.
                            match bigint_of_float(f64::from_bits(*bits)) {
                                Some(n) => n.hash(state),
                                None => bits.hash(state),
                            }
                        }
                        _ => unreachable!("only a non-integral float reaches here"),
                    },
                }
            }
        }
    }
}

/// A total order over keys, so dict output is stable across runs — a `HashMap`
/// has no order of its own, and a language whose output changes between runs
/// cannot have golden tests.
///
/// Numbers sort together and numerically rather than by the bit pattern, so
/// `{0.5: .., 1: ..}` prints in the order a reader expects.
impl Ord for Key {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        fn rank(k: &Key) -> u8 {
            match k {
                Key::Nil => 0,
                Key::Int(_) | Key::Bool(_) | Key::Float(_) | Key::Big(_) => 1,
                Key::Str(_) => 2,
                Key::Tuple(_) => 3,
                Key::Func(_) => 4,
                Key::Bytes(_) => 5,
                Key::Object(_) => 6,
                Key::Type(_) => 7,
            }
        }
        fn as_f64(k: &Key) -> f64 {
            k.as_number().unwrap_or(0.0)
        }

        match rank(self).cmp(&rank(other)) {
            Ordering::Equal => {}
            other => return other,
        }
        match (self, other) {
            (Key::Nil, Key::Nil) => Ordering::Equal,
            (Key::Str(a), Key::Str(b)) => a.cmp(b),
            (Key::Tuple(a), Key::Tuple(b)) => a.cmp(b),
            // By name, which is the only stable thing about a function reference.
            (Key::Func(a), Key::Func(b)) => a.name.cmp(&b.name),
            // Two huge integers compare exactly; `as_f64` would round both to
            // 53 bits and call distinct keys equal, which `Ord` must never do.
            (Key::Big(a), Key::Big(b)) => a.cmp(b),
            // By address or by hash: stable within a run, which is all a set of
            // objects can promise -- Python's order for one is arbitrary too.
            (Key::Object(a), Key::Object(b)) => a.identity.cmp(&b.identity),
            (Key::Type(a), Key::Type(b)) => a.cmp(b),
            // A `Big` against anything else numeric: `as_f64` is enough, because
            // a `Big` is by construction outside the `i64` range and so is never
            // close enough to an `Int` for rounding to matter. Only a float can
            // land in the same neighbourhood, and `PartialEq` above settles the
            // equal case exactly before this is reached.
            // Both numeric. NaN has no place in an ordering, so it sorts last
            // by bit pattern rather than making `cmp` inconsistent.
            (a, b) => as_f64(a)
                .partial_cmp(&as_f64(b))
                .unwrap_or_else(|| as_f64(a).to_bits().cmp(&as_f64(b).to_bits())),
        }
    }
}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Build a dict from a map that is string-keyed by construction — a stdlib
/// module's namespace, a JSON object, a module's globals. Those are the places
/// where a non-string key is not merely unsupported but meaningless, so they
/// keep working in `String` and convert here.
pub fn dict_from_strings(map: HashMap<String, Value>) -> Value {
    Value::new_dict(map.into_iter().map(|(k, v)| (Key::Str(crate::text::Text::from(k)), v)).collect::<FieldMap>())
}

/// A key as a map lookup sees it, so a field can be found by `&str` without
/// building a `Key::Str` — which allocated a `String` on every `obj.x`.
///
/// The standard trick for borrowed lookup of an enum key: `Key` borrows as
/// `dyn KeyView`, and so does `StrKey`. Both must hash exactly as `Key`'s own
/// `Hash` does, or a lookup misses an entry that is there; `StrKey` mirrors
/// the `Key::Str` arm, and `key_tests::a_borrowed_name_finds_its_field` pins it.
pub trait KeyView {
    /// The string, when this is a string key.
    fn as_str_key(&self) -> Option<&str>;
    /// The owned key, when there is one.
    fn as_key(&self) -> Option<&Key>;
    fn hash_key(&self, state: &mut dyn std::hash::Hasher);
}

impl KeyView for Key {
    fn as_str_key(&self) -> Option<&str> {
        match self {
            Key::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_key(&self) -> Option<&Key> {
        Some(self)
    }
    fn hash_key(&self, mut state: &mut dyn std::hash::Hasher) {
        std::hash::Hash::hash(self, &mut state);
    }
}

/// A string key borrowed for lookup: `map.get(StrKey(name).view())`.
pub struct StrKey<'a>(pub &'a str);

impl StrKey<'_> {
    pub fn view(&self) -> &dyn KeyView {
        self
    }
}

impl KeyView for StrKey<'_> {
    fn as_str_key(&self) -> Option<&str> {
        Some(self.0)
    }
    fn as_key(&self) -> Option<&Key> {
        None
    }
    fn hash_key(&self, mut state: &mut dyn std::hash::Hasher) {
        // Exactly `Key::Str`'s arm of `Hash for Key`.
        std::hash::Hash::hash(&2u8, &mut state);
        std::hash::Hash::hash(self.0, &mut state);
    }
}

impl<'a> std::borrow::Borrow<dyn KeyView + 'a> for Key {
    fn borrow(&self) -> &(dyn KeyView + 'a) {
        self
    }
}

impl std::hash::Hash for dyn KeyView + '_ {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.hash_key(state);
    }
}

impl PartialEq for dyn KeyView + '_ {
    fn eq(&self, other: &Self) -> bool {
        match (self.as_str_key(), other.as_str_key()) {
            (Some(a), Some(b)) => a == b,
            (None, None) => match (self.as_key(), other.as_key()) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            },
            _ => false,
        }
    }
}

impl Eq for dyn KeyView + '_ {}

impl From<&str> for Key {
    fn from(s: &str) -> Key {
        Key::Str(crate::text::Text::from(s))
    }
}

impl From<String> for Key {
    fn from(s: String) -> Key {
        Key::Str(crate::text::Text::from(s))
    }
}

/// Everything one interpreter instance owns that native code reaches without
/// a VM in hand: the collector's registries, the per-class hash rules, the
/// random generator, and the main script's source.
///
/// This used to be thread-local state, which made two interpreters in one
/// thread unsafe: one's collector swept the other's registry and cleared
/// containers it was still using. Now each VM holds an `Rc<Isolate>` and
/// installs it as the thread's *current* isolate whenever it runs, so every
/// allocation lands in its own registry and a collection never sees anyone
/// else's.
///
/// `VM::new` adopts whatever isolate is current, so one VM per thread -- the
/// CLI, the REPL, `thread.spawn` -- behaves exactly as before. An embedder
/// that wants several isolated interpreters gives each a fresh one
/// (`VM::new_isolated`).
pub struct Isolate {
    pub dicts: RefCell<Vec<Weak<RefCell<FieldMap>>>>,
    /// Lists are registered too, so a pure list cycle (`a = []; append(a, a)`)
    /// is reclaimable. Registration must stay O(1) — an earlier version scanned
    /// the registry per allocation and made building an n-element list O(n²).
    pub lists: RefCell<Vec<Weak<RefCell<Vec<Value>>>>>,
    /// See [`HashRule`]: refreshed by the VM whenever its classes change.
    pub hash_rules: RefCell<HashMap<String, HashRule>>,
    /// Whether any class hashes by `__hash__`, so a native call can skip
    /// looking at its arguments in the overwhelmingly common case.
    pub any_dunder_hash: std::cell::Cell<bool>,
    /// Keys the VM computed by running `__hash__` for the arguments of the
    /// native call in progress, by instance address: how `d.get(p)` and
    /// `s.add(p)` -- plain functions with no VM -- find a key they could not
    /// compute. Cleared when the call returns.
    pub prehashed: RefCell<Vec<(usize, Key)>>,
    /// What `random` draws from: OS-seeded, replaced by `random.seed(n)`.
    pub rng: RefCell<rand::rngs::StdRng>,
    /// The main script's source and file, which `thread.spawn` recompiles and
    /// tracebacks quote. Set per script, so a REPL entry or a second embedded
    /// script replaces it rather than being ignored.
    pub main_source: RefCell<Option<(Rc<str>, Rc<str>)>>,
    /// What this interpreter may touch outside itself, and its limits.
    pub sandbox: crate::sandbox::Sandbox,
}

impl Isolate {
    pub fn new() -> Isolate {
        use rand::SeedableRng;
        Isolate {
            dicts: RefCell::new(Vec::new()),
            lists: RefCell::new(Vec::new()),
            hash_rules: RefCell::new(HashMap::new()),
            any_dunder_hash: std::cell::Cell::new(false),
            prehashed: RefCell::new(Vec::new()),
            rng: RefCell::new(rand::rngs::StdRng::from_rng(&mut rand::rng())),
            main_source: RefCell::new(None),
            sandbox: crate::sandbox::Sandbox::unrestricted(),
        }
    }
}

impl Default for Isolate {
    fn default() -> Self {
        Isolate::new()
    }
}

thread_local! {
    /// The isolate allocations register into: the running VM's.
    static CURRENT_ISOLATE: RefCell<Rc<Isolate>> = RefCell::new(Rc::new(Isolate::new()));
}

/// Run `f` against the current isolate. `f` must not install another one --
/// nothing inside an allocation or a key computation runs Blaze code.
pub fn with_isolate<R>(f: impl FnOnce(&Isolate) -> R) -> R {
    CURRENT_ISOLATE.with(|current| f(&current.borrow()))
}

/// The current isolate, for a VM to adopt.
pub fn current_isolate() -> Rc<Isolate> {
    CURRENT_ISOLATE.with(|current| Rc::clone(&current.borrow()))
}

/// Restores the previously current isolate when dropped.
pub struct IsolateGuard(Option<Rc<Isolate>>);

/// Make `isolate` current until the guard drops. Free when it already is,
/// which is every call but the first on a VM's entry.
pub fn enter_isolate(isolate: &Rc<Isolate>) -> IsolateGuard {
    CURRENT_ISOLATE.with(|current| {
        if Rc::ptr_eq(&current.borrow(), isolate) {
            return IsolateGuard(None);
        }
        let previous = std::mem::replace(&mut *current.borrow_mut(), Rc::clone(isolate));
        IsolateGuard(Some(previous))
    })
}

impl Drop for IsolateGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.0.take() {
            CURRENT_ISOLATE.with(|current| *current.borrow_mut() = previous);
        }
    }
}

#[derive(Clone)]
pub enum Value {
    /// The unit value. Produced by a function that falls off the end or by a
    /// bare `return`. Not currently constructible from Blaze source.
    Nil,
    Int(i64),
    /// An integer too large for an `i64`.
    ///
    /// **Invariant: this never holds a value that would fit in an `i64`.**
    /// `Value::integer` is the only way to build one and demotes whenever it
    /// can, which is what keeps the rest of the language simple: `Int` and
    /// `BigInt` can never be two spellings of the same number, so equality,
    /// hashing, and `Key` need no cross-variant reasoning, and the `i64` fast
    /// path stays exactly as hot as it was.
    ///
    /// `Rc` because a `Value` is cloned constantly — every stack push, every
    /// slot store — and a `BigInt` owns a heap buffer.
    BigInt(Rc<num_bigint::BigInt>),
    Float(f64),
    Str(crate::text::Text),
    /// An immutable sequence of bytes, written `b"..."`.
    ///
    /// A separate type from `Str` because `Value::Str` holds a Rust `String`,
    /// which is *guaranteed* UTF-8 — so it cannot represent a PNG header, a
    /// hash digest, or a wire protocol frame at all. The two also index
    /// differently on purpose: a string yields characters and this yields
    /// integers, exactly as in Python 3, which is what stops a length in bytes
    /// being confused with a length in characters.
    ///
    /// `Rc<Vec<u8>>` and not `Rc<RefCell<..>>`: bytes are immutable, so there is
    /// no in-place mutation to observe. That is also why this needs no entry in
    /// the collector's registries — an immutable byte string cannot reference a
    /// container, so it can never be part of a cycle.
    Bytes(Rc<Vec<u8>>),
    Bool(bool),
    /// Lists have reference semantics, as in Python: binding one to a second
    /// name aliases it rather than copying, which is what makes in-place
    /// mutation (`xs[0] = 1`, `append`) observable.
    List(Rc<RefCell<Vec<Value>>>),
    /// Immutable, so shared: copying a tuple is a reference-count increment,
    /// where it used to copy every element.
    Tuple(Rc<[Value]>),
    /// A hashed set, with reference semantics and in-place mutation like
    /// Python's.
    ///
    /// It stores `Key`, not `Value`, which is what makes membership O(1) instead
    /// of a linear scan — and has a second consequence worth knowing: a `Key`
    /// can only contain other `Key`s, so a set can never hold a reference back
    /// to a container. Sets therefore cannot form a cycle and need no entry in
    /// the garbage collector's registries.
    Set(Rc<RefCell<HashSet<Key>>>),
    /// A lazy arithmetic sequence: start, stop (exclusive), step.
    ///
    /// `range` returns this rather than a list, so `for i in range(10000000)`
    /// allocates nothing. Length and indexing are both O(1) arithmetic, which is
    /// all the index-based `for` loop needs.
    /// `range(start, stop, step)`, behind an `Rc` to keep `Value` small: a
    /// range is made once per loop, while every value is copied constantly.
    Range(Rc<(i64, i64, i64)>),
    Dict(Rc<RefCell<FieldMap>>),
    /// The class name is shared, not owned: every load of an object clones
    /// its `Value`, and an owned `String` made that an allocation.
    Object(Rc<str>, Rc<RefCell<FieldMap>>),
    /// Fields, the receiver's *actual* class, the class to start method lookup
    /// from, and the method name. The two class names differ under `super`, and
    /// keeping the actual one is what preserves virtual dispatch: a method
    /// inherited from a base still sees overrides when it calls back on `self`.
    /// A method bound to its receiver; see `BoundMethodValue`. Behind an `Rc`
    /// for the same reason as `Class`.
    BoundMethod(Rc<BoundMethodValue>),
    /// A builtin function with its receiver already bound, so `xs.append(1)`
    /// dispatches to the same implementation as `append(xs, 1)`.
    /// A built-in method with its receiver: (receiver, method name, function).
    /// One `Rc`, which keeps `Value` small; it was three fields inline.
    BoundNative(Rc<(Value, &'static str, crate::builtins::Native)>),
    /// A function value together with the variables it captured. Captures are
    /// shared cells, so mutation is visible to the enclosing scope and to any
    /// sibling closure over the same variable.
    Closure(Rc<ClosureData>),
    /// Name, base classes in declaration order, methods, and constant field
    /// initializers copied into each new instance before `init` runs.
    /// Behind an `Rc` to keep `Value` small: every stack slot is as large as
    /// the largest variant, and inline this one made `Value` 104 bytes.
    Class(Rc<ClassValue>),
    /// A built-in type as a value: what `type(3)` returns and what `int`,
    /// `str`, and `list` are bound to. Holds Python's name for the type.
    /// Calling one calls the type's constructor; see `VM::type_ctors`.
    Type(Rc<str>),
    NativeFunction(fn(Vec<Value>) -> Result<Value, String>),
    /// A `@classmethod` with its class bound: the class value becomes the first
    /// argument, the way a `BoundMethod` supplies the instance. Carries the class
    /// name rather than the class value, which is looked up when called — a class
    /// lives in globals for the whole run, so the indirection costs nothing and
    /// keeps this variant cheap to clone.
    /// A classmethod bound to the class it was reached through: the class's
    /// name and the method's mangled name. Behind an `Rc` to keep `Value` small.
    BoundClassMethod(Rc<(String, String)>),
    /// A reference to a Blaze-defined function, by the name it is registered
    /// under (`"f"`, or `"Class.method"`).
    ///
    /// This was `Value::Str` for a long time, which made a function and a string
    /// the *same type*: `type(f)` said "string", any string whose text happened to
    /// match a function name was callable, and passing a non-function where one was
    /// expected reported a name lookup failure rather than a type error.
    ///
    /// It carries the function's entry point and signature, resolved once when
    /// the reference is made, so a call does no lookups at all; it used to
    /// carry only the name, which every call hashed against two tables.
    Function(Rc<FunctionRef>),
    /// A suspended function body: a generator.
    ///
    /// Holds its own frame *and* its own slice of the operand stack, because a
    /// `yield` can happen part-way through an expression and those operands have to
    /// come back when it resumes. Shared and mutable, since resuming is a side
    /// effect every holder must observe.
    Generator(Rc<RefCell<GenState>>),
    /// A suspended `async def` call.
    ///
    /// The same `GenState` a generator uses, because it is the same mechanism: a
    /// frame lifted off the stack, resumed with a value. Only the *driver*
    /// differs — an event loop rather than a `for` — and only the type keeps them
    /// apart, so a coroutine cannot be iterated and a generator cannot be
    /// awaited. Both would otherwise silently half-work.
    Coroutine(Rc<RefCell<GenState>>),
    /// A live cursor over something iterable, produced by `GetIter` and advanced
    /// by `ForIter`. Shared and mutable, because advancing it is a side effect the
    /// loop must see — and because a half-consumed iterator is a value a program
    /// can hold on to.
    Iterator(Rc<RefCell<IterState>>),
    /// A builtin that needs the VM: `sorted(xs, key=f)` has to *call* `f`, which
    /// a plain `NativeFunction` cannot do — it receives a flat `Vec<Value>` and
    /// has no way to push a frame. The second field is the receiver when the
    /// builtin was reached as a method (`xs.sort(...)`), mirroring `BoundNative`.
    NativeVm(&'static NativeVmDef, Option<Rc<Value>>),
}

/// A generator's suspended state.
///
/// The `Frame` is `crate::vm::Frame` rather than anything new: a generator *is* a
/// frame that has been lifted off the frame stack, which is the whole trick — the
/// VM already stores locals in a heap-allocated frame, so suspending one costs a
/// move rather than a copy of a machine stack.
/// A method bound to its receiver: the receiver's fields, its actual class
/// (so `self` stays virtual), the mangled `Owner.method` name it was found
/// under — kept whole so a call need not rebuild it — and the bare name.
#[derive(Debug, Clone)]
pub struct BoundMethodValue {
    pub fields: Rc<RefCell<FieldMap>>,
    pub class: Rc<str>,
    pub entry: Rc<MethodEntry>,
}

impl BoundMethodValue {
    /// The bare method name, the part of `Owner.method` after the owner.
    pub fn method(&self) -> &str {
        self.entry.mangled.rsplit('.').next().unwrap_or(&self.entry.mangled)
    }
}

/// A method as resolved for one class: what a call needs, looked up once and
/// shared by the method cache, the instance template (for `init`), and every
/// method bound from it -- so a call does no table lookups at all.
#[derive(Debug)]
pub struct MethodEntry {
    /// `Owner.method`, as the function table knows it.
    pub mangled: Rc<str>,
    pub start: usize,
    pub sig: Option<Rc<crate::compiler::FunctionSignature>>,
    pub kind: Option<crate::compiler::MethodKind>,
}

impl Value {
    pub fn bound_method(fields: Rc<RefCell<FieldMap>>, class: Rc<str>, entry: Rc<MethodEntry>) -> Value {
        Value::BoundMethod(Rc::new(BoundMethodValue { fields, class, entry }))
    }

    pub fn bound_class_method(class: String, mangled: String) -> Value {
        Value::BoundClassMethod(Rc::new((class, mangled)))
    }
}

/// A class as a value: its name, its bases as written, its methods' start
/// addresses, and its constant field defaults.
#[derive(Debug, Clone)]
pub struct ClassValue {
    pub name: String,
    pub extends: Vec<String>,
    pub methods: HashMap<String, usize>,
    /// The class attributes, `count = 0` in the class body. Mutable, because
    /// `C.count += 1` writes here; every copy of this class value shares the
    /// one table, so the write is seen wherever the class is reached. New
    /// instances are seeded from the current values.
    pub fields: Rc<RefCell<Vec<(String, Value)>>>,
}

pub struct GenState {
    /// `None` once the body has returned. A finished generator is inert, not an
    /// error, so it can be iterated again and simply yield nothing.
    pub frame: Option<crate::vm::Frame>,
    /// Operands the body had pushed when it suspended, restored on resume.
    pub stack: Vec<Value>,
    /// Set while the body is running, so re-entering it raises instead of
    /// corrupting the frame.
    pub running: bool,
    /// Whether the body has been entered at all. The first resume enters at the
    /// function's first instruction; every later one lands just past a `Yield` and
    /// must be handed that expression's value, so the two cases differ.
    pub started: bool,
    /// What the body's `return` handed back, kept for `yield from`.
    ///
    /// Plain iteration discards it — a generator's `return` ends the iteration
    /// rather than producing an item — but `x = yield from g()` binds it, which is
    /// the only way a delegating generator can get a result out of the one it
    /// delegated to.
    pub returned: Value,
    /// Set by `close()`: the body must not be resumed again, and `close()` on an
    /// already-closed generator is a no-op.
    pub closed: bool,
    /// `try` handlers the body had installed when it suspended.
    ///
    /// These have to travel with the generator. `try_handlers` is a stack on the
    /// VM, and a generator suspended inside a `try` leaves its entry on top —
    /// where the *next* error anywhere in the program finds it and unwinds into a
    /// `catch` belonging to a frame that is not even running. It jumps into the
    /// generator's handler with the caller's frame, which then executes the catch
    /// clause against the wrong slots.
    ///
    /// Frame and stack depths are stored **relative** to the generator's base,
    /// because a later resume happens at a different depth and an absolute one
    /// would truncate the wrong thing.
    pub handlers: Vec<TryHandler>,
}

/// What [`Instruction::MatchTest`] checks.
#[derive(Debug, Clone, PartialEq)]
pub enum MatchOp {
    /// A list or tuple of `least` elements — exactly that many unless the pattern
    /// carried a `...`, in which case at least that many.
    ///
    /// A string is deliberately **not** a sequence here. It is iterable, so
    /// `sequence_items` yields its characters, but `case [a, b]` matching `"ab"` is
    /// almost never what was meant; Python excludes `str` from sequence patterns
    /// for the same reason.
    Sequence { least: usize, exact: bool },
    /// A dict.
    Mapping,
    /// Has this key (a dict) or this field (an object).
    Has(Key),
    /// An instance of this class, or of anything extending it.
    Class(String),
    /// Exactly `true`, `false`, or `nil` — by *identity*, not `==`.
    ///
    /// Python's rule for these three literal patterns, and it matters now that
    /// `1 == true`: `case true` must still not match `1`. `None` here is `nil`.
    Singleton(Option<bool>),
}

/// An installed `try`: how deep the frame and operand stacks were when it was
/// entered, where its `catch` starts, and where its `finally` starts if it has
/// one. Unwinding restores the two depths before jumping.
pub type TryHandler = (usize, usize, usize, Option<usize>);

impl std::fmt::Debug for GenState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "GenState {{ suspended: {}, operands: {} }}",
            self.frame.is_some(),
            self.stack.len()
        )
    }
}

/// How an iterator produces its next value.
///
/// Two shapes, not more, because everything else reduces to one of them. A
/// container with positional access is walked by index; one without is
/// materialized once at `GetIter` time and then walked by index as well. Only a
/// user object with `__next__` genuinely needs to be asked each time.
#[derive(Debug)]
pub enum IterState {
    /// Positional walk. `Len` is re-read every step, so appending to a list while
    /// looping over it lengthens the loop — which is what the old index-loop `for`
    /// did, and changing it silently would be worse than keeping it.
    ///
    /// A `Range` lives here too: indexing one is O(1) arithmetic, so a huge range
    /// is still never materialized.
    Indexed { source: Value, index: usize },
    /// A user object asked for `__next__` each step, ending when it raises
    /// `StopIteration`.
    Object(Value),
    /// A generator, resumed a step at a time. Distinct from `Object` because it
    /// needs no method lookup and cannot raise `StopIteration` — the body simply
    /// runs out.
    Gen(Rc<RefCell<GenState>>),
    /// `map(f, src, ...)`. Every source is a `Value::Iterator`, so these compose:
    /// `map(f, filter(p, gen()))` is three states in a chain, each pulling one
    /// element from the next. Several sources means `f` is called with one element
    /// from each, and the shortest ends the map — as in CPython.
    Mapped { sources: Vec<Value>, func: Value },
    /// `filter(p, src)`. A nil predicate falls back to the element's own
    /// truthiness, as `filter(None, xs)` does in CPython. This is the one state
    /// that may pull *several* source elements per step.
    Filtered { source: Value, pred: Value },
    /// `enumerate(src, start)`, counting from `next`.
    Enumerated { source: Value, next: i64 },
    /// `zip(a, b, ...)`, stopping at whichever runs out first. `zip()` with no
    /// arguments is empty, so an all-sources-agreed step over zero sources must
    /// *not* yield an endless run of empty tuples — the state records that.
    Zipped { sources: Vec<Value> },
    /// Every element of every iterable `outer` yields, in turn -- what a
    /// comprehension with several `for` clauses is built from. `inner` is the
    /// iterator being drained, taken from `outer` only once the last one is
    /// spent, so it is created exactly when Python would create it.
    Chained { outer: Value, inner: Option<Value> },
}

/// A builtin with re-entrant access to the VM, and named parameters.
///
/// The names exist because the callbacks Python passes are keyword arguments —
/// `sorted(xs, key=f)`, not `sorted(xs, f)`. `Vec<Value>`-only builtins have no
/// parameter names to match, which is why `CallDynamic` rejects keywords for
/// them; this carries the list so the same call site can bind them.
pub struct NativeVmDef {
    /// Used in error messages, and as the method name when bound.
    pub name: &'static str,
    /// Every parameter in positional order, including the first. A keyword
    /// argument is matched against this list by name.
    pub params: &'static [&'static str],
    /// Arguments arrive padded to `params.len()` with `Nil` for anything the
    /// caller omitted, so the body reads them positionally and treats `Nil` as
    /// absent. That does mean an explicit `nil` is indistinguishable from an
    /// omitted argument — true of every default here (`key=nil` means "no key"),
    /// but worth knowing before adding a parameter where the difference matters.
    pub func: fn(&mut crate::vm::VM, Vec<Value>) -> Result<Value, String>,
}

impl NativeVmDef {
    /// Match a call's positional and keyword arguments onto `params`, padding
    /// with `Nil`. Rejects the two mistakes Python also rejects: an unknown
    /// keyword, and a keyword that a positional argument already filled.
    ///
    /// A trailing parameter spelled `*name` is variadic — it collects every
    /// remaining positional argument, which is how `print` takes any number of
    /// them. Python's own spelling, and it needs no extra field on the def (a
    /// `bool` would have to be written out on all twenty of them).
    ///
    /// The collected arguments arrive as a **tuple**, not a list. A list is
    /// registered with the collector on creation, so packing one per call put a
    /// `Weak` into `ALLOCATED_LISTS` on every single `print` — measured at 17% on a
    /// print loop. A tuple is a plain `Vec`, which is also the honest type: the
    /// pack is immutable by construction.
    pub fn bind(&self, mut args: Vec<Value>, kw: Option<&[String]>) -> Result<Vec<Value>, String> {
        let names = kw.unwrap_or(&[]);

        let has_vararg = self.params.iter().any(|p| p.starts_with('*'));
        // Fast path: no keyword arguments supplied and no variadic/kwarg parameters to unpack.
        if names.is_empty() && !has_vararg {
            if args.len() > self.params.len() {
                return Err(format!(
                    "{}() takes at most {} arguments, got {}",
                    self.name,
                    self.params.len(),
                    args.len()
                ));
            }
            args.resize(self.params.len(), Value::Nil);
            return Ok(args);
        }

        // A real parameter name that accepts keyword arguments: never `*rest`, `**options`, or `/posonly`.
        let named = |p: &str| !p.starts_with('*') && !p.starts_with('/');

        // If keywords were provided, but this function/method takes no keyword arguments at all:
        if !names.is_empty() && !self.params.iter().any(|p| named(p) || p.starts_with("**")) {
            return Err(format!("{}() takes no keyword arguments", self.name));
        }

        // Keyword arguments were pushed last, so they occupy the tail of `args`.
        let split = args.len() - names.len();
        let supplied: Vec<Value> = args.split_off(split);
        // A trailing `**name` collects the keywords no parameter claims, as
        // `def f(**kw)` does: `dict(a=1, b=2)`.
        let kwarg_at = self
            .params
            .last()
            .filter(|p| p.starts_with("**"))
            .map(|_| self.params.len() - 1);
        let mut extra = FieldMap::default();
        let unexpected = |name: &String| {
            format!("{}() got an unexpected keyword argument '{}'", self.name, name)
        };

        // The variadic marker need not be last. Anything declared after it is
        // **keyword-only**, exactly as in Python, because a positional argument
        // in that position would have been swallowed by the vararg instead.
        // `max(a, b, c)` needs that: without it the second and third operands
        // would silently bind to `key` and `default`.
        if let Some(at) = self
            .params
            .iter()
            .position(|p| p.starts_with('*') && !p.starts_with("**"))
        {
            let rest = &self.params[at][1..];
            if let Some(name) = names.iter().find(|n| n.as_str() == rest) {
                return Err(format!(
                    "{}() got an unexpected keyword argument '{}'",
                    self.name, name
                ));
            }
            let positional_before_vararg = args.len().min(at);
            if args.len() < at {
                args.resize(at, Value::Nil);
            }
            // `print(...)` has no fixed parameters at all, and `split_off(0)` would
            // copy the whole vector to hand it back. Taking it is free.
            let tail = if at == 0 {
                std::mem::take(&mut args)
            } else {
                args.split_off(at)
            };
            args.push(Value::Tuple((tail).into()));
            // Everything else may still be filled by keyword: the parameters
            // ahead of the vararg, and the keyword-only ones behind it.
            args.resize(self.params.len(), Value::Nil);
            for (name, value) in names.iter().zip(supplied) {
                match self.params.iter().position(|p| *p == name && named(p)) {
                    Some(i) => {
                        if i < at && i < positional_before_vararg {
                            return Err(format!(
                                "{}() got multiple values for argument '{}'",
                                self.name, name
                            ));
                        }
                        args[i] = value;
                    }
                    None if kwarg_at.is_some() => {
                        extra.insert(Key::from(name.as_str()), value);
                    }
                    None => return Err(unexpected(name)),
                }
            }
            if let Some(at) = kwarg_at {
                args[at] = Value::new_dict(extra);
            }
            return Ok(args);
        }

        let fixed = self.params.len() - usize::from(kwarg_at.is_some());
        if args.len() > fixed {
            return Err(format!(
                "{}() takes at most {} arguments, got {}",
                self.name,
                self.params.len(),
                args.len() + names.len()
            ));
        }
        let positional = args.len();
        args.resize(self.params.len(), Value::Nil);

        for (name, value) in names.iter().zip(supplied) {
            let Some(i) = self.params.iter().position(|p| *p == name && named(p)) else {
                if kwarg_at.is_some() {
                    extra.insert(Key::from(name.as_str()), value);
                    continue;
                }
                return Err(unexpected(name));
            };
            if i < positional {
                return Err(format!(
                    "{}() got multiple values for argument '{}'",
                    self.name, name
                ));
            }
            args[i] = value;
        }
        if let Some(at) = kwarg_at {
            args[at] = Value::new_dict(extra);
        }
        Ok(args)
    }
}

/// Sentinel catch target meaning "no catch clause": run `finally`, then keep
/// unwinding.
pub const NO_CATCH: usize = usize::MAX;

/// Where an imported module keeps one of its own globals: a key in the module's
/// namespace dict — the same dict the importer holds as the module.
///
/// One storage, so there is nothing to keep in step. Module-level names used to
/// live in the importer's globals under `mod.name`, with a *copy* exported in
/// the module dict at import time: a module function that updated its own
/// counter changed the global, and `mod.counter` went on reading the old copy.
#[derive(Debug)]
pub struct ModuleSlot {
    /// Always a `Value::Dict`: the module's namespace.
    pub namespace: Value,
    pub key: Key,
    /// `module.name`, for error messages.
    pub qualified: String,
}

/// Why a `finally` block was entered, as the VM hands it over.
///
/// Falling out of the `try` needs no marker — the compiler pushes `Nil` — so
/// only the three abnormal routes appear here. Each marker is a two-element
/// tuple `(reason, payload)`, an ordinary `Value` so that it can sit in the
/// statement's temporary, travel with a suspended generator's frame, and be
/// marked by the collector like anything else. Blaze code never sees one: the
/// temporary is compiler-generated and unnamed.
pub mod finally_reason {
    /// An error is in flight; the payload is the error value.
    pub const RAISE: i64 = 0;
    /// A `return` is waiting; the payload is the value being returned.
    pub const RETURN: i64 = 1;
    /// A `break`/`continue` is waiting; the payload is the address to resume at.
    pub const JUMP: i64 = 2;

    pub fn marker(reason: i64, payload: super::Value) -> super::Value {
        super::Value::Tuple((vec![super::Value::Int(reason), payload]).into())
    }
}

/// Where a closure's captured cell comes from in the enclosing frame.
#[derive(Debug, Clone, Copy)]
pub enum CaptureSrc {
    /// A celled local of the frame building the closure.
    Cell(u16),
    /// A cell that frame itself captured, for closures nested more than one deep.
    Captured(u16),
}

/// A closure: which function to run, and the cells it closed over.
#[derive(Debug)]
pub struct ClosureData {
    /// The function, resolved when the closure is made.
    pub function: Rc<FunctionRef>,
    pub captured: Vec<Rc<RefCell<Value>>>,
}

/// A Blaze function, resolved: its name, where its code starts, and how its
/// arguments bind. Python's function object, in effect -- a `def` makes one,
/// and a reference taken before a redefinition keeps the function it saw.
#[derive(Debug)]
pub struct FunctionRef {
    /// The name it is registered under (`"f"`, `"Class.method"`, `"inner#0"`);
    /// shared with every frame that runs it, for tracebacks.
    pub name: Rc<str>,
    pub start: usize,
    pub sig: Rc<crate::compiler::FunctionSignature>,
}

/// By name, as a function key compares: `Key` needs `Eq`.
impl PartialEq for FunctionRef {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}
impl Eq for FunctionRef {}

impl FunctionRef {
    pub fn new(name: &str, start: usize, sig: Rc<crate::compiler::FunctionSignature>) -> Rc<FunctionRef> {
        Rc::new(FunctionRef { name: Rc::from(name), start, sig })
    }
}

/// A class as Python shows it, qualified by its module: `<class '__main__.P'>`
/// for one the script declared, `<class 'shapes.Shape'>` for an imported one,
/// whose name already carries its module.
fn class_repr(name: &str) -> String {
    if name.contains('.') {
        format!("<class '{}'>", name)
    } else {
        format!("<class '__main__.{}'>", name)
    }
}

/// A string as `repr` shows it: quoted, with the backslash, the quote, and
/// every control character escaped -- `"a\nb"`, never a raw line break, so a
/// nested string always reads back as one value. Python's escapes for the
/// common three, `\xNN` for the rest.
fn quote_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Render a float so it stays visibly a float: `3.0`, not `3`. Without this an
/// integral float is indistinguishable from an int in output.
pub fn format_float(f: f64) -> String {
    if f.is_nan() {
        return "nan".to_string(); // Python's spelling; Rust's is `NaN`
    }
    if f.is_infinite() {
        return f.to_string(); // `inf` / `-inf`, as in Python
    }
    // Python's rule, and the reason this is not just `f.to_string()`: repr
    // switches to exponent notation once the decimal exponent leaves
    // `-4 <= e < 16`. Rust's `Display` never switches, so `1e30` printed as
    // `1000000000000000000000000000000` and `1e-7` as `0.0000001`.
    //
    // The exponent is that of the shortest round-tripping digits, which is
    // what Python reads. `log10` alone rounds near a power of ten --
    // `log10(9999999999999998.0)` is exactly 16.0 -- so there it is read off
    // the digits themselves.
    let exponent = if f == 0.0 {
        0
    } else {
        let log = f.abs().log10();
        if (log - log.round()).abs() < 1e-9 {
            let digits = format!("{:e}", f);
            digits
                .rsplit_once('e')
                .and_then(|(_, e)| e.parse().ok())
                .unwrap_or(log.floor() as i32)
        } else {
            log.floor() as i32
        }
    };
    if !(-4..16).contains(&exponent) {
        return format_exponential(f);
    }
    if f.fract() == 0.0 {
        // Kept visibly a float: `3.0`, not `3`.
        format!("{:.1}", f)
    } else {
        nearest_shortest(f, f.to_string())
    }
}

/// Rust's shortest round-tripping digits, with CPython's tie-break.
///
/// When the neighbouring last digit also reads back as `f`, there are two
/// shortest strings, and they can be equally far from `f`'s exact value:
/// 613641474706269.25 is .05 from both `...269.2` and `...269.3`. CPython
/// (David Gay's algorithm) takes the nearer, and on a tie the even digit;
/// Rust's formatter may take the other. `text` is a plain decimal or a
/// mantissa (`d.ddd` without the exponent), and the result keeps its form.
fn nearest_shortest(f: f64, text: String) -> String {
    nearest_shortest_scaled(f, text, 0)
}

/// As `nearest_shortest`, for a mantissa that stands for `text * 10^exp10`.
fn nearest_shortest_scaled(f: f64, text: String, exp10: i32) -> String {
    use num_bigint::BigInt;
    let Some(last) = text.chars().last().filter(|c| c.is_ascii_digit()) else {
        return text;
    };
    let reads_as = |candidate: &str| -> bool {
        format!("{}e{}", candidate, exp10).parse::<f64>().ok() == Some(f)
    };
    let digit = last as u8 - b'0';
    let stem = &text[..text.len() - 1];
    let mut best = text.clone();
    for alternative in [digit.wrapping_sub(1), digit + 1] {
        if alternative > 9 || (alternative == 0 && !stem.contains('.')) {
            continue;
        }
        let candidate = format!("{}{}", stem, alternative);
        if !reads_as(&candidate) {
            continue;
        }
        // Exact distances. A decimal `digits * 10^k` and f = m * 2^e are
        // both multiplied by 10^K10 * 2^K2, chosen to make every term an
        // integer, and compared there.
        let decimal = |text: &str| -> (BigInt, i64) {
            let negative = text.starts_with('-');
            let unsigned = text.trim_start_matches('-');
            let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
            let n: BigInt = format!("{}{}", whole, fraction).parse().unwrap_or_default();
            (if negative { -n } else { n }, exp10 as i64 - fraction.len() as i64)
        };
        let bits = f.to_bits();
        let biased = ((bits >> 52) & 0x7ff) as i64;
        let fraction = (bits & ((1u64 << 52) - 1)) as i64;
        let (mantissa, e2) = if biased == 0 {
            (fraction, -1074)
        } else {
            (fraction | (1 << 52), biased - 1075)
        };
        let m = BigInt::from(if f < 0.0 { -mantissa } else { mantissa });
        let (c0, k0) = decimal(&best);
        let (c1, k1) = decimal(&candidate);
        let k10 = (-k0.min(k1)).max(0);
        let k2 = (-e2).max(0);
        let pow = |base: u32, n: i64| BigInt::from(base).pow(n as u32);
        let scaled_decimal = |c: &BigInt, k: i64| c * pow(10, k + k10) * pow(2, k2);
        let scaled_f = &m * pow(2, e2 + k2) * pow(10, k10);
        let d0 = (scaled_decimal(&c0, k0) - &scaled_f).magnitude().clone();
        let d1 = (scaled_decimal(&c1, k1) - &scaled_f).magnitude().clone();
        let even = alternative % 2 == 0;
        if d1 < d0 || (d1 == d0 && even) {
            best = candidate;
        }
    }
    best
}

/// A float in Python's exponent form: `1e+30`, `1.5e-07`, `-2.5e+20`.
///
/// Rust writes `1e30`; Python writes `1e+30` and pads a single-digit exponent to
/// two. The mantissa comes from Rust's shortest round-tripping formatter, so no
/// precision is invented or lost.
fn format_exponential(f: f64) -> String {
    let text = format!("{:e}", f);
    let Some((mantissa, exponent)) = text.split_once('e') else {
        return text;
    };
    let mantissa = &nearest_shortest_scaled(f, mantissa.to_string(), exponent.parse().unwrap_or(0));
    let (sign, digits) = match exponent.strip_prefix('-') {
        Some(rest) => ('-', rest),
        None => ('+', exponent),
    };
    format!("{}e{}{:0>2}", mantissa, sign, digits)
}

thread_local! {
    /// Addresses of the containers currently being rendered.
    ///
    /// A structure that contains itself — `d["self"] = d`, `append(xs, xs)` —
    /// would otherwise recurse until the stack overflows, which *aborts the
    /// process*: not a catchable Blaze error, just a dead interpreter. CPython
    /// prints `{...}` for the repeated occurrence, and so does this.
    static RENDERING: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Marks a container as being rendered for as long as it is alive, so an early
/// return cannot leave a stale entry behind.
struct RenderGuard(usize);

impl RenderGuard {
    /// `None` if this container is already being rendered further up the stack.
    fn enter(addr: usize) -> Option<RenderGuard> {
        RENDERING.with(|r| {
            let mut seen = r.borrow_mut();
            if seen.contains(&addr) {
                None
            } else {
                seen.push(addr);
                Some(RenderGuard(addr))
            }
        })
    }
}

impl Drop for RenderGuard {
    fn drop(&mut self) {
        RENDERING.with(|r| {
            let mut seen = r.borrow_mut();
            if let Some(i) = seen.iter().rposition(|a| *a == self.0) {
                seen.remove(i);
            }
        });
    }
}

/// How an object is rendered. Returns `None` to fall through to the default
/// `<object Name>`.
///
/// This exists because a user's `__str__` is Blaze code, so running it needs the
/// VM — which `format_value` does not have and cannot have, since it is called
/// from error paths that hold no interpreter. Parameterising is the alternative
/// to a second copy of the whole function, and a copy would drift: the cycle
/// guard, the sorted keys, and the nested-string quoting all have to agree
/// between the two.
pub type ObjRender<'a> = &'a mut dyn FnMut(&Value, bool) -> Result<Option<String>, String>;

/// Render a value the way `print` should show it: collections show their
/// contents, and strings appear bare at the top level but quoted when nested
/// inside a collection (so `["a", "b"]` is distinguishable from `[a, b]`).
///
/// A container that appears inside itself renders as `[...]` or `{...}` rather
/// than recursing, matching CPython.
pub fn format_value(v: &Value, nested: bool) -> String {
    // The callback never fails, so neither can this.
    format_with(v, nested, &mut |_, _| Ok(None)).unwrap_or_else(|e| e)
}

/// A byte string as Blaze source would spell it: `b"ok\x00"`.
///
/// Printable ASCII is shown as itself and everything else as a `\xNN` escape,
/// which is Python's rule and the reason the rendering is readable for text-ish
/// data and unambiguous for binary. Double quotes, since Blaze has no single-
/// quoted string to fall back on the way Python does.
pub fn format_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 3);
    out.push_str("b\"");
    for &byte in bytes {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(byte as char),
            other => out.push_str(&format!("\\x{:02x}", other)),
        }
    }
    out.push('"');
    out
}

/// `format_value`, but objects are rendered by `obj` — which is how a user's
/// `__str__` reaches values *nested inside* a collection. See [`ObjRender`].
pub fn format_with(v: &Value, nested: bool, obj: ObjRender) -> Result<String, String> {
    Ok(match v {
        Value::Nil => "nil".to_string(),
        Value::Int(n) => n.to_string(),
        // No suffix and no separator: it is an `int`, and printing it any
        // differently would make the promotion visible where it should not be.
        Value::BigInt(n) => n.to_string(),
        Value::Float(f) => format_float(*f),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        // Always quoted, nested or not: an unquoted `b"..."` would be
        // indistinguishable from a string, which is the confusion the type
        // exists to prevent.
        Value::Bytes(b) => format_bytes(b),
        Value::Str(s) => {
            if nested {
                quote_str(s)
            } else {
                String::from(s.clone())
            }
        }
        Value::List(l) => {
            let Some(_guard) = RenderGuard::enter(Rc::as_ptr(l) as usize) else {
                return Ok("[...]".to_string());
            };
            // Snapshotted, not iterated in place: `obj` runs a `__str__`, which is
            // arbitrary Blaze code and may append to this very list — a second
            // borrow panics rather than raising. The clone is Rc bumps.
            let snapshot = l.borrow().clone();
            let mut items = Vec::with_capacity(snapshot.len());
            for i in &snapshot {
                items.push(format_with(i, true, obj)?);
            }
            format!("[{}]", items.join(", "))
        }
        Value::Tuple(t) => {
            let mut items = Vec::with_capacity(t.len());
            for i in t.iter() {
                items.push(format_with(i, true, obj)?);
            }
            if items.len() == 1 {
                format!("({},)", items[0])
            } else {
                format!("({})", items.join(", "))
            }
        }
        Value::Set(set) => {
            let borrowed = set.borrow();
            if borrowed.is_empty() {
                // `{}` is the empty *dict*, so an empty set needs its own
                // spelling; Python uses `set()` for the same reason.
                return Ok("set()".to_string());
            }
            let mut keys: Vec<&Key> = borrowed.iter().collect();
            // Sorted, like dict keys, so output does not vary between runs.
            keys.sort();
            // A `Key` can never hold an object, so no callback is needed here.
            let items: Vec<String> = keys
                .iter()
                .map(|k| format_value(&k.to_value(), true))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        // Shown by its bounds rather than its contents: printing a lazy range
        // should not be what materializes ten million values.
        Value::Range(range) => {
            let (start, stop, step) = (&range.0, &range.1, &range.2);
            if *step == 1 {
                format!("range({}, {})", start, stop)
            } else {
                format!("range({}, {}, {})", start, stop, step)
            }
        }
        Value::Dict(d) => {
            let Some(_guard) = RenderGuard::enter(Rc::as_ptr(d) as usize) else {
                return Ok("{...}".to_string());
            };
            // In insertion order, as Python prints a dict. Snapshotted for the
            // same reason as a list's contents.
            let snapshot = d.borrow().clone();
            let keys: Vec<&Key> = snapshot.keys().collect();
            let mut items = Vec::with_capacity(keys.len());
            for k in keys {
                // The key is rendered nested, so a string key keeps its quotes
                // and `{1: ..}` is distinguishable from `{"1": ..}`.
                items.push(format!(
                    "{}: {}",
                    format_value(&k.to_value(), true),
                    format_with(&snapshot[k], true, obj)?
                ));
            }
            format!("{{{}}}", items.join(", "))
        }
        Value::Object(n, fields) => {
            // An Error prints as its message, so `print(e)` reads naturally
            // while `e.kind` and `e.message` stay available.
            if &**n == "Error" {
                if let Some(Value::Str(m)) = fields.borrow().get(&Key::from("message")) {
                    return Ok(String::from(m.clone()));
                }
            }
            // A cycle guard is needed here too, and for the same reason: a
            // `__str__` that renders a field holding the object itself would
            // recurse until the process aborts.
            let Some(_guard) = RenderGuard::enter(Rc::as_ptr(fields) as usize) else {
                return Ok(format!("<object {}>", n));
            };
            match obj(v, nested)? {
                Some(rendered) => rendered,
                // A user error class with no `__str__` prints its message, as
                // a built-in kind does and as Python's `str(e)` does.
                None => {
                    let fields = fields.borrow();
                    match (fields.get(&Key::from("kind")), fields.get(&Key::from("message"))) {
                        (Some(Value::Str(_)), Some(Value::Str(message))) => String::from(message.clone()),
                        _ => format!("<object {}>", n),
                    }
                }
            }
        }
        Value::BoundMethod(b) => format!("<method {}.{}>", b.class, b.method()),
        Value::BoundNative(b) => format!("<method {}>", b.1),
        Value::Closure(c) => format!("<closure {}>", c.function.name),
        Value::Class(c) => class_repr(&c.name),
        Value::Type(name) => format!("<class '{}'>", name),
        Value::NativeFunction(_) => "<native fn>".to_string(),
        Value::NativeVm(d, recv) => match recv {
            Some(_) => format!("<method {}>", d.name),
            None => format!("<native fn {}>", d.name),
        },
        Value::Function(f) => format!("<function {}>", f.name),
        Value::BoundClassMethod(b) => format!("<classmethod {}>", b.1),
        // Deliberately opaque: rendering either would have to consume it.
        Value::Iterator(_) => "<iterator>".to_string(),
        Value::Generator(_) => "<generator>".to_string(),
        Value::Coroutine(_) => "<coroutine>".to_string(),
    })
}

/// How many values a `start..stop` range with this step yields — computed, not
/// counted, so `len(range(10000000))` is O(1).
pub fn range_len(start: i64, stop: i64, step: i64) -> usize {
    if step == 0 {
        return 0;
    }
    // Widened before subtracting: `stop - start` alone overflows i64 once the
    // bounds sit at opposite extremes.
    let (start, stop) = (start as i128, stop as i128);
    let span = if step > 0 { stop - start } else { start - stop };
    if span <= 0 {
        return 0;
    }
    let magnitude = step.unsigned_abs() as i128;
    // Round up, so a partial final stride still counts.
    ((span + magnitude - 1) / magnitude) as usize
}

impl Value {
    /// Wrap an arbitrary-precision integer, demoting it to `Int` when it fits.
    ///
    /// **The only way to build a `BigInt`.** Every operation that can produce one
    /// must come through here, because the whole language relies on the invariant
    /// that `Int` and `BigInt` are disjoint: two spellings of `5` would make
    /// `5 == 5` false through one path and true through another, and would strand
    /// a dict entry under a key no lookup could find.
    pub fn integer(n: num_bigint::BigInt) -> Value {
        use num_bigint::ToBigInt;
        // `try_into` on `&BigInt` is how the crate spells "does this fit?".
        match i64::try_from(&n) {
            Ok(small) => Value::Int(small),
            Err(_) => {
                debug_assert!(
                    i64::try_from(&n).is_err() && n.to_bigint().is_some(),
                    "BigInt must not hold an i64-sized value"
                );
                Value::BigInt(Rc::new(n))
            }
        }
    }

    /// This value as an arbitrary-precision integer, if it is one.
    ///
    /// `Int` and `BigInt` are the same type to a Blaze program — `type(x)` says
    /// `"int"` for both — so almost every integer operation wants this rather
    /// than a match on the variant.
    pub fn as_bigint(&self) -> Option<num_bigint::BigInt> {
        match self {
            Value::Int(n) => Some(num_bigint::BigInt::from(*n)),
            Value::Bool(b) => Some(num_bigint::BigInt::from(i64::from(*b))),
            Value::BigInt(n) => Some((**n).clone()),
            _ => None,
        }
    }

    /// The elements of a range, for the places that genuinely need them all,
    /// checked against the active isolate's collection length limit.
    pub fn try_range_to_vec(start: i64, stop: i64, step: i64) -> Result<Vec<Value>, String> {
        let len = range_len(start, stop, step);
        crate::sandbox::check_collection_len(len, std::mem::size_of::<Value>(), "range")?;
        Ok((0..len)
            .map(|i| Value::Int(start + i as i64 * step))
            .collect())
    }

    /// The elements of a range, for the places that genuinely need them all.
    pub fn range_to_vec(start: i64, stop: i64, step: i64) -> Vec<Value> {
        (0..range_len(start, stop, step))
            .map(|i| Value::Int(start + i as i64 * step))
            .collect()
    }

    pub fn new_dict(dict: impl Into<FieldMap>) -> Value {
        let rc = Rc::new(RefCell::new(dict.into()));
        let weak = Rc::downgrade(&rc);
        with_isolate(|isolate| isolate.dicts.borrow_mut().push(weak));
        Value::Dict(rc)
    }

    /// Build a set from values, rejecting any that cannot be a key.
    ///
    /// Unregistered on purpose: see the `Set` variant's note — a set holds only
    /// `Key`s, so it cannot take part in a cycle.
    pub fn new_set(items: impl IntoIterator<Item = Value>) -> Result<Value, String> {
        let mut set = HashSet::new();
        for v in items {
            set.insert(Key::of(&v)?);
        }
        Ok(Value::Set(Rc::new(RefCell::new(set))))
    }

    pub fn set_of_keys(keys: HashSet<Key>) -> Value {
        Value::Set(Rc::new(RefCell::new(keys)))
    }

    pub fn new_list(items: Vec<Value>) -> Value {
        let rc = Rc::new(RefCell::new(items));
        let weak = Rc::downgrade(&rc);
        with_isolate(|isolate| isolate.lists.borrow_mut().push(weak));
        Value::List(rc)
    }

    pub fn new_object(name: impl Into<Rc<str>>, dict: impl Into<FieldMap>) -> Value {
        let rc = Rc::new(RefCell::new(dict.into()));
        let weak = Rc::downgrade(&rc);
        with_isolate(|isolate| isolate.dicts.borrow_mut().push(weak));
        Value::Object(name.into(), rc)
    }
}

thread_local! {
    /// Addresses of container pairs currently being compared for equality, so
    /// cyclical data structures (e.g. `d["self"] = d`) do not recurse forever.
    static EQUALITY_PAIRS: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
}

struct EqGuard(usize, usize);

impl EqGuard {
    fn enter(a: usize, b: usize) -> Option<EqGuard> {
        EQUALITY_PAIRS.with(|p| {
            let mut pairs = p.borrow_mut();
            if pairs.iter().any(|&(x, y)| (x == a && y == b) || (x == b && y == a)) {
                None
            } else {
                pairs.push((a, b));
                Some(EqGuard(a, b))
            }
        })
    }
}

impl Drop for EqGuard {
    fn drop(&mut self) {
        EQUALITY_PAIRS.with(|p| {
            let mut pairs = p.borrow_mut();
            if let Some(i) = pairs.iter().rposition(|&(x, y)| x == self.0 && y == self.1) {
                pairs.remove(i);
            }
        });
    }
}

// Implement manual PartialEq because Rc<RefCell<...>> doesn't implement it easily without borrowing,
// and we just want to compare references for objects/dicts or values.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Nil, Value::Nil) => true,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            // Numeric comparison promotes across int/float, matching arithmetic.
            (Value::Int(a), Value::Float(b)) => (*a as f64) == *b,
            (Value::Float(a), Value::Int(b)) => *a == (*b as f64),
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Type(a), Value::Type(b)) => a == b,
            // `type(x) == "int"` predates type objects and is how Blaze code
            // tests a type, so a type still equals its name -- Python's or
            // Blaze's own (`"str"` or `"string"`) -- and a class its name.
            (Value::Type(t), Value::Str(s)) | (Value::Str(s), Value::Type(t)) => {
                **t == **s || crate::vm::blaze_type_alias(t).contains(&s.as_str())
            }
            (Value::Class(c), Value::Str(s)) | (Value::Str(s), Value::Class(c)) => c.name == *s,
            (Value::Bytes(a), Value::Bytes(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::BigInt(a), Value::BigInt(b)) => a == b,
            // A huge integer can still equal a float exactly -- `2 ** 100` and
            // `2.0 ** 100` are the same number. Compared without rounding the
            // integer, which would call two distinct integers equal.
            (Value::BigInt(a), Value::Float(f)) | (Value::Float(f), Value::BigInt(a)) => {
                float_eq_bigint(*f, a)
            }
            // A `BigInt` never holds an `i64`-sized value, so it cannot equal an
            // `Int` or a `Bool`. Said explicitly: the catch-all below returns
            // false anyway, but only by accident of ordering.
            (Value::BigInt(_), Value::Int(_) | Value::Bool(_))
            | (Value::Int(_) | Value::Bool(_), Value::BigInt(_)) => false,
            // A bool is a number too, so `1 == true` and `0 == false`, as in
            // Python. Not a nicety: `Key` has always unified them, so
            // `{1: "a", true: "b"}` is a single entry — and `==` disagreeing with
            // that meant one operation said the two values were the same and
            // another said they were different. The `match` corpus found it.
            (Value::Bool(a), Value::Int(b)) => i64::from(*a) == *b,
            (Value::Int(a), Value::Bool(b)) => *a == i64::from(*b),
            (Value::Bool(a), Value::Float(b)) => f64::from(u8::from(*a)) == *b,
            (Value::Float(a), Value::Bool(b)) => *a == f64::from(u8::from(*b)),
            // Structural, like Python. The pointer check short-circuits the
            // self-referential case, and EqGuard prevents cycle recursion.
            (Value::List(a), Value::List(b)) => {
                if Rc::ptr_eq(a, b) {
                    return true;
                }
                let a_borrow = a.borrow();
                let b_borrow = b.borrow();
                if a_borrow.len() != b_borrow.len() {
                    return false;
                }
                let addr_a = Rc::as_ptr(a) as usize;
                let addr_b = Rc::as_ptr(b) as usize;
                let Some(_guard) = EqGuard::enter(addr_a, addr_b) else {
                    return true;
                };
                for (v1, v2) in a_borrow.iter().zip(b_borrow.iter()) {
                    if v1 != v2 {
                        return false;
                    }
                }
                true
            }
            (Value::Tuple(a), Value::Tuple(b)) => a == b,
            // Ranges compare as the sequences they denote, as in Python:
            // `range(0) == range(5, 5)`, and `range(0, 3, 2) == range(0, 4, 2)`.
            (Value::Range(a), Value::Range(b)) => {
                let (la, lb) = (range_len(a.0, a.1, a.2), range_len(b.0, b.1, b.2));
                la == lb && (la == 0 || (a.0 == b.0 && (la == 1 || a.2 == b.2)))
            }
            (Value::Set(a), Value::Set(b)) => Rc::ptr_eq(a, b) || *a.borrow() == *b.borrow(),
            (Value::Dict(a), Value::Dict(b)) => {
                if Rc::ptr_eq(a, b) {
                    return true;
                }
                let a_borrow = a.borrow();
                let b_borrow = b.borrow();
                if a_borrow.len() != b_borrow.len() {
                    return false;
                }
                let addr_a = Rc::as_ptr(a) as usize;
                let addr_b = Rc::as_ptr(b) as usize;
                let Some(_guard) = EqGuard::enter(addr_a, addr_b) else {
                    return true;
                };
                for (k, v1) in a_borrow.iter() {
                    match b_borrow.get(k) {
                        Some(v2) if v1 == v2 => {}
                        _ => return false,
                    }
                }
                true
            }
            (Value::Object(_, a), Value::Object(_, b)) => Rc::ptr_eq(a, b),
            // A class is its name: names are unique in a VM, since an imported
            // module's classes are namespaced. With no arm here, `A == A` was
            // false — and so was `A is A`, which falls through to this.
            (Value::Class(a), Value::Class(b)) => a.name == b.name,
            // Two references to the same function are equal. This held for free
            // while a function *was* its name as a string; separating the types
            // means saying so.
            (Value::Function(a), Value::Function(b)) => a.name == b.name,
            (Value::BoundClassMethod(a), Value::BoundClassMethod(b)) => {
                a == b
            }
            // Identity for the rest: a closure, generator, or iterator has state,
            // and no structural comparison of it would be meaningful.
            (Value::Closure(a), Value::Closure(b)) => Rc::ptr_eq(a, b),
            (Value::Generator(a), Value::Generator(b)) => Rc::ptr_eq(a, b),
            (Value::Coroutine(a), Value::Coroutine(b)) => Rc::ptr_eq(a, b),
            (Value::Iterator(a), Value::Iterator(b)) => Rc::ptr_eq(a, b),
            _ => false, // Native functions, classes, and bound methods do not compare
        }
    }
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Nil => write!(f, "nil"),
            Value::Int(n) => write!(f, "{}", n),
            Value::BigInt(n) => write!(f, "{}", n),
            Value::Float(n) => write!(f, "{}", format_float(*n)),
            Value::Str(s) => write!(f, "\"{}\"", s),
            Value::Bytes(b) => write!(f, "{}", format_bytes(b)),
            Value::Bool(b) => write!(f, "{}", if *b { "true" } else { "false" }),
            Value::List(l) => write!(f, "{:?}", l.borrow()),
            Value::Tuple(t) => write!(f, "({:?})", t),
            Value::Set(s) => write!(f, "{{{:?}}}", s),
            Value::Range(r) => write!(f, "range({}, {}, {})", r.0, r.1, r.2),
            Value::Dict(d) => write!(f, "{:?}", d.borrow()),
            Value::Object(n, _) => write!(f, "<object {}>", n),
            Value::BoundMethod(b) => write!(f, "<method {}.{}>", b.class, b.method()),
            Value::BoundNative(b) => write!(f, "<method {}>", b.1),
            Value::Closure(c) => write!(f, "<closure {}>", c.function.name),
            Value::Class(c) => write!(f, "{}", class_repr(&c.name)),
            Value::Type(name) => write!(f, "<class '{}'>", name),
            Value::NativeFunction(_) => write!(f, "<native fn>"),
            Value::NativeVm(d, _) => write!(f, "<native fn {}>", d.name),
            Value::Function(func) => write!(f, "<function {}>", func.name),
            Value::BoundClassMethod(b) => write!(f, "<classmethod {}>", b.1),
            Value::Iterator(_) => write!(f, "<iterator>"),
            Value::Generator(_) => write!(f, "<generator>"),
            Value::Coroutine(_) => write!(f, "<coroutine>"),
        }
    }
}

/// How `CallDynamic` finds its operands on the stack.
///
/// A call's argument count is fixed at compile time, which is the whole reason
/// `f(*xs)` needed anything new: the length of `xs` is not known until it
/// exists. `Spread` moves the positional arguments into a single list built at
/// run time, leaving only the keyword count static.
///
/// Splitting this out rather than adding a second call instruction keeps the
/// ~250 lines of callee dispatch — native, closure, bound method, class — in one
/// place. Only the few lines that gather the operands differ.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Args {
    /// This many operands, pushed in order. Every call that does not spread.
    Fixed(usize),
    /// A list of the positional arguments sits below this many keyword values.
    Spread(usize),
    /// As `Spread`, and above the keyword values sits a dict of further keyword
    /// arguments — `f(**d)`, whose *names* are not known until it runs.
    SpreadMap(usize),
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum Instruction {
    Push(Value),
    Add, Sub, Mul, Div, FloorDiv, Mod, Pow,
    Eq, NotEq, Gt, Lt, LessEq, GreaterEq, And, Or, Not,
    /// Unary negation.
    Neg,
    /// Membership test: `needle in haystack`.
    Contains,
    /// Reference identity.
    Identical,
    BitAnd, BitOr, BitXor, Shl, Shr,
    /// Bitwise complement.
    BitNot,
    /// Remove `container[index]`; both are popped.
    DeleteIndex,
    /// Bind the parent class's implementation of a method to the current `self`.
    LoadSuperMethod(String),
    Pop,
    /// Build a closure over the named function, capturing the listed cells from
    /// the current frame. The compiler emits the capture list in resolver order.
    MakeClosure(String, Vec<CaptureSrc>),
    /// Read/write a local that lives in a cell because a nested function reads it.
    LoadCell(u16),
    StoreCell(u16),
    /// Read a variable captured from an enclosing scope.
    LoadCaptured(u16),
    StoreCaptured(u16),
    /// Duplicate the top of the stack. Used by short-circuiting `and`/`or`.
    Dup,
    /// Duplicate the top two stack entries, preserving their order. Lets a
    /// compound assignment read `target[index]` without re-evaluating either.
    Dup2,
    /// Mark a name as global for the current frame, so later `Store`s to it
    /// write to the global scope.
    DeclareGlobal(String),
    /// Read a function-local by slot index.
    LoadLocal(u16),
    /// Write a function-local by slot index.
    StoreLocal(u16),
    /// Read a module-level binding by name.
    LoadGlobal(String),
    /// A module's own global, read from its namespace dict. See [`ModuleSlot`].
    LoadModuleGlobal(Rc<ModuleSlot>),
    /// A module's own global, written to its namespace dict.
    StoreModuleGlobal(Rc<ModuleSlot>),
    /// Write a module-level binding by name.
    StoreGlobal(String),
    Store(String),
    Load(String),
    Len,
    Jump(usize),
    JumpIfFalse(usize),
    JumpIfTrue(usize),
    Halt,
    Call(String, usize),
    /// Where the operands are, and — when the call had keyword arguments — the
    /// names of the trailing ones.
    ///
    /// The instruction is cloned on every dispatch, so the common keyword-free
    /// call must stay allocation-free: `None` costs nothing and `Some` is a
    /// refcount bump.
    CallDynamic(Args, Option<Rc<Vec<String>>>),
    Return,
    /// Pop an error value; push whether it is one of these types.
    ///
    /// A `catch e (TypeError)` clause emits this. It never raises: a value that
    /// is not an error at all simply does not match, so the next clause — or the
    /// re-throw at the end of the chain — gets its turn.
    MatchError(Rc<Vec<String>>),
    MakeList(usize),
    MakeTuple(usize),
    MakeSet(usize),
    MakeDict(usize),
    Index,
    SetIndex,
    /// Pop the context value and push what `with ... as` should bind: the
    /// result of `__enter__` if the class defines one, else the value itself.
    WithEnter,
    /// Pop the context value and release it: `__exit__` if defined, otherwise
    /// close it if it is a live file handle. Anything else is left alone.
    WithExit,
    /// Pops the replacement, step, end, start, then the list. A contiguous
    /// slice may change the list's length; an extended one may not.
    SetSlice,
    /// Pops step, end, start, then the list, and removes those elements.
    DeleteSlice,
    /// Pop a sequence and push its elements, requiring exactly this many.
    /// Backs `a, b = xs`.
    Unpack(usize),
    /// Pop a sequence and push its first `before` elements, a list of the
    /// middle, and its last `after` -- requiring at least `before + after`.
    /// Backs `first, *rest = xs`.
    UnpackStar { before: usize, after: usize },
    /// Pop a value and a list, append, push nothing. The comprehension
    /// accumulator, kept off the stack so the loop body can use it freely.
    AppendTo,
    /// Pop a value, a key, and a dict, insert, push nothing.
    InsertInto,
    /// Pop a list and push a set of its distinct elements, order preserved.
    ToSet,
    /// Pop a sequence and push it as a list.
    ///
    /// What a `...rest` binds. CPython's `*rest` always produces a list, even
    /// when the subject was a tuple, so slicing alone is not enough: a slice
    /// preserves the container type.
    ToList,
    /// Normalize the value a `for` loop is about to walk.
    ///
    /// Pop an iterable and push a `Value::Iterator` over it — Python's `iter()`.
    ///
    /// A container with no positional access (set, dict) is materialized here,
    /// once, rather than inside `ForIter`, which would make iterating an
    /// n-element container O(n²). A list stays aliased so in-place mutation is
    /// visible, and a range stays lazy so a huge one costs nothing.
    ///
    /// A user object is asked for `__iter__` first, then `__next__`, then falls
    /// back to `__len__`/`__getitem__` — the protocol Blaze had before this
    /// existed, kept so classes written against it still work.
    GetIter,
    /// Suspend the running generator, handing the popped value to whoever resumed
    /// it.
    ///
    /// Implemented by *popping its own frame* and stashing it, so the dispatch
    /// loop's existing "have we unwound to `base_depth`?" check ends the run with
    /// no extra per-instruction test — the first attempt used a flag checked every
    /// instruction and cost 7%.
    ///
    /// On resume, the value passed to `send` is pushed where this instruction's
    /// result belongs, which is what makes `x = yield v` work.
    /// Pop a value and push whether it has the shape a pattern requires.
    ///
    /// One instruction with a small operand rather than five, and it pushes a bool
    /// rather than jumping, so the existing `JumpIfFalse` does the branching and
    /// `optimize_bytecode` needs no new arm. The tests are all *non-raising*: a
    /// pattern that does not apply must fall through to the next `case`, not
    /// error, which is why `Len` and `GetProperty` cannot be used for them.
    MatchTest(MatchOp),
    Yield,
    /// One step of a `yield from` delegation.
    ///
    /// Pops the sub-iterator and the value to send into it. Pushes the next value
    /// for the following `Yield` to hand on, or — when the sub-iterator is spent —
    /// pushes *its* return value and jumps to the operand, which is where the
    /// `yield from` expression's own value is expected.
    ///
    /// This cannot be a `for` loop over the sub-iterator, which is how delegation
    /// used to be spelled: a loop has nowhere to route a `send` value through, and
    /// no way to see the return value at the end.
    SendIter(usize),
    /// Pop an iterator and either push its next value, or jump when it is spent.
    ///
    /// The whole loop condition, in one instruction: there is no counter to bump,
    /// which is why `continue` can jump straight back to the loop head. The
    /// index-loop `for` it replaced needed `continue` patched to a separate
    /// increment, and patching it to the head instead hung the program.
    ForIter(usize),
    /// Read one name out of the module dict on top of the stack, leaving the
    /// module in place. Carries the module name only so a missing member reports
    /// as a failed import rather than as a dict lookup.
    ImportMember(String, String),
    /// Pops step, end, start, then the sequence. Absent bounds are pushed as
    /// `Nil` so the operand count is fixed.
    Slice,
    /// Catch target, and an optional finally target that must run either way.
    SetupTry(usize, Option<usize>),
    /// Raise the value on top of the stack.
    Throw,
    /// End of a finally block. Pops the reason the block was entered with (see
    /// [`finally_reason`]) and carries it on: re-raise the error, resume the
    /// `return`, or jump where the `break`/`continue` was going. `Nil` — the
    /// block was fallen into — simply continues.
    EndFinally,
    /// Drop the innermost handler, at the natural end of a `try` block.
    ClearTry,
    /// Leave a `try` block early, as `break` and `continue` do.
    ///
    /// Like `ClearTry`, but it also runs the block's `finally` if it has one,
    /// resuming at the instruction *after* this one. That is what makes nested
    /// blocks chain: the compiler emits one `ExitTry` per enclosing `try` and
    /// then the jump, so each finally resumes into the next `ExitTry` and the
    /// last resumes into the jump — with no target for the compiler to patch.
    ExitTry,
    /// Class name and the number of constructor arguments on the stack.
    Instantiate(String, usize, Option<Rc<Vec<String>>>),
    /// The name as a `Text`, so a new field's key is a reference-count bump
    /// rather than an allocation: `init` adds every field it sets.
    SetProperty(crate::text::Text),
    Import(String),
    GetProperty(String),
    /// `obj.name(args)` with `count` positional arguments: the receiver is on
    /// top, its arguments below, and the very next instruction is the
    /// `CallDynamic` that would call `obj.name`. When the receiver is an
    /// object with a plain method, or a built-in value with a built-in method,
    /// this makes the call itself -- no bound method allocated -- and skips
    /// that `CallDynamic`. Otherwise it is exactly `GetProperty(name)`, and
    /// the `CallDynamic` runs as it always did. CPython's LOAD_METHOD idea.
    CallMethod(String, usize),

    // --- Fused instructions -------------------------------------------------
    //
    // Each stands for a short run of ordinary instructions and **replaces only
    // the first of them**; the rest stay where they were. On two integers the
    // fast path does the whole run and skips past it. On anything else -- a
    // float, an overflow, a zero divisor, an object with `__add__` -- it is
    // exactly the instruction it replaced, and the untouched originals after it
    // run as they always did. So no jump target moves, the spans stay
    // parallel, and a jump into the middle of a run lands on correct code.
    // `compiler::fuse` makes them, after every other pass.
    /// `LoadLocal(slot); Push(Int(value)); <op>`.
    LocalConstOp(u16, i64, IntOp),
    /// `LoadLocal(slot); Push(Int(value)); <op>; StoreLocal(store)` -- `i += 1`.
    LocalConstOpStore(u16, i64, IntOp, u16),
    /// `LoadLocal(slot); Push(Int(value)); <comparison>; JumpIfFalse(target)`
    /// -- a loop's test.
    LocalConstBranch(u16, i64, IntOp, usize),
    /// `LoadLocal(a); LoadLocal(b); <op>`.
    LocalLocalOp(u16, u16, IntOp),
    /// `Push(Int(value)); <op>`, the left operand already on the stack.
    ConstOp(i64, IntOp),
    /// `LoadLocal(iterator); ForIter(target); StoreLocal(variable)` -- the
    /// head of every `for` loop.
    ForLocal(u16, usize, u16),
    /// `LoadLocal(slot); GetProperty(name)` -- `self.x`.
    LocalProperty(u16, String),
    /// `LoadGlobal(name); CallDynamic(Fixed(count), None)` -- calling a
    /// top-level function. The one fused instruction `unfused` does not
    /// rewrite: the general arm treats it as `LoadGlobal` directly, which saves
    /// copying the name on every call to a builtin. An import rewrites it back
    /// to the module's own slot, as it does `LoadGlobal`.
    CallGlobal(String, usize),
}

/// An arithmetic or comparison instruction that a fused instruction carries,
/// for its integer fast path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntOp {
    Add,
    Sub,
    Mul,
    Mod,
    FloorDiv,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Lt,
    Gt,
    LessEq,
    GreaterEq,
    Eq,
    NotEq,
}

impl Value {
    /// Whether dropping this frees nothing: nil, a bool, an integer, a float.
    #[inline(always)]
    pub fn is_plain(&self) -> bool {
        matches!(self, Value::Nil | Value::Int(_) | Value::Float(_) | Value::Bool(_))
    }
}

/// `*slot = value`, skipping the destructor -- an out-of-line call through a
/// match on every variant -- when the old value owns nothing, which in a hot
/// loop is nearly always. Forgetting a plain value is exactly dropping it.
#[inline(always)]
pub fn overwrite(slot: &mut Value, value: Value) {
    discard(std::mem::replace(slot, value));
}

/// Drop `value`, without the destructor call when it owns nothing.
#[inline(always)]
pub fn discard(value: Value) {
    if value.is_plain() {
        std::mem::forget(value);
    } else {
        drop(value);
    }
}

impl IntOp {
    #[inline(always)]
    pub fn of(instruction: &Instruction) -> Option<IntOp> {
        Some(match instruction {
            Instruction::Add => IntOp::Add,
            Instruction::Sub => IntOp::Sub,
            Instruction::Mul => IntOp::Mul,
            Instruction::Mod => IntOp::Mod,
            Instruction::FloorDiv => IntOp::FloorDiv,
            Instruction::BitAnd => IntOp::BitAnd,
            Instruction::BitOr => IntOp::BitOr,
            Instruction::BitXor => IntOp::BitXor,
            Instruction::Shl => IntOp::Shl,
            Instruction::Shr => IntOp::Shr,
            Instruction::Lt => IntOp::Lt,
            Instruction::Gt => IntOp::Gt,
            Instruction::LessEq => IntOp::LessEq,
            Instruction::GreaterEq => IntOp::GreaterEq,
            Instruction::Eq => IntOp::Eq,
            Instruction::NotEq => IntOp::NotEq,
            _ => return None,
        })
    }

    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            IntOp::Lt | IntOp::Gt | IntOp::LessEq | IntOp::GreaterEq | IntOp::Eq | IntOp::NotEq
        )
    }

    /// The result on two `i64`s, or `None` where the general instruction must
    /// decide: an overflow (it promotes), a zero divisor (it raises), or a
    /// shift that may not fit -- the same cases its own integer path declines.
    #[inline(always)]
    pub fn apply(self, a: i64, b: i64) -> Option<Value> {
        Some(match self {
            IntOp::Add => Value::Int(a.checked_add(b)?),
            IntOp::Sub => Value::Int(a.checked_sub(b)?),
            IntOp::Mul => Value::Int(a.checked_mul(b)?),
            IntOp::Mod => Value::Int(crate::vm::int_mod(a, b).ok()??),
            IntOp::FloorDiv => Value::Int(crate::vm::int_floor_div(a, b).ok()??),
            IntOp::BitAnd => Value::Int(a & b),
            IntOp::BitOr => Value::Int(a | b),
            IntOp::BitXor => Value::Int(a ^ b),
            IntOp::Shr if (0..64).contains(&b) => Value::Int(a >> b),
            IntOp::Shl if (0..63).contains(&b) => {
                let shifted = a << b;
                if shifted >> b != a {
                    return None;
                }
                Value::Int(shifted)
            }
            IntOp::Shl | IntOp::Shr => return None,
            _ => Value::Bool(self.compare(a, b)),
        })
    }

    /// A comparison's answer; the arithmetic ones are never asked.
    #[inline(always)]
    pub fn compare(self, a: i64, b: i64) -> bool {
        match self {
            IntOp::Lt => a < b,
            IntOp::Gt => a > b,
            IntOp::LessEq => a <= b,
            IntOp::GreaterEq => a >= b,
            IntOp::Eq => a == b,
            IntOp::NotEq => a != b,
            _ => false,
        }
    }
}

impl Instruction {
    /// The instruction a fused one replaced, which is what it does whenever its
    /// fast path does not apply. `None` for an ordinary instruction.
    pub fn unfused(&self) -> Option<Instruction> {
        Some(match *self {
            Instruction::LocalConstOp(slot, ..)
            | Instruction::LocalConstOpStore(slot, ..)
            | Instruction::LocalConstBranch(slot, ..)
            | Instruction::LocalLocalOp(slot, ..)
            | Instruction::ForLocal(slot, ..)
            | Instruction::LocalProperty(slot, _) => Instruction::LoadLocal(slot),
            Instruction::ConstOp(value, _) => Instruction::Push(Value::Int(value)),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod key_tests {
    #[test]
    fn a_borrowed_name_finds_its_field() {
        use super::{Key, StrKey};
        let mut map = std::collections::HashMap::new();
        for name in ["x", "", "longer_field_name", "ünïcode"] {
            map.insert(Key::from(name), name.len());
        }
        map.insert(Key::Int(1), 99);
        for name in ["x", "", "longer_field_name", "ünïcode"] {
            assert_eq!(map.get(StrKey(name).view()), Some(&name.len()), "{name}");
        }
        assert_eq!(map.get(StrKey("1").view()), None);
        assert_eq!(map.get(StrKey("missing").view()), None);
    }

    use super::*;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    fn hash_of(k: &Key) -> u64 {
        let mut h = DefaultHasher::new();
        k.hash(&mut h);
        h.finish()
    }

    /// The invariant the whole bignum representation rests on: a `BigInt` never
    /// holds a value an `i64` could.
    ///
    /// Two spellings of the same number would make `==` answer differently
    /// depending on how each side was computed, and would strand a dict entry
    /// under a key no lookup could find. `Value::integer` is the only constructor
    /// for exactly this reason.
    #[test]
    fn a_bigint_never_holds_an_i64() {
        use num_bigint::BigInt;
        let boundary = [
            BigInt::from(0),
            BigInt::from(1),
            BigInt::from(-1),
            BigInt::from(i64::MAX),
            BigInt::from(i64::MIN),
            BigInt::from(i64::MAX) + 1,
            BigInt::from(i64::MIN) - 1,
            BigInt::from(i64::MAX) * 2,
        ];
        for n in boundary {
            let fits = i64::try_from(&n).is_ok();
            match Value::integer(n.clone()) {
                Value::Int(_) => assert!(fits, "{} fits and must demote", n),
                Value::BigInt(_) => assert!(!fits, "{} fits and must not stay big", n),
                other => panic!("integer() produced {:?}", other),
            }
        }
    }

    /// A promoted value that comes back into range must be equal to, and hash
    /// like, the small one -- which follows from the invariant, and is the
    /// property a program actually observes.
    #[test]
    fn a_value_that_grows_and_shrinks_is_unchanged() {
        use num_bigint::BigInt;
        let grown = Value::integer(BigInt::from(i64::MAX) + 1);
        let shrunk = Value::integer(BigInt::from(i64::MAX) + 1 - 1);
        assert!(matches!(grown, Value::BigInt(_)));
        assert_eq!(shrunk, Value::Int(i64::MAX));
        assert_eq!(
            hash_of(&Key::of(&shrunk).unwrap()),
            hash_of(&Key::Int(i64::MAX))
        );
        assert_ne!(grown, shrunk);
    }

    /// A huge integer and an integral float of the same value are one key, so
    /// they must hash alike -- the same contract `Int` and `Float` have, at a
    /// magnitude where rounding would otherwise decide it.
    #[test]
    fn a_big_key_and_an_equal_float_agree() {
        use num_bigint::BigInt;
        // 2^64 is exactly representable as an f64, so the two really are equal.
        let big = Key::Big(BigInt::from(2u64).pow(64));
        let float = Key::Float((2f64.powi(64)).to_bits());
        assert_eq!(big, float);
        assert_eq!(hash_of(&big), hash_of(&float));

        // ...and 2^64 + 1 is not: it has no f64 of its own, so it must not
        // collide with the float that 2^64 rounds to.
        let off_by_one = Key::Big(BigInt::from(2u64).pow(64) + 1);
        assert_ne!(off_by_one, float);
    }

    /// `==` on values and `==` on the keys they project to must agree.
    ///
    /// They did not: `Key` unified `1`, `1.0`, and `true` from the start, while
    /// `Value` treated a bool as unrelated to a number. So `{1: "a", true: "b"}`
    /// was one entry and `1 == true` was false at the same time, and `1 in {true}`
    /// disagreed with `1 in [true]` -- a set goes through `Key`, a list through
    /// `PartialEq`. Neither failed loudly; they just gave different answers to the
    /// same question.
    #[test]
    fn value_equality_agrees_with_key_equality() {
        let values = [
            Value::Nil,
            Value::Bool(true),
            Value::Bool(false),
            Value::Int(0),
            Value::Int(1),
            Value::Int(2),
            Value::integer(num_bigint::BigInt::from(i64::MAX) + 1),
            Value::integer(num_bigint::BigInt::from(i64::MIN) - 1),
            Value::Float(0.0),
            Value::Float(1.0),
            Value::Float(1.5),
            Value::Str(crate::text::Text::from("1".to_string())),
            Value::Str(crate::text::Text::from("a".to_string())),
            // A byte string and the text of the same characters are different
            // types, so they must be different keys -- and `Hash` has to agree,
            // or one of them becomes unreachable in a dict.
            Value::Bytes(std::rc::Rc::new(b"a".to_vec())),
            Value::Bytes(std::rc::Rc::new(b"1".to_vec())),
            Value::Bytes(std::rc::Rc::new(Vec::new())),
        ];
        for a in &values {
            for b in &values {
                let as_values = a == b;
                let as_keys = Key::of(a).unwrap() == Key::of(b).unwrap();
                assert_eq!(
                    as_values, as_keys,
                    "{:?} vs {:?}: `==` says {}, `Key` says {}",
                    a, b, as_values, as_keys
                );
            }
        }
    }

    /// The contract a `HashMap` relies on: equal keys must hash equally.
    /// Breaking it does not fail loudly -- it strands an entry where no lookup
    /// will ever find it -- so this is checked exhaustively over the numeric
    /// tower, where `Key` deliberately unifies three variants.
    fn assert_same_key(a: Key, b: Key) {
        assert_eq!(a, b, "{:?} and {:?} should be one key", a, b);
        assert_eq!(
            hash_of(&a),
            hash_of(&b),
            "{:?} and {:?} compare equal but hash differently",
            a,
            b
        );
        assert_eq!(a.cmp(&b), std::cmp::Ordering::Equal, "and must not order");
    }

    fn assert_distinct(a: Key, b: Key) {
        assert_ne!(a, b, "{:?} and {:?} should be different keys", a, b);
    }

    #[test]
    fn a_function_key_is_not_the_string_of_its_name() {
        // The whole point of separating `Value::Function` from `Value::Str`: they
        // are different types, so they must be different keys. If `Hash` gave them
        // the same bucket *and* `PartialEq` called them unequal, one of the two
        // entries would still be findable and the other would not -- reachable only
        // by luck of probe order.
        assert_distinct(Key::Func(test_function("f")), Key::Str("f".into()));
        assert_same_key(Key::Func(test_function("f")), Key::Func(test_function("f")));
        assert_distinct(Key::Func(test_function("f")), Key::Func(test_function("g")));
    }

    #[test]
    fn a_dict_holds_a_function_and_its_name_separately() {
        // The behavioural form of the test above: both entries must survive and
        // both must be retrievable.
        let mut map = FieldMap::default();
        map.insert(Key::Func(test_function("f")), Value::Int(1));
        map.insert(Key::Str("f".into()), Value::Int(2));
        assert_eq!(map.len(), 2, "a function and a string collided");
        assert_eq!(map.get(&Key::Func(test_function("f"))), Some(&Value::Int(1)));
        assert_eq!(map.get(&Key::Str("f".into())), Some(&Value::Int(2)));
    }

    #[test]
    fn a_function_projects_to_a_function_key_and_back() {
        let f = Value::Function(test_function("greet"));
        let key = Key::of(&f).expect("a function is hashable, as in Python");
        assert_eq!(key, Key::Func(test_function("greet")));
        assert_eq!(key.to_value(), f);
        // And the moving constructor must agree with the borrowing one.
        assert_eq!(Key::from_owned(f).unwrap(), Key::Func(test_function("greet")));
    }

    /// A function reference with no code behind it: keys only read its name.
    fn test_function(name: &str) -> Rc<FunctionRef> {
        FunctionRef::new(name, 0, Rc::new(crate::compiler::FunctionSignature::default()))
    }

    fn key(v: Value) -> Key {
        Key::of(&v).expect("hashable")
    }

    #[test]
    fn a_self_referential_container_renders_instead_of_recursing() {
        let xs = Value::new_list(vec![Value::Int(1)]);
        if let Value::List(l) = &xs {
            l.borrow_mut().push(xs.clone());
        }
        assert_eq!(format_value(&xs, false), "[1, [...]]");

        let d = Value::new_dict(HashMap::new());
        if let Value::Dict(m) = &d {
            m.borrow_mut().insert(Key::from("self"), d.clone());
        }
        assert_eq!(format_value(&d, false), "{\"self\": {...}}");
    }

    #[test]
    fn the_render_guard_cleans_up_after_itself() {
        // A leaked entry would make a *later*, unrelated print elide a
        // container that is not actually recursive.
        let xs = Value::new_list(vec![Value::Int(1)]);
        if let Value::List(l) = &xs {
            l.borrow_mut().push(xs.clone());
        }
        assert_eq!(format_value(&xs, false), "[1, [...]]");
        // Rendering the same list twice in a row must give the same answer.
        assert_eq!(format_value(&xs, false), "[1, [...]]");
        // And a fresh list containing it is unaffected.
        let outer = Value::new_list(vec![xs]);
        assert_eq!(format_value(&outer, false), "[[1, [...]]]");
        RENDERING.with(|r| assert!(r.borrow().is_empty(), "guard leaked an entry"));
    }

    #[test]
    fn the_numeric_tower_is_one_key() {
        // Python's rule: 1, 1.0 and True index the same entry.
        assert_same_key(key(Value::Int(1)), key(Value::Float(1.0)));
        assert_same_key(key(Value::Int(1)), key(Value::Bool(true)));
        assert_same_key(key(Value::Float(1.0)), key(Value::Bool(true)));
        assert_same_key(key(Value::Int(0)), key(Value::Bool(false)));
        // Including negative and zero-signed forms.
        assert_same_key(key(Value::Int(-3)), key(Value::Float(-3.0)));
        assert_same_key(key(Value::Int(0)), key(Value::Float(-0.0)));
        assert_same_key(key(Value::Float(0.0)), key(Value::Float(-0.0)));
    }

    #[test]
    fn distinct_numbers_stay_distinct() {
        assert_distinct(key(Value::Int(1)), key(Value::Int(2)));
        assert_distinct(key(Value::Int(2)), key(Value::Float(2.5)));
        assert_distinct(key(Value::Bool(true)), key(Value::Int(2)));
        // A huge float must not collide with i64::MAX: `as i64` saturates, so
        // folding without a range check would make these one key.
        assert_distinct(key(Value::Float(1e300)), key(Value::Int(i64::MAX)));
        assert_distinct(key(Value::Float(-1e300)), key(Value::Int(i64::MIN)));
    }

    #[test]
    fn a_number_is_never_a_string() {
        assert_distinct(key(Value::Int(1)), key(Value::Str("1".into())));
        assert_distinct(key(Value::Bool(true)), key(Value::Str("true".into())));
        assert_distinct(key(Value::Nil), key(Value::Str("nil".into())));
        assert_distinct(key(Value::Nil), key(Value::Int(0)));
    }

    #[test]
    fn nan_keeps_its_entry_reachable() {
        // Numeric equality would say NaN != NaN, and the entry could never be
        // looked up again. Identical bits compare equal instead.
        let nan = key(Value::Float(f64::NAN));
        assert_same_key(nan.clone(), nan.clone());
        let mut map = HashMap::new();
        map.insert(nan.clone(), Value::Int(1));
        assert!(map.contains_key(&nan), "a NaN key must be findable");
    }

    #[test]
    fn infinities_are_ordinary_keys() {
        let pos = key(Value::Float(f64::INFINITY));
        let neg = key(Value::Float(f64::NEG_INFINITY));
        assert_distinct(pos.clone(), neg.clone());
        assert!(neg < pos);
    }

    #[test]
    fn tuple_keys_nest_and_compare_elementwise() {
        let a = key(Value::Tuple((vec![Value::Int(1), Value::Str("x".into())]).into()));
        let b = key(Value::Tuple((vec![Value::Int(1), Value::Str("x".into())]).into()));
        assert_same_key(a, b);
        // A tuple of an int and one of a float unify, element by element.
        assert_same_key(
            key(Value::Tuple((vec![Value::Int(1)]).into())),
            key(Value::Tuple((vec![Value::Float(1.0)]).into())),
        );
        assert_distinct(
            key(Value::Tuple((vec![Value::Int(1)]).into())),
            key(Value::Tuple((vec![Value::Int(1), Value::Int(2)]).into())),
        );
    }

    #[test]
    fn mutable_containers_are_refused() {
        // A list could be mutated after insertion, stranding the entry under a
        // hash that no longer matches it.
        for v in [
            Value::new_list(vec![]),
            Value::new_dict(HashMap::new()),
            Value::new_set(Vec::new()).expect("empty set is hashable"),
        ] {
            assert!(Key::of(&v).is_err(), "{:?} must not be hashable", v);
        }
        // ...and so is a tuple that contains one.
        assert!(Key::of(&Value::Tuple((vec![Value::new_list(vec![])]).into())).is_err());
    }

    #[test]
    fn the_display_form_survives_unification() {
        // `{1.0: ..}` must still print `1.0`, which is why an integral float
        // keeps its variant instead of folding into `Int`.
        assert_eq!(format_value(&key(Value::Float(1.0)).to_value(), true), "1.0");
        assert_eq!(format_value(&key(Value::Bool(true)).to_value(), true), "true");
        assert_eq!(format_value(&key(Value::Int(1)).to_value(), true), "1");
    }

    #[test]
    fn ordering_is_total_and_groups_by_type() {
        let mut keys = vec![
            key(Value::Str("a".into())),
            key(Value::Int(2)),
            key(Value::Nil),
            key(Value::Float(1.5)),
            key(Value::Tuple((vec![Value::Int(1)]).into())),
            key(Value::Int(-1)),
        ];
        keys.sort();
        // nil, then numbers in numeric order, then strings, then tuples.
        assert_eq!(
            keys,
            vec![
                key(Value::Nil),
                key(Value::Int(-1)),
                key(Value::Float(1.5)),
                key(Value::Int(2)),
                key(Value::Str("a".into())),
                key(Value::Tuple((vec![Value::Int(1)]).into())),
            ]
        );
    }

    #[test]
    fn dict_equality_structural_and_cycle_safe() {
        let mut d1 = HashMap::new();
        d1.insert(Key::from("a"), Value::Int(1));
        d1.insert(Key::from("b"), Value::Int(2));
        let v1 = Value::new_dict(d1);

        let mut d2 = HashMap::new();
        d2.insert(Key::from("a"), Value::Int(1));
        d2.insert(Key::from("b"), Value::Int(2));
        let v2 = Value::new_dict(d2);

        // Same content, different pointers (structural equality)
        assert_eq!(v1, v2);

        // Empty dicts
        assert_eq!(Value::new_dict(HashMap::new()), Value::new_dict(HashMap::new()));

        // Different values
        let mut d3 = HashMap::new();
        d3.insert(Key::from("a"), Value::Int(1));
        d3.insert(Key::from("b"), Value::Int(3));
        let v3 = Value::new_dict(d3);
        assert_ne!(v1, v3);

        // Different keys
        let mut d4 = HashMap::new();
        d4.insert(Key::from("a"), Value::Int(1));
        d4.insert(Key::from("c"), Value::Int(2));
        let v4 = Value::new_dict(d4);
        assert_ne!(v1, v4);

        // Cyclic dicts
        let c1 = Value::new_dict(HashMap::new());
        let c2 = Value::new_dict(HashMap::new());
        if let (Value::Dict(rc1), Value::Dict(rc2)) = (&c1, &c2) {
            rc1.borrow_mut().insert(Key::from("self"), c1.clone());
            rc2.borrow_mut().insert(Key::from("self"), c2.clone());
        }
        // Cyclic dict comparison must terminate safely and evaluate to equal
        assert_eq!(c1, c2);

        // Cyclic dict compared with different value
        let c3 = Value::new_dict(HashMap::new());
        if let Value::Dict(rc3) = &c3 {
            rc3.borrow_mut().insert(Key::from("self"), Value::Int(42));
        }
        assert_ne!(c1, c3);
    }
}
