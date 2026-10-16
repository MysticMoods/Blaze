//! File objects: what `open()` returns.
//!
//! A file is an ordinary instance of a class no program can declare -- its name,
//! `_io.TextIOWrapper`, contains a `.`, which a class written in source never
//! does -- so it prints, compares, and is collected like any object, and its
//! `name`, `mode`, and `closed` are plain fields. The open handle itself cannot
//! be a `Value`, so it lives in a thread-local table keyed by the hidden
//! `#handle` field, the pattern every other OS resource uses.
//!
//! The methods are `NativeVm` defs, reached through `callbacks::method_for`,
//! because each needs to raise a *typed* error -- `FileNotFoundError` from
//! `open`, `ValueError` from a closed file -- and only a def holding the VM can
//! set one.

use crate::instructions::{Key, NativeVmDef, StrKey, Value};
use crate::vm::VM;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::rc::Rc;

/// The class name of every file object, and Python's.
pub const FILE_CLASS: &str = "_io.TextIOWrapper";
const HANDLE: &str = "#handle";

struct OpenFile {
    /// Buffered for `readline`; writes go to the file beneath it.
    reader: BufReader<std::fs::File>,
    /// `"rb"` and friends read and write `bytes` rather than `str`.
    binary: bool,
}

thread_local! {
    static OPEN: RefCell<HashMap<i64, OpenFile>> = RefCell::new(HashMap::new());
    static NEXT: std::cell::Cell<i64> = const { std::cell::Cell::new(1) };
}

/// Whether `v` is a file object.
pub fn is_file(v: &Value) -> bool {
    matches!(v, Value::Object(class, _) if &**class == FILE_CLASS)
}

