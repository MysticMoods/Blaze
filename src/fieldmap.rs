//! The storage of a dict and of an object's fields.
//!
//! An object has a handful of fields, and every `self.x` looked one up by
//! hashing its name with SipHash -- the largest single cost of object-heavy
//! code. So a small map is a plain list of pairs, searched by comparing keys,
//! which for a few short names is cheaper than computing one hash. Past
//! `SMALL` entries it becomes a `HashMap`, so a large dict keeps O(1) lookups
//! and SipHash's resistance to keys chosen to collide.
//!
//! The API is the subset of `HashMap`'s that the interpreter uses, with the
//! same meaning, so a map behaves identically in either form.
//!
//! **Order is insertion order**, in both forms, as Python's dict has kept it
//! since 3.7: re-assigning a key keeps its place, deleting and re-inserting
//! moves it to the end. The large form is CPython's own layout -- entries in a
//! vector, a hash index into it, and tombstones for deletions, compacted when
//! they come to outnumber the live entries.

use crate::instructions::{Key, Value};
use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;

/// Entries kept as a list before switching to a hash map. Comparing a few
/// short keys beats hashing one; past this, the hash wins.
const SMALL: usize = 8;

#[derive(Clone, Debug)]
pub enum FieldMap {
    Small(Vec<(Key, Value)>),
    Hashed(Ordered),
}

/// The large form: entries in insertion order, `None` where one was removed,
/// and an index from key to position.
#[derive(Clone, Debug, Default)]
pub struct Ordered {
    entries: Vec<Option<(Key, Value)>>,
    index: HashMap<Key, usize>,
}

impl Ordered {
    fn with_capacity(capacity: usize) -> Self {
        Ordered { entries: Vec::with_capacity(capacity), index: HashMap::with_capacity(capacity) }
    }

    fn len(&self) -> usize {
        self.index.len()
    }

    fn get<Q>(&self, key: &Q) -> Option<(&Key, &Value)>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let at = *self.index.get(key)?;
        self.entries[at].as_ref().map(|(k, v)| (k, v))
    }

    fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut Value>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let at = *self.index.get(key)?;
        self.entries[at].as_mut().map(|(_, v)| v)
    }

    fn insert(&mut self, key: Key, value: Value) -> Option<Value> {
        if let Some(&at) = self.index.get(&key) {
            let slot = self.entries[at].as_mut().expect("indexed entries are live");
            return Some(std::mem::replace(&mut slot.1, value));
        }
        self.index.insert(key.clone(), self.entries.len());
        self.entries.push(Some((key, value)));
        None
    }

    fn remove_entry<Q>(&mut self, key: &Q) -> Option<(Key, Value)>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let at = self.index.remove(key)?;
        let removed = self.entries[at].take();
        self.compact_if_sparse();
        removed
    }

    /// Rebuild without tombstones once they outnumber the live entries, so
    /// a map that churns does not grow without bound.
    fn compact_if_sparse(&mut self) {
        if self.entries.len() > 16 && self.index.len() * 2 < self.entries.len() {
            self.entries.retain(Option::is_some);
            for (at, entry) in self.entries.iter().enumerate() {
                if let Some((k, _)) = entry {
                    *self.index.get_mut(k).expect("live entries are indexed") = at;
                }
            }
        }
    }

    fn retain(&mut self, mut keep: impl FnMut(&Key, &mut Value) -> bool) {
        for entry in self.entries.iter_mut() {
            if let Some((k, v)) = entry {
                if !keep(k, v) {
                    self.index.remove(&*k);
                    *entry = None;
                }
            }
        }
        self.compact_if_sparse();
    }
}

impl Default for FieldMap {
    fn default() -> Self {
        FieldMap::Small(Vec::new())
    }
}

