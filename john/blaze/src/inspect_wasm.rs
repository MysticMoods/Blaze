//! Minimal pure-Rust WebAssembly binary -> WAT text disassembler for `blaze inspect --target wasm32`.

use std::collections::HashMap;
use std::fmt::Write;

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn byte(&mut self) -> Result<u8, String> {
        let b = *self.data.get(self.pos).ok_or("unexpected EOF in wasm binary")?;
        self.pos += 1;
        Ok(b)
    }

    fn bytes(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(len).ok_or("length overflow")?;
        let slice = self.data.get(self.pos..end).ok_or("unexpected EOF reading bytes")?;
        self.pos = end;
        Ok(slice)
    }

    fn uleb32(&mut self) -> Result<u32, String> {
        let mut result: u32 = 0;
        let mut shift = 0;
        loop {
            let b = self.byte()?;
            result |= u32::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift >= 35 {
                return Err("malformed u32 LEB128".to_string());
            }
        }
    }

    fn sleb32(&mut self) -> Result<i32, String> {
        let mut result: i64 = 0;
        let mut shift = 0;
        let mut byte;
        loop {
            byte = self.byte()?;
            result |= i64::from(byte & 0x7f) << shift;
            shift += 7;
            if (byte & 0x80) == 0 {
                break;
            }
            if shift >= 35 {
                return Err("malformed i32 LEB128".to_string());
            }
        }
        if shift < 32 && (byte & 0x40) != 0 {
            result |= !0i64 << shift;
        }
        Ok(result as i32)
    }

    fn sleb64(&mut self) -> Result<i64, String> {
        let mut result: i128 = 0;
        let mut shift = 0;
        let mut byte;
        loop {
            byte = self.byte()?;
            result |= i128::from(byte & 0x7f) << shift;
            shift += 7;
            if (byte & 0x80) == 0 {
                break;
            }
            if shift >= 70 {
                return Err("malformed i64 LEB128".to_string());
            }
        }
        if shift < 64 && (byte & 0x40) != 0 {
            result |= !0i128 << shift;
        }
        Ok(result as i64)
    }

    fn name(&mut self) -> Result<String, String> {
        let len = self.uleb32()? as usize;
        let raw = self.bytes(len)?;
        Ok(String::from_utf8_lossy(raw).into_owned())
    }
}

fn val_type_name(b: u8) -> &'static str {
    match b {
        0x7f => "i32",
        0x7e => "i64",
        0x7d => "f32",
        0x7c => "f64",
        0x40 => "",
        _ => "any",
    }
}

#[derive(Clone)]
struct FuncType {
    params: Vec<u8>,
    results: Vec<u8>,
}

struct ImportFunc {
    module: String,
    name: String,
    type_idx: u32,
}

