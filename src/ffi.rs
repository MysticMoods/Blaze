use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::rc::Rc;

use crate::instructions::Value;

thread_local! {
    static LIBRARIES: RefCell<HashMap<i64, libloading::Library>> = RefCell::new(HashMap::new());
    static LIB_COUNTER: RefCell<i64> = const { RefCell::new(0) };
    static ALLOCS: RefCell<HashMap<usize, Vec<u8>>> = RefCell::new(HashMap::new());
}

pub fn load_library(path: &str) -> Result<i64, String> {
    unsafe {
        let lib = libloading::Library::new(path).map_err(|e| e.to_string())?;
        let id = LIB_COUNTER.with(|c| {
            let mut c = c.borrow_mut();
            *c += 1;
            *c
        });
        LIBRARIES.with(|libs| libs.borrow_mut().insert(id, lib));
        Ok(id)
    }
}

/// Allocate a zeroed byte buffer tracked for bounds-checked FFI struct/pointer operations.
pub fn alloc_buffer(size: usize) -> Result<usize, String> {
    let mut buf = vec![0u8; size.max(1)];
    let ptr = buf.as_mut_ptr() as usize;
    ALLOCS.with(|a| {
        a.borrow_mut().insert(ptr, buf);
    });
    Ok(ptr)
}

/// Free a buffer previously returned by [`alloc_buffer`].
pub fn free_buffer(ptr: usize) -> Result<(), String> {
    ALLOCS.with(|a| {
        a.borrow_mut()
            .remove(&ptr)
            .map(|_| ())
            .ok_or_else(|| format!("ffi.free: invalid or already freed pointer {ptr:#x}"))
    })
}

pub fn read_bytes(ptr: usize, offset: usize, len: usize) -> Result<Vec<u8>, String> {
    ALLOCS.with(|a| {
        let map = a.borrow();
        let buf = map
            .get(&ptr)
            .ok_or_else(|| format!("ffi.read_bytes: untracked pointer {ptr:#x}"))?;
        let end = offset
            .checked_add(len)
            .ok_or_else(|| "ffi.read_bytes: offset overflow".to_string())?;
        if end > buf.len() {
            return Err(format!(
                "ffi.read_bytes: range {offset}..{end} out of bounds for {}-byte buffer",
                buf.len()
            ));
        }
        Ok(buf[offset..end].to_vec())
    })
}

pub fn write_bytes(ptr: usize, offset: usize, data: &[u8]) -> Result<(), String> {
    ALLOCS.with(|a| {
        let mut map = a.borrow_mut();
        let buf = map
            .get_mut(&ptr)
            .ok_or_else(|| format!("ffi.write_bytes: untracked pointer {ptr:#x}"))?;
        let end = offset
            .checked_add(data.len())
            .ok_or_else(|| "ffi.write_bytes: offset overflow".to_string())?;
        if end > buf.len() {
            return Err(format!(
                "ffi.write_bytes: range {offset}..{end} out of bounds for {}-byte buffer",
                buf.len()
            ));
        }
        buf[offset..end].copy_from_slice(data);
        Ok(())
    })
}

pub fn read_i32(ptr: usize, offset: usize) -> Result<i64, String> {
    let bytes = read_bytes(ptr, offset, 4)?;
    Ok(i32::from_ne_bytes(bytes.try_into().unwrap()) as i64)
}

pub fn write_i32(ptr: usize, offset: usize, val: i64) -> Result<(), String> {
    let v = i32::try_from(val).map_err(|_| format!("ffi.write_i32: {val} out of i32 range"))?;
    write_bytes(ptr, offset, &v.to_ne_bytes())
}

pub fn read_u64(ptr: usize, offset: usize) -> Result<i64, String> {
    let bytes = read_bytes(ptr, offset, 8)?;
    Ok(u64::from_ne_bytes(bytes.try_into().unwrap()) as i64)
}