impl FieldMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        if capacity > SMALL {
            FieldMap::Hashed(Ordered::with_capacity(capacity))
        } else {
            FieldMap::Small(Vec::with_capacity(capacity))
        }
    }

    pub fn len(&self) -> usize {
        match self {
            FieldMap::Small(pairs) => pairs.len(),
            FieldMap::Hashed(map) => map.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The field called `name`. The same answer as `get(StrKey(name).view())`,
    /// without the comparison going through `dyn KeyView` for every pair --
    /// two virtual calls each, on every `self.x`.
    #[inline]
    pub fn get_str(&self, name: &str) -> Option<&Value> {
        match self {
            FieldMap::Small(pairs) => pairs
                .iter()
                .find(|(k, _)| matches!(k, Key::Str(s) if s.as_str() == name))
                .map(|(_, v)| v),
            FieldMap::Hashed(_) => self.get(crate::instructions::StrKey(name).view()),
        }
    }

    #[inline]
    pub fn get_str_mut(&mut self, name: &str) -> Option<&mut Value> {
        match self {
            FieldMap::Small(pairs) => pairs
                .iter_mut()
                .find(|(k, _)| matches!(k, Key::Str(s) if s.as_str() == name))
                .map(|(_, v)| v),
            FieldMap::Hashed(_) => self.get_mut(crate::instructions::StrKey(name).view()),
        }
    }

    #[inline]
    pub fn contains_str(&self, name: &str) -> bool {
        self.get_str(name).is_some()
    }

    pub fn get<Q>(&self, key: &Q) -> Option<&Value>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        match self {
            FieldMap::Small(pairs) => pairs.iter().find(|(k, _)| k.borrow() == key).map(|(_, v)| v),
            FieldMap::Hashed(map) => map.get(key).map(|(_, v)| v),
        }
    }

    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut Value>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        match self {
            FieldMap::Small(pairs) => {
                pairs.iter_mut().find(|(k, _)| (*k).borrow() == key).map(|(_, v)| v)
            }
            FieldMap::Hashed(map) => map.get_mut(key),
        }
    }

    pub fn get_key_value<Q>(&self, key: &Q) -> Option<(&Key, &Value)>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        match self {
            FieldMap::Small(pairs) => {
                pairs.iter().find(|(k, _)| k.borrow() == key).map(|(k, v)| (k, v))
            }
            FieldMap::Hashed(map) => map.get(key),
        }
    }

    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.get(key).is_some()
    }

    /// As `HashMap::insert`: an existing equal key keeps its *original*
    /// spelling and only the value is replaced -- which is why `{1.0: "a",
    /// 1: "b"}` prints `{1.0: "b"}`, as CPython's does.
    pub fn insert(&mut self, key: Key, value: Value) -> Option<Value> {
        match self {
            FieldMap::Small(pairs) => {
                if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| *k == key) {
                    return Some(std::mem::replace(slot, value));
                }
                if pairs.len() < SMALL {
                    pairs.push((key, value));
                    return None;
                }
                // Upgraded in order, so the switch is invisible.
                let mut map = Ordered::with_capacity(SMALL * 2);
                for (k, v) in std::mem::take(pairs) {
                    map.insert(k, v);
                }
                map.insert(key, value);
                *self = FieldMap::Hashed(map);
                None
            }
            FieldMap::Hashed(map) => map.insert(key, value),
        }
    }

    pub fn remove<Q>(&mut self, key: &Q) -> Option<Value>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        match self {
            FieldMap::Small(pairs) => {
                let at = pairs.iter().position(|(k, _)| k.borrow() == key)?;
                // `remove`, not `swap_remove`: the order is the point.
                Some(pairs.remove(at).1)
            }
            FieldMap::Hashed(map) => map.remove_entry(key).map(|(_, v)| v),
        }
    }

    pub fn remove_entry<Q>(&mut self, key: &Q) -> Option<(Key, Value)>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        match self {
            FieldMap::Small(pairs) => {
                let at = pairs.iter().position(|(k, _)| k.borrow() == key)?;
                Some(pairs.remove(at))
            }
            FieldMap::Hashed(map) => map.remove_entry(key),
        }
    }

    pub fn clear(&mut self) {
        *self = FieldMap::default();
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&Key, &mut Value) -> bool) {
        match self {
            FieldMap::Small(pairs) => pairs.retain_mut(|(k, v)| keep(k, v)),
            FieldMap::Hashed(map) => map.retain(keep),
        }
    }

    pub fn iter(&self) -> Iter<'_> {
        match self {
            FieldMap::Small(pairs) => Iter::Small(pairs.iter()),
            FieldMap::Hashed(map) => Iter::Hashed(map.entries.iter(), map.len()),
        }
    }

    pub fn iter_mut(&mut self) -> IterMut<'_> {
        match self {
            FieldMap::Small(pairs) => IterMut::Small(pairs.iter_mut()),
            FieldMap::Hashed(map) => IterMut::Hashed(map.entries.iter_mut()),
        }
    }

    /// Remove and return the most recently inserted entry, as Python's
    /// `dict.popitem()` does.
    pub fn pop_last(&mut self) -> Option<(Key, Value)> {
        match self {
            FieldMap::Small(pairs) => pairs.pop(),
            FieldMap::Hashed(map) => {
                while let Some(entry) = map.entries.pop() {
                    if let Some((k, v)) = entry {
                        map.index.remove(&k);
                        return Some((k, v));
                    }
                }
                None
            }
        }
    }

    pub fn keys(&self) -> impl Iterator<Item = &Key> {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> {
        self.iter().map(|(_, v)| v)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Value> {
        self.iter_mut().map(|(_, v)| v)
    }

    pub fn drain(&mut self) -> std::vec::IntoIter<(Key, Value)> {
        let taken = std::mem::take(self);
        taken.into_iter().collect::<Vec<_>>().into_iter()
    }
}

pub enum Iter<'a> {
    Small(std::slice::Iter<'a, (Key, Value)>),
    /// The entries, and how many live ones remain to yield.
    Hashed(std::slice::Iter<'a, Option<(Key, Value)>>, usize),
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a Key, &'a Value);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Iter::Small(it) => it.next().map(|(k, v)| (k, v)),
            Iter::Hashed(it, left) => {
                let found = it.find_map(|e| e.as_ref().map(|(k, v)| (k, v)));
                if found.is_some() {
                    *left -= 1;
                }
                found
            }
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Iter::Small(it) => it.size_hint(),
            Iter::Hashed(_, left) => (*left, Some(*left)),
        }
    }
}