/// The table key of a file object, or of the bare integer handle `open`
/// returned before file objects existed.
pub fn handle_of(v: &Value) -> Option<i64> {
    match v {
        Value::Int(id) => Some(*id),
        Value::Object(class, fields) if &**class == FILE_CLASS => {
            match fields.borrow().get(StrKey(HANDLE).view()) {
                Some(Value::Int(id)) => Some(*id),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Close a file, marking the object closed. Closing twice is harmless, as in
/// Python.
pub fn close(v: &Value) {
    if let Some(id) = handle_of(v) {
        OPEN.with(|open| open.borrow_mut().remove(&id));
    }
    if let Value::Object(_, fields) = v {
        fields.borrow_mut().insert(Key::from("closed"), Value::Bool(true));
    }
}

fn raise<T>(vm: &mut VM, kind: &str, message: String) -> Result<T, String> {
    vm.pending_error = Some(crate::vm::typed_error(kind, &message));
    Err(message)
}

/// Run `f` on the open file behind `v`, or raise Python's error for a closed one.
fn with_file<T>(
    vm: &mut VM,
    v: &Value,
    f: impl FnOnce(&mut OpenFile) -> std::io::Result<T>,
) -> Result<T, String> {
    let id = handle_of(v);
    let outcome = OPEN.with(|open| {
        let mut open = open.borrow_mut();
        id.and_then(|id| open.get_mut(&id)).map(f)
    });
    match outcome {
        Some(Ok(value)) => Ok(value),
        Some(Err(e)) => raise(vm, "OSError", e.to_string()),
        None => raise(vm, "ValueError", "I/O operation on closed file".into()),
    }
}

/// The text or bytes a read produced, as the file's mode wants it.
fn content(vm: &mut VM, binary: bool, bytes: Vec<u8>) -> Result<Value, String> {
    if binary {
        return Ok(Value::Bytes(Rc::new(bytes)));
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(Value::Str(crate::text::Text::from(text))),
        Err(_) => raise(vm, "ValueError", "file is not valid UTF-8; open it with mode 'rb'".into()),
    }
}

/// `open(file, mode="r", ...)`. `encoding`, `errors`, and `newline` are
/// accepted so code written for Python runs, but text is always UTF-8 -- the
/// only encoding a Rust `String` can hold.
pub static OPEN_DEF: NativeVmDef = NativeVmDef {
    name: "open",
    params: &["file", "mode", "buffering", "encoding", "errors", "newline"],
    func: |vm, args| {
        vm.isolate.sandbox.require(crate::sandbox::Capability::Files, "open()")?;
        let path = match &args[0] {
            Value::Str(p) => p.clone(),
            other => {
                let message = format!("open() expects a path string, not {}", crate::vm::type_name(other));
                return raise(vm, "TypeError", message);
            }
        };
        let mode = match &args[1] {
            Value::Nil => "r".to_string(),
            Value::Str(m) => String::from(m.clone()),
            _ => return raise(vm, "TypeError", "open() mode must be a string".into()),
        };
        let binary = mode.contains('b');
        let plus = mode.contains('+');
        let mut options = std::fs::OpenOptions::new();
        match mode.chars().find(|c| matches!(c, 'r' | 'w' | 'a' | 'x')) {
            Some('r') | None => options.read(true).write(plus),
            Some('w') => options.write(true).create(true).truncate(true).read(plus),
            Some('a') => options.append(true).create(true).read(plus),
            _ => options.write(true).create_new(true).read(plus),
        };
        if mode.chars().any(|c| !"rwaxbt+".contains(c)) {
            return raise(vm, "ValueError", format!("invalid mode: '{}'", mode));
        }
        let file = match options.open(&path) {
            Ok(file) => file,
            Err(e) => {
                let kind = match e.kind() {
                    std::io::ErrorKind::NotFound => "FileNotFoundError",
                    std::io::ErrorKind::PermissionDenied => "PermissionError",
                    std::io::ErrorKind::AlreadyExists => "FileExistsError",
                    _ if std::path::Path::new(&path).is_dir() => "IsADirectoryError",
                    _ => "OSError",
                };
                return raise(vm, kind, format!("{}: '{}'", e, path));
            }
        };
        let id = NEXT.with(|n| {
            let id = n.get();
            n.set(id + 1);
            id
        });
        OPEN.with(|open| {
            open.borrow_mut().insert(id, OpenFile { reader: BufReader::new(file), binary })
        });
        let mut fields = crate::instructions::FieldMap::default();
        fields.insert(Key::from("name"), Value::Str(path));
        fields.insert(Key::from("mode"), Value::Str(crate::text::Text::from(mode)));
        fields.insert(Key::from("closed"), Value::Bool(false));
        fields.insert(Key::from(HANDLE), Value::Int(id));
        Ok(Value::new_object(FILE_CLASS.to_string(), fields))
    },
};

/// `f.read()` or `f.read(n)`.
static READ: NativeVmDef = NativeVmDef {
    name: "read",
    params: &["self", "size"],
    func: |vm, args| {
        let size = match &args[1] {
            Value::Int(n) if *n >= 0 => Some(*n as u64),
            _ => None,
        };
        let (binary, bytes) = with_file(vm, &args[0], |f| {
            let mut buf = Vec::new();
            match size {
                Some(n) => (&mut f.reader).take(n).read_to_end(&mut buf)?,
                None => f.reader.read_to_end(&mut buf)?,
            };
            Ok((f.binary, buf))
        })?;
        content(vm, binary, bytes)
    },
};

/// `f.readline()`: the next line with its newline, or empty at the end.
static READLINE: NativeVmDef = NativeVmDef {
    name: "readline",
    params: &["self"],
    func: |vm, args| {
        let (binary, bytes) = with_file(vm, &args[0], |f| {
            let mut buf = Vec::new();
            f.reader.read_until(b'\n', &mut buf)?;
            Ok((f.binary, buf))
        })?;
        content(vm, binary, bytes)
    },
};

/// Every remaining line, newlines kept -- what `readlines()` returns and what
/// iterating a file walks.
pub fn remaining_lines(vm: &mut VM, file: &Value) -> Result<Vec<Value>, String> {
    let (binary, lines) = with_file(vm, file, |f| {
        let mut lines = Vec::new();
        loop {
            let mut buf = Vec::new();
            if f.reader.read_until(b'\n', &mut buf)? == 0 {
                break;
            }
            lines.push(buf);
        }
        Ok((f.binary, lines))
    })?;
    lines.into_iter().map(|line| content(vm, binary, line)).collect()
}

static READLINES: NativeVmDef = NativeVmDef {
    name: "readlines",
    params: &["self"],
    func: |vm, args| Ok(Value::new_list(remaining_lines(vm, &args[0])?)),
};

fn write_value(vm: &mut VM, file: &Value, data: &Value) -> Result<usize, String> {
    let (bytes, count) = match data {
        Value::Str(s) => (s.as_bytes().to_vec(), s.chars().count()),
        Value::Bytes(b) => (b.to_vec(), b.len()),
        other => {
            let message = format!(
                "write() argument must be str or bytes, not {}",
                crate::vm::type_name(other)
            );
            return raise(vm, "TypeError", message);
        }
    };
    with_file(vm, file, |f| {
        // Reading may have buffered ahead of the file position. Seeking the
        // reader to where it logically is puts the file there too and drops
        // the buffer, so a write after a read lands where Python's would.
        if !f.reader.buffer().is_empty() {
            let at = f.reader.stream_position()?;
            f.reader.seek(SeekFrom::Start(at))?;
        }
        f.reader.get_mut().write_all(&bytes)
    })?;
    Ok(count)
}

/// `f.write(s)`, returning how many characters it wrote, as Python's does.
static WRITE: NativeVmDef = NativeVmDef {
    name: "write",
    params: &["self", "data"],
    func: |vm, args| {
        let count = write_value(vm, &args[0], &args[1])?;
        Ok(Value::Int(count as i64))
    },
};

static WRITELINES: NativeVmDef = NativeVmDef {
    name: "writelines",
    params: &["self", "lines"],
    func: |vm, args| {
        for line in vm.iterable_to_vec(&args[1])? {
            write_value(vm, &args[0], &line)?;
        }
        Ok(Value::Nil)
    },
};

static CLOSE: NativeVmDef = NativeVmDef {
    name: "close",
    params: &["self"],
    func: |_, args| {
        close(&args[0]);
        Ok(Value::Nil)
    },
};

static FLUSH: NativeVmDef = NativeVmDef {
    name: "flush",
    params: &["self"],
    func: |vm, args| {
        with_file(vm, &args[0], |f| f.reader.get_mut().flush())?;
        Ok(Value::Nil)
    },
};

/// `f.seek(offset, whence=0)`, returning the new position.
static SEEK: NativeVmDef = NativeVmDef {
    name: "seek",
    params: &["self", "offset", "whence"],
    func: |vm, args| {
        let offset = match &args[1] {
            Value::Int(n) => *n,
            _ => return raise(vm, "TypeError", "seek() offset must be an integer".into()),
        };
        let target = match &args[2] {
            Value::Nil | Value::Int(0) => SeekFrom::Start(offset.max(0) as u64),
            Value::Int(1) => SeekFrom::Current(offset),
            Value::Int(2) => SeekFrom::End(offset),
            _ => return raise(vm, "ValueError", "seek() whence must be 0, 1, or 2".into()),
        };
        let at = with_file(vm, &args[0], |f| f.reader.seek(target))?;
        Ok(Value::Int(at as i64))
    },
};

static TELL: NativeVmDef = NativeVmDef {
    name: "tell",
    params: &["self"],
    func: |vm, args| {
        let at = with_file(vm, &args[0], |f| f.reader.stream_position())?;
        Ok(Value::Int(at as i64))
    },
};

/// `with open(..) as f` binds the file itself.
static ENTER: NativeVmDef = NativeVmDef {
    name: "__enter__",
    params: &["self"],
    func: |_, args| Ok(args[0].clone()),
};

/// A file object's method `name`, if it has one.
pub fn method_for(name: &str) -> Option<&'static NativeVmDef> {
    Some(match name {
        "read" => &READ,
        "readline" => &READLINE,
        "readlines" => &READLINES,
        "write" => &WRITE,
        "writelines" => &WRITELINES,
        "close" => &CLOSE,
        "flush" => &FLUSH,
        "seek" => &SEEK,
        "tell" => &TELL,
        "__enter__" => &ENTER,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_class_cannot_be_declared_in_source() {
        // The guarantee everything here rests on: no `class` statement can
        // produce this name, so no user object is mistaken for a file.
        assert!(FILE_CLASS.contains('.'));
    }
}
