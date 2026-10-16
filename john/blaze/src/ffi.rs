use std::collections::HashMap;
use std::cell::RefCell;
use std::ffi::{CString, CStr};
use std::os::raw::c_char;
use crate::instructions::Value;

thread_local! {
    static LIBRARIES: RefCell<HashMap<i64, libloading::Library>> = RefCell::new(HashMap::new());
    static LIB_COUNTER: RefCell<i64> = const { RefCell::new(0) };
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

pub fn call_ffi(
    lib_id: i64,
    func_name: &str,
    arg_types: Vec<String>,
    ret_type: &str,
    args: Vec<Value>,
) -> Result<Value, String> {
    LIBRARIES.with(|libs| {
        let libs = libs.borrow();
        let lib = libs.get(&lib_id).ok_or_else(|| format!("Library ID {} not found", lib_id))?;
        
        unsafe {
            // Find the symbol
            let func_symbol: libloading::Symbol<unsafe extern "C" fn()> = lib.get(func_name.as_bytes())
                .map_err(|e| format!("Function {} not found: {}", func_name, e))?;
            
            let raw_func = *func_symbol;

            // Convert arguments
            // We support: "int" (integer or pointer/string address), "float", "string"
            let mut u_args = Vec::new();
            let mut f_args = Vec::new();
            // To keep CStrings alive during the call
            let mut c_strings = Vec::new();

            for (i, val) in args.iter().enumerate() {
                let typ = arg_types.get(i).map(|s| s.as_str()).unwrap_or("int");
                match typ {
                    "float" => {
                        let f = match val {
                            Value::Float(fv) => *fv,
                            Value::Int(iv) => *iv as f64,
                            _ => return Err(format!("Arg {} expected float, got {:?}", i, val)),
                        };
                        f_args.push(f);
                    }
                    "string" => {
                        let s = match val {
                            Value::Str(sv) => sv.clone(),
                            _ => return Err(format!("Arg {} expected string, got {:?}", i, val)),
                        };
                        let c_str = CString::new(s).map_err(|e| e.to_string())?;
                        u_args.push(c_str.as_ptr() as usize);
                        c_strings.push(c_str);
                    }
                    _ => { // default "int"
                        let u = match val {
                            Value::Int(iv) => *iv as usize,
                            Value::Float(fv) => *fv as usize,
                            Value::Str(sv) => {
                                // Pass raw string pointer if type wasn't specified but it's a string
                                let c_str = CString::new(sv.clone()).map_err(|e| e.to_string())?;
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

            // Pad args to avoid compile-time parameter length issues in dispatching
            while u_args.len() < 4 { u_args.push(0); }
            while f_args.len() < 4 { f_args.push(0.0); }

            // Dynamic Dispatch depending on arg types and return type
            // For simplicity, we support up to 4 integer/pointer args and up to 4 float args
            // Let's check the return type:
            match ret_type {
                "float" => {
                    // Assume float args are used if present, otherwise integer args
                    let res = if !f_args.is_empty() && args.iter().any(|v| matches!(v, Value::Float(_))) {
                        let f: unsafe extern "C" fn(f64, f64, f64, f64) -> f64 = std::mem::transmute(raw_func);
                        f(f_args[0], f_args[1], f_args[2], f_args[3])
                    } else {
                        let f: unsafe extern "C" fn(usize, usize, usize, usize) -> f64 = std::mem::transmute(raw_func);
                        f(u_args[0], u_args[1], u_args[2], u_args[3])
                    };
                    Ok(Value::Float(res))
                }
                "string" => {
                    let f: unsafe extern "C" fn(usize, usize, usize, usize) -> *const c_char = std::mem::transmute(raw_func);
                    let ptr = f(u_args[0], u_args[1], u_args[2], u_args[3]);
                    if ptr.is_null() {
                        Ok(Value::Str(crate::text::Text::from("\"\"".to_string())))
                    } else {
                        let c_str = CStr::from_ptr(ptr);
                        let s = c_str.to_string_lossy().into_owned();
                        Ok(Value::Str(crate::text::Text::from(s)))
                    }
                }
                _ => { // default "int"
                    let f: unsafe extern "C" fn(usize, usize, usize, usize) -> isize = std::mem::transmute(raw_func);
                    let res = f(u_args[0], u_args[1], u_args[2], u_args[3]);
                    Ok(Value::Int(res as i64))
                }
            }
        }
    })
}
