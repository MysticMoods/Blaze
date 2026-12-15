//! The `struct` standard library module.
//!
//! Provides binary data packing and unpacking according to format strings,
//! compatible with Python's `struct` module.

use crate::instructions::Value;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endian {
    Little,
    Big,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Alignment {
    Standard,
    Native,
}

#[derive(Debug, Clone)]
enum FieldType {
    Bool,
    Char,
    Int8,
    UInt8,
    Int16,
    UInt16,
    Int32,
    UInt32,
    Int64,
    UInt64,
    Float32,
    Float64,
    Bytes(usize),
    Pascal(usize),
}

#[derive(Debug, Clone)]
struct ParsedField {
    offset: usize,
    field_type: FieldType,
}

#[derive(Debug, Clone)]
struct ParsedFormat {
    fields: Vec<ParsedField>,
    size: usize,
    endian: Endian,
}

fn parse_format(fmt: &str) -> Result<ParsedFormat, String> {
    if fmt.is_empty() {
        return Ok(ParsedFormat {
            fields: Vec::new(),
            size: 0,
            endian: if cfg!(target_endian = "little") {
                Endian::Little
            } else {
                Endian::Big
            },
        });
    }

    let mut chars = fmt.chars().peekable();
    let mut endian = if cfg!(target_endian = "little") {
        Endian::Little
    } else {
        Endian::Big
    };
    let mut alignment = Alignment::Native;

    if let Some(&first) = chars.peek() {
        match first {
            '@' => {
                chars.next();
                endian = if cfg!(target_endian = "little") {
                    Endian::Little
                } else {
                    Endian::Big
                };
                alignment = Alignment::Native;
            }
            '=' => {
                chars.next();
                endian = if cfg!(target_endian = "little") {
                    Endian::Little
                } else {
                    Endian::Big
                };
                alignment = Alignment::Standard;
            }
            '<' => {
                chars.next();
                endian = Endian::Little;
                alignment = Alignment::Standard;
            }
            '>' | '!' => {
                chars.next();
                endian = Endian::Big;
                alignment = Alignment::Standard;
            }
            _ => {}
        }
    }

    let mut fields = Vec::new();
    let mut offset = 0usize;
    let mut max_align = 1usize;

    while let Some(c) = chars.next() {
        if c.is_ascii_whitespace() {
            continue;
        }

        let mut count: Option<usize> = None;
        if c.is_ascii_digit() {
            let mut num = c.to_digit(10).unwrap() as usize;
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() {
                    chars.next();
                    let digit = d.to_digit(10).unwrap() as usize;
                    num = num
                        .checked_mul(10)
                        .and_then(|n| n.checked_add(digit))
                        .ok_or_else(|| {
                            "OverflowError: struct format repeat count too large".to_string()
                        })?;
                } else {
                    break;
                }
            }
            count = Some(num);
        }

        let type_char = if count.is_some() {
            match chars.next() {
                Some(tc) => tc,
                None => {
                    return Err("struct error: repeat count with no format character".to_string())
                }
            }
        } else {
            c
        };

        let repeat = count.unwrap_or(1);

        match type_char {
            'x' => {
                offset = offset
                    .checked_add(repeat)
                    .ok_or_else(|| "OverflowError: struct format size overflow".to_string())?;
                crate::sandbox::check_string_bytes(offset, "struct format")?;
            }
            's' => {
                let end = offset
                    .checked_add(repeat)
                    .ok_or_else(|| "OverflowError: struct format size overflow".to_string())?;
                crate::sandbox::check_string_bytes(end, "struct format")?;
                fields.push(ParsedField {
                    offset,
                    field_type: FieldType::Bytes(repeat),
                });
                offset = end;
            }
            'p' => {
                let end = offset
                    .checked_add(repeat)
                    .ok_or_else(|| "OverflowError: struct format size overflow".to_string())?;
                crate::sandbox::check_string_bytes(end, "struct format")?;
                fields.push(ParsedField {
                    offset,
                    field_type: FieldType::Pascal(repeat),
                });
                offset = end;
            }
            '?' | 'c' | 'b' | 'B' | 'h' | 'H' | 'i' | 'I' | 'l' | 'L' | 'q' | 'Q' | 'f' | 'd' => {
                let (elem_size, align) = match type_char {
                    '?' | 'c' | 'b' | 'B' => (1, 1),
                    'h' | 'H' => (2, if alignment == Alignment::Native { 2 } else { 1 }),
                    'i' | 'I' | 'l' | 'L' | 'f' => {
                        (4, if alignment == Alignment::Native { 4 } else { 1 })
                    }
                    'q' | 'Q' | 'd' => (8, if alignment == Alignment::Native { 8 } else { 1 }),
                    _ => unreachable!(),
                };

                let ft = match type_char {
                    '?' => FieldType::Bool,
                    'c' => FieldType::Char,
                    'b' => FieldType::Int8,
                    'B' => FieldType::UInt8,
                    'h' => FieldType::Int16,
                    'H' => FieldType::UInt16,
                    'i' | 'l' => FieldType::Int32,
                    'I' | 'L' => FieldType::UInt32,
                    'q' => FieldType::Int64,
                    'Q' => FieldType::UInt64,
                    'f' => FieldType::Float32,
                    'd' => FieldType::Float64,
                    _ => unreachable!(),
                };

                let total_fields = fields
                    .len()
                    .checked_add(repeat)
                    .ok_or_else(|| "OverflowError: struct field count overflow".to_string())?;
                crate::sandbox::check_collection_len(
                    total_fields,
                    std::mem::size_of::<ParsedField>(),
                    "struct fields",
                )?;
                let needed_bytes = repeat
                    .checked_mul(elem_size)
                    .and_then(|b| offset.checked_add(b))
                    .ok_or_else(|| "OverflowError: struct format size overflow".to_string())?;
                crate::sandbox::check_string_bytes(needed_bytes, "struct format")?;

                for _ in 0..repeat {
                    if alignment == Alignment::Native && align > 1 {
                        let rem = offset % align;
                        if rem != 0 {
                            offset = offset
                                .checked_add(align - rem)
                                .ok_or_else(|| {
                                    "OverflowError: struct format size overflow".to_string()
                                })?;
                        }
                        if align > max_align {
                            max_align = align;
                        }
                    }
                    fields.push(ParsedField {
                        offset,
                        field_type: ft.clone(),
                    });
                    offset = offset
                        .checked_add(elem_size)
                        .ok_or_else(|| "OverflowError: struct format size overflow".to_string())?;
                }
                crate::sandbox::check_string_bytes(offset, "struct format")?;
            }
            other => {
                return Err(format!(
                    "struct error: bad char in struct format: '{}'",
                    other
                ));
            }
        }
    }

    if alignment == Alignment::Native && max_align > 1 {
        let rem = offset % max_align;
        if rem != 0 {
            offset = offset
                .checked_add(max_align - rem)
                .ok_or_else(|| "OverflowError: struct format size overflow".to_string())?;
        }
        crate::sandbox::check_string_bytes(offset, "struct format")?;
    }

    Ok(ParsedFormat {
        fields,
        size: offset,
        endian,
    })
}

