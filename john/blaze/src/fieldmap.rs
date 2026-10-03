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
//! same meaning, so a map behaves identically in either form. Iteration order
//! is unspecified, as `HashMap`'s is; everything that prints a map sorts it.

use crate::instructions::{Key, Value};
use std::borrow::Borrow;
use std::collections::hash_map;
use std::collections::HashMap;
use std::hash::Hash;

/// Entries kept as a list before switching to a hash map. Comparing a few
/// short keys beats hashing one; past this, the hash wins.
const SMALL: usize = 8;

#[derive(Clone, Debug)]
pub enum FieldMap {
    Small(Vec<(Key, Value)>),
    Hashed(HashMap<Key, Value>),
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
            FieldMap::Hashed(HashMap::with_capacity(capacity))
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

    pub fn get<Q>(&self, key: &Q) -> Option<&Value>
    where
        Key: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        match self {
            FieldMap::Small(pairs) => pairs.iter().find(|(k, _)| k.borrow() == key).map(|(_, v)| v),
            FieldMap::Hashed(map) => map.get(key),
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
            FieldMap::Hashed(map) => map.get_key_value(key),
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
                let mut map: HashMap<Key, Value> = std::mem::take(pairs).into_iter().collect();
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
                Some(pairs.swap_remove(at).1)
            }
            FieldMap::Hashed(map) => map.remove(key),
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
                Some(pairs.swap_remove(at))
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
            FieldMap::Hashed(map) => map.retain(|k, v| keep(k, v)),
        }
    }

    pub fn iter(&self) -> Iter<'_> {
        match self {
            FieldMap::Small(pairs) => Iter::Small(pairs.iter()),
            FieldMap::Hashed(map) => Iter::Hashed(map.iter()),
        }
    }

    pub fn iter_mut(&mut self) -> IterMut<'_> {
        match self {
            FieldMap::Small(pairs) => IterMut::Small(pairs.iter_mut()),
            FieldMap::Hashed(map) => IterMut::Hashed(map.iter_mut()),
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
    Hashed(hash_map::Iter<'a, Key, Value>),
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a Key, &'a Value);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Iter::Small(it) => it.next().map(|(k, v)| (k, v)),
            Iter::Hashed(it) => it.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Iter::Small(it) => it.size_hint(),
            Iter::Hashed(it) => it.size_hint(),
        }
    }
}

pub enum IterMut<'a> {
    Small(std::slice::IterMut<'a, (Key, Value)>),
    Hashed(hash_map::IterMut<'a, Key, Value>),
}

impl<'a> Iterator for IterMut<'a> {
    type Item = (&'a Key, &'a mut Value);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            IterMut::Small(it) => it.next().map(|(k, v)| (&*k, v)),
            IterMut::Hashed(it) => it.next(),
        }
    }
}

pub enum IntoIter {
    Small(std::vec::IntoIter<(Key, Value)>),
    Hashed(hash_map::IntoIter<Key, Value>),
}

impl Iterator for IntoIter {
    type Item = (Key, Value);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            IntoIter::Small(it) => it.next(),
            IntoIter::Hashed(it) => it.next(),
        }
    }
}

impl IntoIterator for FieldMap {
    type Item = (Key, Value);
    type IntoIter = IntoIter;
    fn into_iter(self) -> IntoIter {
        match self {
            FieldMap::Small(pairs) => IntoIter::Small(pairs.into_iter()),
            FieldMap::Hashed(map) => IntoIter::Hashed(map.into_iter()),
        }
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

impl From<HashMap<Key, Value>> for FieldMap {
    fn from(map: HashMap<Key, Value>) -> Self {
        if map.len() > SMALL {
            FieldMap::Hashed(map)
        } else {
            FieldMap::Small(map.into_iter().collect())
        }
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