pub fn write_u64(ptr: usize, offset: usize, val: i64) -> Result<(), String> {
    write_bytes(ptr, offset, &(val as u64).to_ne_bytes())
}

pub fn read_cstr(ptr: usize) -> Result<String, String> {
    if ptr == 0 {
        return Ok(String::new());
    }
    // Check if ptr is one of our tracked allocations first for bounded reads.
    let bounded = ALLOCS.with(|a| {
        a.borrow().get(&ptr).map(|buf| {
            let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            String::from_utf8_lossy(&buf[..nul]).into_owned()
        })
    });
    if let Some(s) = bounded {
        return Ok(s);
    }
    // SAFETY: caller passed a C string pointer returned from FFI.
    let c_str = unsafe { CStr::from_ptr(ptr as *const c_char) };
    Ok(c_str.to_string_lossy().into_owned())
}

pub fn call_ffi(
    lib_id: i64,
    func_name: &str,
    arg_types: Vec<String>,
    ret_type: &str,
    args: Vec<Value>,
) -> Result<Value, String> {
    if args.len() > 8 {
        return Err(format!(
            "ffi.call supports at most 8 arguments (got {})",
            args.len()
        ));
    }

    LIBRARIES.with(|libs| {
        let libs = libs.borrow();
        let lib = libs
            .get(&lib_id)
            .ok_or_else(|| format!("Library ID {} not found", lib_id))?;

        unsafe {
            let func_symbol: libloading::Symbol<unsafe extern "C" fn()> = lib
                .get(func_name.as_bytes())
                .map_err(|e| format!("Function {} not found: {}", func_name, e))?;

            let raw_func = *func_symbol;

            let mut u_args = Vec::with_capacity(8);
            let mut f_args = Vec::with_capacity(8);
            let mut c_strings: Vec<CString> = Vec::new();
            let mut _bytes_pins: Vec<Rc<Vec<u8>>> = Vec::new();

            for (i, val) in args.iter().enumerate() {
                let typ = arg_types.get(i).map(|s| s.as_str()).unwrap_or("int");
                match typ {
                    "float" | "f64" | "double" => {
                        let f = match val {
                            Value::Float(fv) => *fv,
                            Value::Int(iv) => *iv as f64,
                            Value::Bool(bv) => {
                                if *bv {
                                    1.0
                                } else {
                                    0.0
                                }
                            }
                            _ => return Err(format!("Arg {} expected float, got {:?}", i, val)),
                        };
                        f_args.push(f);
                    }
                    "string" | "cstr" | "str" => {
                        let s = match val {
                            Value::Str(sv) => sv.as_str().to_string(),
                            _ => return Err(format!("Arg {} expected string, got {:?}", i, val)),
                        };
                        let c_str = CString::new(s).map_err(|e| e.to_string())?;
                        u_args.push(c_str.as_ptr() as usize);
                        c_strings.push(c_str);
                    }
                    "bytes" | "ptr" => {
                        let p = match val {
                            Value::Int(iv) => *iv as usize,
                            Value::Bytes(bv) => {
                                let ptr = bv.as_ptr() as usize;
                                _bytes_pins.push(Rc::clone(bv));
                                ptr
                            }
                            Value::Str(sv) => {
                                let c_str = CString::new(sv.as_str()).map_err(|e| e.to_string())?;
                                let ptr = c_str.as_ptr() as usize;
                                c_strings.push(c_str);
                                ptr
                            }
                            Value::Nil => 0,
                            _ => {
                                return Err(format!(
                                    "Arg {} expected ptr/bytes/int, got {:?}",
                                    i, val
                                ))
                            }
                        };
                        u_args.push(p);
                    }
                    "bool" => {
                        let b = match val {
                            Value::Bool(bv) => usize::from(*bv),
                            Value::Int(iv) => usize::from(*iv != 0),
                            _ => return Err(format!("Arg {} expected bool, got {:?}", i, val)),
                        };
                        u_args.push(b);
                    }
                    _ => {
                        let u = match val {
                            Value::Int(iv) => *iv as usize,
                            Value::Bool(bv) => usize::from(*bv),
                            Value::Float(fv) => *fv as usize,
                            Value::Nil => 0,
                            Value::Bytes(bv) => {
                                let ptr = bv.as_ptr() as usize;
                                _bytes_pins.push(Rc::clone(bv));
                                ptr
                            }
                            Value::Str(sv) => {
                                let c_str = CString::new(sv.as_str()).map_err(|e| e.to_string())?;
                                let ptr = c_str.as_ptr() as usize;
                                c_strings.push(c_str);
                                ptr
                            }
                            _ => 0,
                        };
                        u_args.push(u);
                    }
                }
            }

            let has_floats = !f_args.is_empty();
            while u_args.len() < 8 {
                u_args.push(0);
            }
            while f_args.len() < 8 {
                f_args.push(0.0);
            }

            // On Unix ABIs (SysV x86_64 / AAPCS64), GP integer registers (`rdi..r9` / `x0..x7`)
            // and FP registers (`xmm0..xmm7` / `d0..d7`) are independent classes, so passing
            // 6 GP slots + 4 FP slots handles both pure-float and mixed int/float calls safely.
            match ret_type {
                "float" | "f64" | "double" => {
                    let res = if !cfg!(windows) && has_floats {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            f64,
                            f64,
                            f64,
                            f64,
                        ) -> f64 = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            f_args[0], f_args[1], f_args[2], f_args[3],
                        )
                    } else if has_floats {
                        let f: unsafe extern "C" fn(f64, f64, f64, f64) -> f64 =
                            std::mem::transmute(raw_func);
                        f(f_args[0], f_args[1], f_args[2], f_args[3])
                    } else {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                        ) -> f64 = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            u_args[6], u_args[7],
                        )
                    };
                    Ok(Value::Float(res))
                }
                "string" | "cstr" | "str" => {
                    let ptr: *const c_char = if !cfg!(windows) && has_floats {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            f64,
                            f64,
                            f64,
                            f64,
                        ) -> *const c_char = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            f_args[0], f_args[1], f_args[2], f_args[3],
                        )
                    } else {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                        ) -> *const c_char = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            u_args[6], u_args[7],
                        )
                    };
                    if ptr.is_null() {
                        Ok(Value::Str(crate::text::Text::from(String::new())))
                    } else {
                        let c_str = CStr::from_ptr(ptr);
                        Ok(Value::Str(crate::text::Text::from(
                            c_str.to_string_lossy().into_owned(),
                        )))
                    }
                }
                "void" | "nil" => {
                    if !cfg!(windows) && has_floats {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            f64,
                            f64,
                            f64,
                            f64,
                        ) = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            f_args[0], f_args[1], f_args[2], f_args[3],
                        );
                    } else {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                        ) = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            u_args[6], u_args[7],
                        );
                    }
                    Ok(Value::Nil)
                }
                "bool" => {
                    let res: usize = if !cfg!(windows) && has_floats {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            f64,
                            f64,
                            f64,
                            f64,
                        ) -> u8 = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            f_args[0], f_args[1], f_args[2], f_args[3],
                        ) as usize
                    } else {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                        ) -> u8 = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            u_args[6], u_args[7],
                        ) as usize
                    };
                    Ok(Value::Bool(res != 0))
                }
                _ => {
                    let res: isize = if !cfg!(windows) && has_floats {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            f64,
                            f64,
                            f64,
                            f64,
                        ) -> isize = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            f_args[0], f_args[1], f_args[2], f_args[3],
                        )
                    } else {
                        let f: unsafe extern "C" fn(
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                            usize,
                        ) -> isize = std::mem::transmute(raw_func);
                        f(
                            u_args[0], u_args[1], u_args[2], u_args[3], u_args[4], u_args[5],
                            u_args[6], u_args[7],
                        )
                    };
                    Ok(Value::Int(res as i64))
                }
            }
        }
    })
}
