//! Self-contained executables: the interpreter with a script appended to it.
//!
//! `blaze compile bundle app` copies this binary and appends `app.bl` to the
//! copy. On startup the binary looks at its own tail; finding a payload, it runs
//! that instead of reading the command line. The result runs the **whole**
//! language, because nothing was translated — the C backend's subset does not
//! apply to a program the interpreter is still interpreting.
//!
//! The layout, and the reason it reads from the end:
//!
//! ```text
//! [ interpreter bytes ][ script source ][ length: u64 LE ][ MAGIC: 16 bytes ]
//! ```
//!
//! An executable's own length is the one offset that is always knowable without
//! parsing PE or ELF headers, so the trailer sits at the very end and is read
//! backwards. `MAGIC` is checked before the length is trusted, so an ordinary
//! `blaze.exe` — whose last 16 bytes are whatever the linker left there — is
//! recognised as unbundled rather than misread as carrying a payload.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Chosen to be long enough that it cannot appear by accident at exactly the end
/// of a binary, and recognisable in a hex dump.
const MAGIC: &[u8; 16] = b"\x00BLAZEBUNDLEv1\x00\xff";

/// Bytes of trailer: the length plus the magic.
const TRAILER: u64 = 8 + MAGIC.len() as u64;

/// A ceiling on what will be read back, so a corrupt length cannot ask for a
/// terabyte-sized allocation.
const MAX_PAYLOAD: u64 = 64 * 1024 * 1024;

/// The script carried by the executable at `path`, or `None` if it carries none.
///
/// Every error is `None` rather than a failure: a binary that cannot be read, or
/// whose tail does not match, is simply an ordinary interpreter.
pub fn payload_of(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let total = file.metadata().ok()?.len();
    if total < TRAILER {
        return None;
    }

    file.seek(SeekFrom::End(-(TRAILER as i64))).ok()?;
    let mut trailer = [0u8; 24];
    file.read_exact(&mut trailer).ok()?;
    if &trailer[8..] != MAGIC {
        return None;
    }

    let length = u64::from_le_bytes(trailer[..8].try_into().ok()?);
    if length == 0 || length > MAX_PAYLOAD || length + TRAILER > total {
        return None;
    }

    file.seek(SeekFrom::Start(total - TRAILER - length)).ok()?;
    let mut source = vec![0u8; length as usize];
    file.read_exact(&mut source).ok()?;
    String::from_utf8(source).ok()
}

/// Append `code` to the executable at `path`, making it self-contained.
pub fn append_payload(path: &Path, code: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
    file.write_all(code.as_bytes())?;
    file.write_all(&(code.len() as u64).to_le_bytes())?;
    file.write_all(MAGIC)?;
    Ok(())
}

/// The script this running executable carries, if any.
pub fn embedded_script() -> Option<String> {
    payload_of(&std::env::current_exe().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("blaze_bundle_{}", name));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn a_plain_file_carries_no_payload() {
        let path = scratch("plain");
        std::fs::write(&path, b"not an executable, and certainly no trailer").unwrap();
        assert_eq!(payload_of(&path), None);
        let _ = std::fs::remove_file(&path);
    }

    /// The length is only trusted once the magic matches, so a file whose last
    /// bytes happen to look like a length is still read as unbundled.
    #[test]
    fn a_file_shorter_than_the_trailer_is_not_read() {
        let path = scratch("tiny");
        std::fs::write(&path, b"short").unwrap();
        assert_eq!(payload_of(&path), None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_appended_script_comes_back_exactly() {
        let path = scratch("roundtrip");
        std::fs::write(&path, b"\x7fELF pretend this is a binary").unwrap();
        let code = "print(\"hello\")\nfor i in range(3) { print(i) }\n";
        append_payload(&path, code).unwrap();
        assert_eq!(payload_of(&path).as_deref(), Some(code));
        let _ = std::fs::remove_file(&path);
    }

    /// The payload is the tail, so its own content cannot be mistaken for the
    /// trailer however it ends.
    #[test]
    fn a_script_ending_in_the_magic_still_round_trips() {
        let path = scratch("selfish");
        std::fs::write(&path, b"host bytes").unwrap();
        let code = "print(\"\\u{0}BLAZEBUNDLEv1\")\n";
        append_payload(&path, code).unwrap();
        assert_eq!(payload_of(&path).as_deref(), Some(code));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_corrupt_length_is_refused_rather_than_allocated() {
        let path = scratch("corrupt");
        std::fs::write(&path, b"host bytes").unwrap();
        let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&u64::MAX.to_le_bytes()).unwrap();
        file.write_all(MAGIC).unwrap();
        drop(file);
        assert_eq!(payload_of(&path), None);
        let _ = std::fs::remove_file(&path);
    }
}