pub fn disassemble_wasm(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
        return Err("invalid WASM magic header".to_string());
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let mut cur = Cursor::new(&bytes[8..]);

    let mut types: Vec<FuncType> = Vec::new();
    let mut import_funcs: Vec<ImportFunc> = Vec::new();
    let mut defined_func_types: Vec<u32> = Vec::new();
    let mut memories: Vec<(u32, Option<u32>)> = Vec::new();
    let mut globals: Vec<(u8, bool, String)> = Vec::new();
    let mut exports: Vec<(String, u8, u32)> = Vec::new();
    let mut start_fn: Option<u32> = None;
    let mut bodies: Vec<&[u8]> = Vec::new();
    let mut data_segs: Vec<(String, Vec<u8>)> = Vec::new();

    while !cur.eof() {
        let sec_id = cur.byte()?;
        let sec_len = cur.uleb32()? as usize;
        let sec_bytes = cur.bytes(sec_len)?;
        let mut sc = Cursor::new(sec_bytes);

        match sec_id {
            1 => {
                let count = sc.uleb32()?;
                for _ in 0..count {
                    let form = sc.byte()?;
                    if form != 0x60 {
                        return Err(format!("unsupported type form 0x{form:02x}"));
                    }
                    let np = sc.uleb32()?;
                    let mut params = Vec::with_capacity(np as usize);
                    for _ in 0..np {
                        params.push(sc.byte()?);
                    }
                    let nr = sc.uleb32()?;
                    let mut results = Vec::with_capacity(nr as usize);
                    for _ in 0..nr {
                        results.push(sc.byte()?);
                    }
                    types.push(FuncType { params, results });
                }
            }
            2 => {
                let count = sc.uleb32()?;
                for _ in 0..count {
                    let module = sc.name()?;
                    let name = sc.name()?;
                    let kind = sc.byte()?;
                    match kind {
                        0x00 => {
                            let type_idx = sc.uleb32()?;
                            import_funcs.push(ImportFunc { module, name, type_idx });
                        }
                        0x01 => {
                            let _ = sc.byte()?;
                            let flags = sc.byte()?;
                            let _ = sc.uleb32()?;
                            if (flags & 1) != 0 {
                                let _ = sc.uleb32()?;
                            }
                        }
                        0x02 => {
                            let flags = sc.byte()?;
                            let _ = sc.uleb32()?;
                            if (flags & 1) != 0 {
                                let _ = sc.uleb32()?;
                            }
                        }
                        0x03 => {
                            let _ = sc.byte()?;
                            let _ = sc.byte()?;
                        }
                        _ => break,
                    }
                }
            }
            3 => {
                let count = sc.uleb32()?;
                for _ in 0..count {
                    defined_func_types.push(sc.uleb32()?);
                }
            }
            5 => {
                let count = sc.uleb32()?;
                for _ in 0..count {
                    let flags = sc.byte()?;
                    let init = sc.uleb32()?;
                    let max = if (flags & 1) != 0 { Some(sc.uleb32()?) } else { None };
                    memories.push((init, max));
                }
            }
            6 => {
                let count = sc.uleb32()?;
                for _ in 0..count {
                    let vt = sc.byte()?;
                    let mutable = sc.byte()? == 1;
                    let init = read_const_expr(&mut sc)?;
                    globals.push((vt, mutable, init));
                }
            }
            7 => {
                let count = sc.uleb32()?;
                for _ in 0..count {
                    let name = sc.name()?;
                    let kind = sc.byte()?;
                    let idx = sc.uleb32()?;
                    exports.push((name, kind, idx));
                }
            }
            8 => {
                start_fn = Some(sc.uleb32()?);
            }
            10 => {
                let count = sc.uleb32()?;
                for _ in 0..count {
                    let body_len = sc.uleb32()? as usize;
                    bodies.push(sc.bytes(body_len)?);
                }
            }
            11 => {
                let count = sc.uleb32()?;
                for _ in 0..count {
                    let flags = sc.uleb32()?;
                    let offset_expr = if flags == 0 {
                        read_const_expr(&mut sc)?
                    } else if flags == 2 {
                        let _mem = sc.uleb32()?;
                        read_const_expr(&mut sc)?
                    } else {
                        "passive".to_string()
                    };
                    let len = sc.uleb32()? as usize;
                    let raw = sc.bytes(len)?.to_vec();
                    data_segs.push((offset_expr, raw));
                }
            }
            _ => {}
        }
    }

    let mut func_names: HashMap<u32, String> = HashMap::new();
    for (i, imp) in import_funcs.iter().enumerate() {
        func_names.insert(i as u32, format!("${}.{}", imp.module, imp.name));
    }
    for (name, kind, idx) in &exports {
        if *kind == 0 {
            func_names.entry(*idx).or_insert_with(|| format!("${name}"));
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "(module ;; wasm v{version}, {} bytes", bytes.len());
    for (i, t) in types.iter().enumerate() {
        let _ = write!(out, "  (type (;{i};) (func");
        if !t.params.is_empty() {
            out.push_str(" (param");
            for p in &t.params {
                let _ = write!(out, " {}", val_type_name(*p));
            }
            out.push(')');
        }
        if !t.results.is_empty() {
            out.push_str(" (result");
            for r in &t.results {
                let _ = write!(out, " {}", val_type_name(*r));
            }
            out.push(')');
        }
        out.push_str("))\n");
    }

    for (i, imp) in import_funcs.iter().enumerate() {
        let fname = func_names.get(&(i as u32)).map(|s| s.as_str()).unwrap_or("");
        let _ = writeln!(
            out,
            "  (import \"{}\" \"{}\" (func {} (type {})))",
            imp.module, imp.name, fname, imp.type_idx
        );
    }

    for (i, (init, max)) in memories.iter().enumerate() {
        match max {
            Some(m) => {
                let _ = writeln!(out, "  (memory (;{i};) {init} {m}) ;; {} KB initial", init * 64);
            }
            None => {
                let _ = writeln!(out, "  (memory (;{i};) {init}) ;; {} KB initial", init * 64);
            }
        }
    }

    for (i, (vt, mutable, init)) in globals.iter().enumerate() {
        let ty = if *mutable {
            format!("(mut {})", val_type_name(*vt))
        } else {
            val_type_name(*vt).to_string()
        };
        let _ = writeln!(out, "  (global (;{i};) {ty} ({init}))");
    }

    for (name, kind, idx) in &exports {
        let k = match kind {
            0 => "func",
            1 => "table",
            2 => "memory",
            3 => "global",
            _ => "item",
        };
        let target = if *kind == 0 {
            func_names.get(idx).cloned().unwrap_or_else(|| idx.to_string())
        } else {
            idx.to_string()
        };
        let _ = writeln!(out, "  (export \"{name}\" ({k} {target}))");
    }
    if let Some(s) = start_fn {
        let _ = writeln!(out, "  (start {s})");
    }

    let import_count = import_funcs.len() as u32;
    for (local_i, body) in bodies.iter().enumerate() {
        let fidx = import_count + local_i as u32;
        let type_idx = *defined_func_types.get(local_i).unwrap_or(&0);
        let sig = types.get(type_idx as usize);
        let fname = func_names
            .get(&fidx)
            .cloned()
            .unwrap_or_else(|| format!("$f{fidx}"));
        let _ = write!(out, "\n  (func {fname} (;{fidx};) (type {type_idx})");
        if let Some(sig) = sig {
            if !sig.params.is_empty() {
                out.push_str(" (param");
                for p in &sig.params {
                    let _ = write!(out, " {}", val_type_name(*p));
                }
                out.push(')');
            }
            if !sig.results.is_empty() {
                out.push_str(" (result");
                for r in &sig.results {
                    let _ = write!(out, " {}", val_type_name(*r));
                }
                out.push(')');
            }
        }
        out.push('\n');

        let mut bc = Cursor::new(body);
        if let Ok(local_groups) = bc.uleb32() {
            let mut locals_out = Vec::new();
            for _ in 0..local_groups {
                if let (Ok(n), Ok(vt)) = (bc.uleb32(), bc.byte()) {
                    for _ in 0..n {
                        locals_out.push(val_type_name(vt));
                    }
                }
            }
            if !locals_out.is_empty() {
                let _ = writeln!(out, "    (local {})", locals_out.join(" "));
            }
        }
        disassemble_instructions(&mut bc, &func_names, &mut out)?;
        out.push_str("  )\n");
    }

    for (offset_expr, raw) in &data_segs {
        let preview = escape_data(raw, 48);
        let _ = writeln!(out, "  (data ({offset_expr}) \"{preview}\") ;; {} bytes", raw.len());
    }

    out.push_str(")\n");
    Ok(out)
}

fn read_const_expr(cur: &mut Cursor<'_>) -> Result<String, String> {
    let op = cur.byte()?;
    let val = match op {
        0x41 => format!("i32.const {}", cur.sleb32()?),
        0x42 => format!("i64.const {}", cur.sleb64()?),
        0x43 => {
            let b = cur.bytes(4)?;
            format!("f32.const {}", f32::from_le_bytes(b.try_into().unwrap()))
        }
        0x44 => {
            let b = cur.bytes(8)?;
            format!("f64.const {}", f64::from_le_bytes(b.try_into().unwrap()))
        }
        0x23 => format!("global.get {}", cur.uleb32()?),
        other => format!("op 0x{other:02x}"),
    };
    while !cur.eof() {
        if cur.byte()? == 0x0b {
            break;
        }
    }
    Ok(val)
}

fn disassemble_instructions(
    cur: &mut Cursor<'_>,
    func_names: &HashMap<u32, String>,
    out: &mut String,
) -> Result<(), String> {
    let mut depth: usize = 1;
    while !cur.eof() {
        let op = cur.byte()?;
        if op == 0x0b {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                break;
            }
            let _ = writeln!(out, "{}end", "  ".repeat(depth + 1));
            continue;
        }
        if op == 0x05 {
            let pad = "  ".repeat(depth);
            let _ = writeln!(out, "{pad}else");
            continue;
        }

        let pad = "  ".repeat(depth + 1);
        match op {
            0x00 => { let _ = writeln!(out, "{pad}unreachable"); }
            0x01 => { let _ = writeln!(out, "{pad}nop"); }
            0x02 | 0x03 | 0x04 => {
                let bt = cur.byte()?;
                let name = match op { 0x02 => "block", 0x03 => "loop", _ => "if" };
                let res = val_type_name(bt);
                if res.is_empty() {
                    let _ = writeln!(out, "{pad}{name}");
                } else {
                    let _ = writeln!(out, "{pad}{name} (result {res})");
                }
                depth += 1;
            }
            0x0c => { let _ = writeln!(out, "{pad}br {}", cur.uleb32()?); }
            0x0d => { let _ = writeln!(out, "{pad}br_if {}", cur.uleb32()?); }
            0x0e => {
                let n = cur.uleb32()?;
                let mut targets = Vec::with_capacity(n as usize + 1);
                for _ in 0..=n {
                    targets.push(cur.uleb32()?.to_string());
                }
                let _ = writeln!(out, "{pad}br_table {}", targets.join(" "));
            }
            0x0f => { let _ = writeln!(out, "{pad}return"); }
            0x10 => {
                let idx = cur.uleb32()?;
                let name = func_names.get(&idx).cloned().unwrap_or_else(|| idx.to_string());
                let _ = writeln!(out, "{pad}call {name}");
            }
            0x11 => {
                let ty = cur.uleb32()?;
                let tbl = cur.uleb32()?;
                let _ = writeln!(out, "{pad}call_indirect (type {ty}) (table {tbl})");
            }
            0x1a => { let _ = writeln!(out, "{pad}drop"); }
            0x1b => { let _ = writeln!(out, "{pad}select"); }
            0x20 => { let _ = writeln!(out, "{pad}local.get {}", cur.uleb32()?); }
            0x21 => { let _ = writeln!(out, "{pad}local.set {}", cur.uleb32()?); }
            0x22 => { let _ = writeln!(out, "{pad}local.tee {}", cur.uleb32()?); }
            0x23 => { let _ = writeln!(out, "{pad}global.get {}", cur.uleb32()?); }
            0x24 => { let _ = writeln!(out, "{pad}global.set {}", cur.uleb32()?); }
            0x28..=0x3e => {
                let _align = cur.uleb32()?;
                let offset = cur.uleb32()?;
                let mnem = mem_mnemonic(op);
                if offset == 0 {
                    let _ = writeln!(out, "{pad}{mnem}");
                } else {
                    let _ = writeln!(out, "{pad}{mnem} offset={offset}");
                }
            }
            0x3f => {
                let _ = cur.byte()?;
                let _ = writeln!(out, "{pad}memory.size");
            }
            0x40 => {
                let _ = cur.byte()?;
                let _ = writeln!(out, "{pad}memory.grow");
            }
            0x41 => { let _ = writeln!(out, "{pad}i32.const {}", cur.sleb32()?); }
            0x42 => { let _ = writeln!(out, "{pad}i64.const {}", cur.sleb64()?); }
            0x43 => {
                let b = cur.bytes(4)?;
                let _ = writeln!(out, "{pad}f32.const {}", f32::from_le_bytes(b.try_into().unwrap()));
            }
            0x44 => {
                let b = cur.bytes(8)?;
                let _ = writeln!(out, "{pad}f64.const {}", f64::from_le_bytes(b.try_into().unwrap()));
            }
            0x45..=0xc4 => {
                let _ = writeln!(out, "{pad}{}", simple_mnemonic(op));
            }
            other => {
                let _ = writeln!(out, "{pad};; opcode 0x{other:02x}");
            }
        }
    }
    Ok(())
}