fn pack_fields(parsed: &ParsedFormat, values: &[Value]) -> Result<Vec<u8>, String> {
    crate::sandbox::check_string_bytes(parsed.size, "struct.pack")?;
    let val_fields = &parsed.fields;

    if values.len() != val_fields.len() {
        return Err(format!(
            "struct error: pack expected {} arguments, got {}",
            val_fields.len(),
            values.len()
        ));
    }

    let mut out = vec![0u8; parsed.size];

    for (field, val) in val_fields.iter().zip(values.iter()) {
        match field.field_type {
            FieldType::Bool => {
                let b = match val {
                    Value::Bool(b) => *b,
                    Value::Int(n) => *n != 0,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not a boolean or integer (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                out[field.offset] = if b { 1 } else { 0 };
            }
            FieldType::Char => {
                let byte = match val {
                    Value::Bytes(b) if b.len() == 1 => b[0],
                    Value::Str(s) if s.as_str().len() == 1 => s.as_str().as_bytes()[0],
                    _ => {
                        return Err(format!(
                            "struct error: 'c' format requires a byte string of length 1 (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                out[field.offset] = byte;
            }
            FieldType::Int8 => {
                let n = match val {
                    Value::Int(n) => *n,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not an integer (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                if !(-128..=127).contains(&n) {
                    return Err(format!(
                        "struct error: 'b' format requires -128 <= number <= 127 (got {})",
                        n
                    ));
                }
                out[field.offset] = (n as i8) as u8;
            }
            FieldType::UInt8 => {
                let n = match val {
                    Value::Int(n) => *n,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not an integer (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                if !(0..=255).contains(&n) {
                    return Err(format!(
                        "struct error: 'B' format requires 0 <= number <= 255 (got {})",
                        n
                    ));
                }
                out[field.offset] = n as u8;
            }
            FieldType::Int16 => {
                let n = match val {
                    Value::Int(n) => *n,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not an integer (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                if !(-32768..=32767).contains(&n) {
                    return Err(format!(
                        "struct error: 'h' format requires -32768 <= number <= 32767 (got {})",
                        n
                    ));
                }
                let bytes = match parsed.endian {
                    Endian::Little => (n as i16).to_le_bytes(),
                    Endian::Big => (n as i16).to_be_bytes(),
                };
                out[field.offset..field.offset + 2].copy_from_slice(&bytes);
            }
            FieldType::UInt16 => {
                let n = match val {
                    Value::Int(n) => *n,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not an integer (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                if !(0..=65535).contains(&n) {
                    return Err(format!(
                        "struct error: 'H' format requires 0 <= number <= 65535 (got {})",
                        n
                    ));
                }
                let bytes = match parsed.endian {
                    Endian::Little => (n as u16).to_le_bytes(),
                    Endian::Big => (n as u16).to_be_bytes(),
                };
                out[field.offset..field.offset + 2].copy_from_slice(&bytes);
            }
            FieldType::Int32 => {
                let n = match val {
                    Value::Int(n) => *n,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not an integer (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                if !(-2147483648..=2147483647).contains(&n) {
                    return Err(format!(
                        "struct error: 'i' format requires -2147483648 <= number <= 2147483647 (got {})",
                        n
                    ));
                }
                let bytes = match parsed.endian {
                    Endian::Little => (n as i32).to_le_bytes(),
                    Endian::Big => (n as i32).to_be_bytes(),
                };
                out[field.offset..field.offset + 4].copy_from_slice(&bytes);
            }
            FieldType::UInt32 => {
                let n = match val {
                    Value::Int(n) => *n,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not an integer (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                if !(0..=4294967295).contains(&n) {
                    return Err(format!(
                        "struct error: 'I' format requires 0 <= number <= 4294967295 (got {})",
                        n
                    ));
                }
                let bytes = match parsed.endian {
                    Endian::Little => (n as u32).to_le_bytes(),
                    Endian::Big => (n as u32).to_be_bytes(),
                };
                out[field.offset..field.offset + 4].copy_from_slice(&bytes);
            }
            FieldType::Int64 => {
                let n = match val {
                    Value::Int(n) => *n,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not an integer (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                let bytes = match parsed.endian {
                    Endian::Little => n.to_le_bytes(),
                    Endian::Big => n.to_be_bytes(),
                };
                out[field.offset..field.offset + 8].copy_from_slice(&bytes);
            }
            FieldType::UInt64 => {
                let u: u64 = match val {
                    Value::Int(n) if *n >= 0 => *n as u64,
                    Value::BigInt(b) => {
                        use num_traits::ToPrimitive;
                        b.to_u64().ok_or_else(|| {
                            format!(
                                "struct error: 'Q' format requires 0 <= number <= 18446744073709551615 (got {})",
                                b
                            )
                        })?
                    }
                    _ => {
                        return Err(format!(
                            "struct error: 'Q' format requires non-negative integer (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                let bytes = match parsed.endian {
                    Endian::Little => u.to_le_bytes(),
                    Endian::Big => u.to_be_bytes(),
                };
                out[field.offset..field.offset + 8].copy_from_slice(&bytes);
            }
            FieldType::Float32 => {
                let f = match val {
                    Value::Float(f) => *f as f32,
                    Value::Int(n) => *n as f32,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not a float (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                let bytes = match parsed.endian {
                    Endian::Little => f.to_le_bytes(),
                    Endian::Big => f.to_be_bytes(),
                };
                out[field.offset..field.offset + 4].copy_from_slice(&bytes);
            }
            FieldType::Float64 => {
                let f = match val {
                    Value::Float(f) => *f,
                    Value::Int(n) => *n as f64,
                    _ => {
                        return Err(format!(
                            "struct error: required argument is not a float (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                let bytes = match parsed.endian {
                    Endian::Little => f.to_le_bytes(),
                    Endian::Big => f.to_be_bytes(),
                };
                out[field.offset..field.offset + 8].copy_from_slice(&bytes);
            }
            FieldType::Bytes(len) => {
                let src: &[u8] = match val {
                    Value::Bytes(b) => b.as_slice(),
                    Value::Str(s) => s.as_str().as_bytes(),
                    _ => {
                        return Err(format!(
                            "struct error: 's' format requires bytes or str (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                let copy_len = src.len().min(len);
                out[field.offset..field.offset + copy_len].copy_from_slice(&src[..copy_len]);
            }
            FieldType::Pascal(len) => {
                let src: &[u8] = match val {
                    Value::Bytes(b) => b.as_slice(),
                    Value::Str(s) => s.as_str().as_bytes(),
                    _ => {
                        return Err(format!(
                            "struct error: 'p' format requires bytes or str (got {})",
                            crate::vm::type_name(val)
                        ))
                    }
                };
                let max_content = len.saturating_sub(1);
                let actual_len = src.len().min(max_content).min(255);
                out[field.offset] = actual_len as u8;
                out[field.offset + 1..field.offset + 1 + actual_len]
                    .copy_from_slice(&src[..actual_len]);
            }
        }
    }

    Ok(out)
}

fn unpack_fields(parsed: &ParsedFormat, buf: &[u8]) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();

    for field in &parsed.fields {
        match field.field_type {
            FieldType::Bool => {
                out.push(Value::Bool(buf[field.offset] != 0));
            }
            FieldType::Char => {
                out.push(Value::Bytes(Rc::new(vec![buf[field.offset]])));
            }
            FieldType::Int8 => {
                out.push(Value::Int((buf[field.offset] as i8) as i64));
            }
            FieldType::UInt8 => {
                out.push(Value::Int(buf[field.offset] as i64));
            }
            FieldType::Int16 => {
                let b = [buf[field.offset], buf[field.offset + 1]];
                let n = match parsed.endian {
                    Endian::Little => i16::from_le_bytes(b),
                    Endian::Big => i16::from_be_bytes(b),
                };
                out.push(Value::Int(n as i64));
            }
            FieldType::UInt16 => {
                let b = [buf[field.offset], buf[field.offset + 1]];
                let n = match parsed.endian {
                    Endian::Little => u16::from_le_bytes(b),
                    Endian::Big => u16::from_be_bytes(b),
                };
                out.push(Value::Int(n as i64));
            }
            FieldType::Int32 => {
                let mut b = [0u8; 4];
                b.copy_from_slice(&buf[field.offset..field.offset + 4]);
                let n = match parsed.endian {
                    Endian::Little => i32::from_le_bytes(b),
                    Endian::Big => i32::from_be_bytes(b),
                };
                out.push(Value::Int(n as i64));
            }
            FieldType::UInt32 => {
                let mut b = [0u8; 4];
                b.copy_from_slice(&buf[field.offset..field.offset + 4]);
                let n = match parsed.endian {
                    Endian::Little => u32::from_le_bytes(b),
                    Endian::Big => u32::from_be_bytes(b),
                };
                out.push(Value::Int(n as i64));
            }
            FieldType::Int64 => {
                let mut b = [0u8; 8];
                b.copy_from_slice(&buf[field.offset..field.offset + 8]);
                let n = match parsed.endian {
                    Endian::Little => i64::from_le_bytes(b),
                    Endian::Big => i64::from_be_bytes(b),
                };
                out.push(Value::Int(n));
            }
            FieldType::UInt64 => {
                let mut b = [0u8; 8];
                b.copy_from_slice(&buf[field.offset..field.offset + 8]);
                let u = match parsed.endian {
                    Endian::Little => u64::from_le_bytes(b),
                    Endian::Big => u64::from_be_bytes(b),
                };
                if u <= i64::MAX as u64 {
                    out.push(Value::Int(u as i64));
                } else {
                    out.push(Value::integer(u.into()));
                }
            }
            FieldType::Float32 => {
                let mut b = [0u8; 4];
                b.copy_from_slice(&buf[field.offset..field.offset + 4]);
                let f = match parsed.endian {
                    Endian::Little => f32::from_le_bytes(b),
                    Endian::Big => f32::from_be_bytes(b),
                };
                out.push(Value::Float(f as f64));
            }
            FieldType::Float64 => {
                let mut b = [0u8; 8];
                b.copy_from_slice(&buf[field.offset..field.offset + 8]);
                let f = match parsed.endian {
                    Endian::Little => f64::from_le_bytes(b),
                    Endian::Big => f64::from_be_bytes(b),
                };
                out.push(Value::Float(f));
            }
            FieldType::Bytes(len) => {
                out.push(Value::Bytes(Rc::new(
                    buf[field.offset..field.offset + len].to_vec(),
                )));
            }
            FieldType::Pascal(len) => {
                let actual_len = buf[field.offset] as usize;
                let max_len = len.saturating_sub(1);
                let read_len = actual_len.min(max_len);
                out.push(Value::Bytes(Rc::new(
                    buf[field.offset + 1..field.offset + 1 + read_len].to_vec(),
                )));
            }
        }
    }

    Ok(out)
}

fn extract_buffer(val: &Value) -> Result<Vec<u8>, String> {
    match val {
        Value::Bytes(b) => Ok((**b).clone()),
        Value::Str(s) => Ok(s.as_str().as_bytes().to_vec()),
        Value::List(l) => {
            let mut out = Vec::with_capacity(l.borrow().len());
            for item in l.borrow().iter() {
                match item {
                    Value::Int(n) if (0..=255).contains(n) => out.push(*n as u8),
                    _ => return Err("buffer elements must be bytes in 0..255".to_string()),
                }
            }
            Ok(out)
        }
        other => Err(format!(
            "struct requires a bytes-like object, got {}",
            crate::vm::type_name(other)
        )),
    }
}

pub fn load() -> Value {
    let mut dict = HashMap::new();

    // struct.calcsize(format)
    dict.insert(
        "calcsize".to_string(),
        Value::NativeFunction(|args| {
            let Some(Value::Str(fmt)) = args.first() else {
                return Err("struct.calcsize requires a format string".to_string());
            };
            let parsed = parse_format(fmt.as_str())?;
            Ok(Value::Int(parsed.size as i64))
        }),
    );

    // struct.pack(format, *values)
    dict.insert(
        "pack".to_string(),
        Value::NativeFunction(|args| {
            let Some(Value::Str(fmt)) = args.first() else {
                return Err("struct.pack requires a format string as first argument".to_string());
            };
            let parsed = parse_format(fmt.as_str())?;
            let packed = pack_fields(&parsed, &args[1..])?;
            Ok(Value::Bytes(Rc::new(packed)))
        }),
    );

    // struct.unpack(format, buffer)
    dict.insert(
        "unpack".to_string(),
        Value::NativeFunction(|args| {
            let Some(Value::Str(fmt)) = args.first() else {
                return Err("struct.unpack requires a format string as first argument".to_string());
            };
            let Some(buf_val) = args.get(1) else {
                return Err("struct.unpack requires a buffer as second argument".to_string());
            };
            let parsed = parse_format(fmt.as_str())?;
            let buf = extract_buffer(buf_val)?;
            if buf.len() != parsed.size {
                return Err(format!(
                    "struct error: unpack requires a buffer of {} bytes (got {})",
                    parsed.size,
                    buf.len()
                ));
            }
            let unpacked = unpack_fields(&parsed, &buf)?;
            Ok(Value::Tuple(Rc::from(unpacked.into_boxed_slice())))
        }),
    );

    // struct.unpack_from(format, buffer, offset=0)
    dict.insert(
        "unpack_from".to_string(),
        Value::NativeFunction(|args| {
            let Some(Value::Str(fmt)) = args.first() else {
                return Err(
                    "struct.unpack_from requires a format string as first argument".to_string(),
                );
            };
            let Some(buf_val) = args.get(1) else {
                return Err("struct.unpack_from requires a buffer as second argument".to_string());
            };
            let offset = match args.get(2) {
                Some(Value::Int(n)) if *n >= 0 => *n as usize,
                None | Some(Value::Nil) => 0,
                _ => return Err("struct.unpack_from offset must be a non-negative integer".to_string()),
            };
            let parsed = parse_format(fmt.as_str())?;
            let buf = extract_buffer(buf_val)?;
            if offset + parsed.size > buf.len() {
                return Err(format!(
                    "struct error: unpack_from requires a buffer of at least {} bytes at offset {} (got {})",
                    parsed.size,
                    offset,
                    buf.len()
                ));
            }
            let unpacked = unpack_fields(&parsed, &buf[offset..])?;
            Ok(Value::Tuple(Rc::from(unpacked.into_boxed_slice())))
        }),
    );

    // struct.pack_into(format, buffer, offset, *values)
    dict.insert(
        "pack_into".to_string(),
        Value::NativeFunction(|args| {
            let Some(Value::Str(fmt)) = args.first() else {
                return Err(
                    "struct.pack_into requires a format string as first argument".to_string(),
                );
            };
            let Some(buf_val) = args.get(1) else {
                return Err("struct.pack_into requires a buffer as second argument".to_string());
            };
            let offset = match args.get(2) {
                Some(Value::Int(n)) if *n >= 0 => *n as usize,
                _ => return Err("struct.pack_into offset must be a non-negative integer".to_string()),
            };
            let parsed = parse_format(fmt.as_str())?;
            let packed = pack_fields(&parsed, &args[3..])?;

            match buf_val {
                Value::List(list_ref) => {
                    let mut list = list_ref.borrow_mut();
                    if offset + packed.len() > list.len() {
                        return Err(format!(
                            "struct error: pack_into requires a buffer of at least {} bytes at offset {} (got {})",
                            packed.len(),
                            offset,
                            list.len()
                        ));
                    }
                    for (i, &b) in packed.iter().enumerate() {
                        list[offset + i] = Value::Int(b as i64);
                    }
                }
                _ => {
                    return Err(
                        "struct.pack_into requires a mutable buffer (such as bytearray or list)"
                            .to_string(),
                    );
                }
            }

            Ok(Value::Nil)
        }),
    );

    // struct.error
    dict.insert("error".to_string(), Value::Type(Rc::from("struct.error")));

    crate::instructions::dict_from_strings(dict)
}
