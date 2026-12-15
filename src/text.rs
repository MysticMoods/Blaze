//! `Text`: an immutable, shared string -- what a Blaze `str` holds.
//!
//! A Blaze string never changes after it is made, so there is no reason for
//! each copy of a value to own its characters. Every string used to be a Rust
//! `String`, and copying the value -- reading a variable, passing an argument,
//! reading a list element -- allocated and copied the whole text: about a
//! sixth of a string-heavy run. A `Text` is an `Rc<str>`, so a copy is a
//! reference-count increment, as a CPython `str` is.
//!
//! It behaves like a `str` (it derefs to one) and hashes exactly as one, so a
//! map keyed by `Text` can be searched with a borrowed `&str`.

use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;
use std::rc::Rc;

#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Text(Rc<str>);

impl Text {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// An integer's decimal digits, written on the stack and copied once into
    /// the shared allocation. `n.to_string()` and then `Text::from` allocated
    /// twice: `str(i)` in a loop is common enough for that to show.
    pub fn of_int(n: i64) -> Text {
        let mut buf = [0u8; 20];
        let mut at = buf.len();
        let mut rest = n.unsigned_abs();
        loop {
            at -= 1;
            buf[at] = b'0' + (rest % 10) as u8;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        let digits = std::str::from_utf8(&buf[at..]).expect("ASCII digits");
        if n < 0 {
            let mut signed = [0u8; 21];
            signed[0] = b'-';
            signed[1..=digits.len()].copy_from_slice(digits.as_bytes());
            return Text::from(std::str::from_utf8(&signed[..=digits.len()]).expect("ASCII"));
        }
        Text::from(digits)
    }
}

impl Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for Text {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl AsRef<std::path::Path> for Text {
    fn as_ref(&self) -> &std::path::Path {
        std::path::Path::new(&*self.0)
    }
}

impl AsRef<std::ffi::OsStr> for Text {
    fn as_ref(&self) -> &std::ffi::OsStr {
        std::ffi::OsStr::new(&*self.0)
    }
}

impl AsRef<[u8]> for Text {
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl From<Text> for Vec<u8> {
    fn from(t: Text) -> Vec<u8> {
        t.0.as_bytes().to_vec()
    }
}

impl From<String> for Text {
    fn from(s: String) -> Text {
        Text(Rc::from(s))
    }
}

impl From<&String> for Text {
    fn from(s: &String) -> Text {
        Text(Rc::from(s.as_str()))
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Text {
        Text(Rc::from(s))
    }
}

impl From<char> for Text {
    fn from(c: char) -> Text {
        Text(Rc::from(&*c.encode_utf8(&mut [0; 4])))
    }
}

impl From<Rc<str>> for Text {
    fn from(s: Rc<str>) -> Text {
        Text(s)
    }
}

impl From<Text> for String {
    fn from(t: Text) -> String {
        t.0.to_string()
    }
}

impl PartialEq<str> for Text {
    fn eq(&self, other: &str) -> bool {
        &*self.0 == other
    }
}

impl PartialEq<&str> for Text {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

impl PartialEq<String> for Text {
    fn eq(&self, other: &String) -> bool {
        *self.0 == **other
    }
}

impl PartialEq<Text> for str {
    fn eq(&self, other: &Text) -> bool {
        self == &*other.0
    }
}

impl PartialEq<Text> for &str {
    fn eq(&self, other: &Text) -> bool {
        *self == &*other.0
    }
}

impl PartialEq<Text> for String {
    fn eq(&self, other: &Text) -> bool {
        **self == *other.0
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&*self.0, f)
    }
}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&*self.0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    fn hash_of<T: Hash + ?Sized>(t: &T) -> u64 {
        let mut h = DefaultHasher::new();
        t.hash(&mut h);
        h.finish()
    }

    #[test]
    fn an_integer_reads_as_its_digits() {
        for n in [0, 7, -7, 10, 1234567890, i64::MAX, i64::MIN] {
            assert_eq!(Text::of_int(n).as_str(), n.to_string());
        }
        assert_eq!(Text::from('é').as_str(), "é");
    }

    #[test]
    fn hashes_as_the_str_it_holds() {
        // What lets a `Text`-keyed map be searched with a `&str`.
        assert_eq!(hash_of(&Text::from("field")), hash_of("field"));
    }

    #[test]
    fn a_copy_shares_the_characters() {
        let a = Text::from("shared");
        let b = a.clone();
        assert!(std::ptr::eq(a.as_str(), b.as_str()));
    }
}