pub enum IterMut<'a> {
    Small(std::slice::IterMut<'a, (Key, Value)>),
    Hashed(std::slice::IterMut<'a, Option<(Key, Value)>>),
}

impl<'a> Iterator for IterMut<'a> {
    type Item = (&'a Key, &'a mut Value);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            IterMut::Small(it) => it.next().map(|(k, v)| (&*k, v)),
            IterMut::Hashed(it) => it.find_map(|e| e.as_mut().map(|(k, v)| (&*k, v))),
        }
    }
}

pub struct IntoIter(std::iter::Flatten<std::vec::IntoIter<Option<(Key, Value)>>>);

impl Iterator for IntoIter {
    type Item = (Key, Value);
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next()
    }
}

impl IntoIterator for FieldMap {
    type Item = (Key, Value);
    type IntoIter = IntoIter;
    fn into_iter(self) -> IntoIter {
        let entries: Vec<Option<(Key, Value)>> = match self {
            FieldMap::Small(pairs) => pairs.into_iter().map(Some).collect(),
            FieldMap::Hashed(map) => map.entries,
        };
        IntoIter(entries.into_iter().flatten())
    }
}

impl<'a> IntoIterator for &'a FieldMap {
    type Item = (&'a Key, &'a Value);
    type IntoIter = Iter<'a>;
    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

impl FromIterator<(Key, Value)> for FieldMap {
    fn from_iter<I: IntoIterator<Item = (Key, Value)>>(entries: I) -> Self {
        let mut map = FieldMap::default();
        map.extend(entries);
        map
    }
}

impl Extend<(Key, Value)> for FieldMap {
    fn extend<I: IntoIterator<Item = (Key, Value)>>(&mut self, entries: I) {
        for (k, v) in entries {
            self.insert(k, v);
        }
    }
}

/// For tests and the occasional builder that started from a `HashMap`. Its
/// order is arbitrary, so the result's is too.
impl From<HashMap<Key, Value>> for FieldMap {
    fn from(map: HashMap<Key, Value>) -> Self {
        map.into_iter().collect()
    }
}

impl std::ops::Index<&Key> for FieldMap {
    type Output = Value;
    fn index(&self, key: &Key) -> &Value {
        self.get(key).expect("key not in map")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instructions::StrKey;

    /// `get_str` skips `dyn KeyView`, so it must still find exactly what
    /// `get` finds -- in the list form and the hashed one, and never a key of
    /// another type that happens to print alike.
    #[test]
    fn a_lookup_by_name_agrees_with_get() {
        for size in [3, 40] {
            let mut map = FieldMap::default();
            for i in 0..size {
                map.insert(Key::from(format!("f{i}").as_str()), Value::Int(i));
            }
            map.insert(Key::Int(7), Value::Int(-1));
            for name in ["f0", "f2", "f39", "7", "", "missing"] {
                let general = map.get(StrKey(name).view()).cloned();
                assert_eq!(map.get_str(name).cloned(), general, "{name} in {size}");
                assert_eq!(map.contains_str(name), general.is_some());
            }
            *map.get_str_mut("f1").expect("present") = Value::Int(100);
            assert_eq!(map.get(StrKey("f1").view()), Some(&Value::Int(100)));
        }
    }

    #[test]
    fn behaves_alike_in_both_forms() {
        let mut map = FieldMap::default();
        for i in 0..20 {
            assert!(map.insert(Key::Int(i), Value::Int(i * 10)).is_none());
            // The switch to hashing at SMALL must lose nothing.
            assert_eq!(map.len(), (i + 1) as usize);
            assert!((0..=i).all(|j| map.get(&Key::Int(j)) == Some(&Value::Int(j * 10))));
        }
        assert!(matches!(map, FieldMap::Hashed(_)));
        assert_eq!(map.remove(&Key::Int(3)), Some(Value::Int(30)));
        assert_eq!(map.len(), 19);
    }

    #[test]
    fn order_is_insertion_order_in_both_forms() {
        for n in [5, 40] {
            let mut map = FieldMap::default();
            for i in (0..n).rev() {
                map.insert(Key::Int(i), Value::Int(i));
            }
            // Re-assigning keeps a key's place; deleting and re-inserting
            // moves it to the end.
            map.insert(Key::Int(n - 1), Value::Int(0));
            map.remove(&Key::Int(0));
            map.insert(Key::Int(0), Value::Int(0));
            let keys: Vec<i64> = map
                .keys()
                .map(|k| match k {
                    Key::Int(i) => *i,
                    _ => unreachable!(),
                })
                .collect();
            let mut expected: Vec<i64> = (1..n).rev().collect();
            expected.push(0);
            assert_eq!(keys, expected, "n = {n}");
            assert_eq!(map.pop_last().map(|(k, _)| k), Some(Key::Int(0)));
            assert_eq!(map.len(), (n - 1) as usize);
        }
    }

    #[test]
    fn churn_does_not_grow_the_large_form() {
        let mut map = FieldMap::default();
        for i in 0..20 {
            map.insert(Key::Int(i), Value::Nil);
        }
        for round in 0..1000 {
            map.remove(&Key::Int(round % 20));
            map.insert(Key::Int(round % 20), Value::Nil);
        }
        let FieldMap::Hashed(ordered) = &map else { panic!("should be hashed") };
        assert!(ordered.entries.len() <= 40, "{}", ordered.entries.len());
        assert_eq!(map.len(), 20);
    }

    #[test]
    fn an_equal_key_keeps_its_first_spelling() {
        // `{1.0: "a", 1: "b"}` is `{1.0: "b"}`, as in CPython.
        let mut map = FieldMap::default();
        map.insert(Key::Float(1.0f64.to_bits()), Value::Int(1));
        assert_eq!(map.insert(Key::Int(1), Value::Int(2)), Some(Value::Int(1)));
        let (k, v) = map.iter().next().unwrap();
        assert!(matches!(k, Key::Float(_)));
        assert_eq!(v, &Value::Int(2));
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn a_borrowed_name_finds_its_field_in_both_forms() {
        let mut small = FieldMap::default();
        small.insert(Key::from("x"), Value::Int(1));
        assert_eq!(small.get(StrKey("x").view()), Some(&Value::Int(1)));
        assert_eq!(small.get(StrKey("y").view()), None);
        let mut big = FieldMap::default();
        for i in 0..20 {
            big.insert(Key::from(format!("f{i}").as_str()), Value::Int(i));
        }
        assert_eq!(big.get(StrKey("f17").view()), Some(&Value::Int(17)));
    }
}