fn mem_mnemonic(op: u8) -> &'static str {
    match op {
        0x28 => "i32.load", 0x29 => "i64.load", 0x2a => "f32.load", 0x2b => "f64.load",
        0x2c => "i32.load8_s", 0x2d => "i32.load8_u", 0x2e => "i32.load16_s", 0x2f => "i32.load16_u",
        0x30 => "i64.load8_s", 0x31 => "i64.load8_u", 0x32 => "i64.load16_s", 0x33 => "i64.load16_u",
        0x34 => "i64.load32_s", 0x35 => "i64.load32_u",
        0x36 => "i32.store", 0x37 => "i64.store", 0x38 => "f32.store", 0x39 => "f64.store",
        0x3a => "i32.store8", 0x3b => "i32.store16", 0x3c => "i64.store8", 0x3d => "i64.store16",
        0x3e => "i64.store32",
        _ => "mem",
    }
}

fn simple_mnemonic(op: u8) -> &'static str {
    match op {
        0x45 => "i32.eqz", 0x46 => "i32.eq", 0x47 => "i32.ne", 0x48 => "i32.lt_s",
        0x49 => "i32.lt_u", 0x4a => "i32.gt_s", 0x4b => "i32.gt_u", 0x4c => "i32.le_s",
        0x4d => "i32.le_u", 0x4e => "i32.ge_s", 0x4f => "i32.ge_u",
        0x50 => "i64.eqz", 0x51 => "i64.eq", 0x52 => "i64.ne", 0x53 => "i64.lt_s",
        0x54 => "i64.lt_u", 0x55 => "i64.gt_s", 0x56 => "i64.gt_u", 0x57 => "i64.le_s",
        0x58 => "i64.le_u", 0x59 => "i64.ge_s", 0x5a => "i64.ge_u",
        0x5b => "f32.eq", 0x5c => "f32.ne", 0x5d => "f32.lt", 0x5e => "f32.gt", 0x5f => "f32.le", 0x60 => "f32.ge",
        0x61 => "f64.eq", 0x62 => "f64.ne", 0x63 => "f64.lt", 0x64 => "f64.gt", 0x65 => "f64.le", 0x66 => "f64.ge",
        0x67 => "i32.clz", 0x68 => "i32.ctz", 0x69 => "i32.popcnt",
        0x6a => "i32.add", 0x6b => "i32.sub", 0x6c => "i32.mul", 0x6d => "i32.div_s", 0x6e => "i32.div_u",
        0x6f => "i32.rem_s", 0x70 => "i32.rem_u", 0x71 => "i32.and", 0x72 => "i32.or", 0x73 => "i32.xor",
        0x74 => "i32.shl", 0x75 => "i32.shr_s", 0x76 => "i32.shr_u", 0x77 => "i32.rotl", 0x78 => "i32.rotr",
        0x79 => "i64.clz", 0x7a => "i64.ctz", 0x7b => "i64.popcnt",
        0x7c => "i64.add", 0x7d => "i64.sub", 0x7e => "i64.mul", 0x7f => "i64.div_s", 0x80 => "i64.div_u",
        0x81 => "i64.rem_s", 0x82 => "i64.rem_u", 0x83 => "i64.and", 0x84 => "i64.or", 0x85 => "i64.xor",
        0x86 => "i64.shl", 0x87 => "i64.shr_s", 0x88 => "i64.shr_u", 0x89 => "i64.rotl", 0x8a => "i64.rotr",
        0x8b => "f32.abs", 0x8c => "f32.neg", 0x8d => "f32.ceil", 0x8e => "f32.floor", 0x8f => "f32.trunc",
        0x90 => "f32.nearest", 0x91 => "f32.sqrt", 0x92 => "f32.add", 0x93 => "f32.sub", 0x94 => "f32.mul", 0x95 => "f32.div",
        0x99 => "f64.abs", 0x9a => "f64.neg", 0x9b => "f64.ceil", 0x9c => "f64.floor", 0x9d => "f64.trunc",
        0x9e => "f64.nearest", 0x9f => "f64.sqrt", 0xa0 => "f64.add", 0xa1 => "f64.sub", 0xa2 => "f64.mul", 0xa3 => "f64.div",
        0xa7 => "i32.wrap_i64", 0xa8 => "i32.trunc_f32_s", 0xaa => "i32.trunc_f64_s",
        0xac => "i64.extend_i32_s", 0xad => "i64.extend_i32_u", 0xae => "i64.trunc_f32_s", 0xb0 => "i64.trunc_f64_s",
        0xb2 => "f32.convert_i32_s", 0xb4 => "f32.convert_i64_s", 0xb6 => "f32.demote_f64",
        0xb7 => "f64.convert_i32_s", 0xb8 => "f64.convert_i32_u", 0xb9 => "f64.convert_i64_s", 0xbb => "f64.promote_f32",
        0xbc => "i32.reinterpret_f32", 0xbd => "i64.reinterpret_f64", 0xbe => "f32.reinterpret_i32", 0xbf => "f64.reinterpret_i64",
        _ => "op",
    }
}

fn escape_data(raw: &[u8], limit: usize) -> String {
    let mut s = String::new();
    for &b in raw.iter().take(limit) {
        if (0x20..=0x7e).contains(&b) && b != b'"' && b != b'\\' {
            s.push(b as char);
        } else {
            let _ = write!(s, "\\{b:02x}");
        }
    }
    if raw.len() > limit {
        s.push_str("...");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disassembles_compiled_wasm_program() {
        let src = "@wasm_export\ndef add(a: i32, b: i32) -> i32 {\n    return a + b\n}\n";
        let program = crate::parse_program(src, "test.bl").unwrap();
        let artifact = crate::wasm::compile_program_to_wasm(&program).unwrap();
        let wat = disassemble_wasm(&artifact.bytes).unwrap();
        assert!(wat.contains("(module"));
        assert!(wat.contains("(export \"add\" (func $add))"));
        assert!(wat.contains("i32.add"));
    }
}
