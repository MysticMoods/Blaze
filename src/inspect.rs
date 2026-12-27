//! `blaze inspect --target <vm|c|native|wasm32|rp2040> <file.bl>`
//!
//! Emits human-readable generated artifacts (VM bytecode, transpiled C11/C23,
//! decoded WAT, or RP2040 UF2 + ARMv6-M Thumb-1 disassembly) to stdout with
//! zero external tools required.

use std::fmt::Write;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectTarget {
    Vm,
    C,
    Native,
    Wasm32,
    Rp2040,
}

impl InspectTarget {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "vm" => Some(Self::Vm),
            "c" => Some(Self::C),
            "native" | "host" => Some(Self::Native),
            "wasm" | "wasm32" => Some(Self::Wasm32),
            "rp2040" | "pico" => Some(Self::Rp2040),
            _ => None,
        }
    }
}

pub fn run_inspect(args: &[String]) -> bool {
    let mut target = InspectTarget::C;
    let mut from_stdin = false;
    let mut virtual_path: Option<String> = None;
    let mut input: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--target" {
            let Some(val) = args.get(i + 1) else {
                eprintln!("Missing value after --target");
                return false;
            };
            let Some(parsed) = InspectTarget::parse(val) else {
                eprintln!("Unknown inspect target '{val}'. Use: vm, c, native, wasm32, rp2040");
                return false;
            };
            target = parsed;
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--target=") {
            let Some(parsed) = InspectTarget::parse(val) else {
                eprintln!("Unknown inspect target '{val}'. Use: vm, c, native, wasm32, rp2040");
                return false;
            };
            target = parsed;
            i += 1;
        } else if arg == "--stdin" {
            from_stdin = true;
            if let Some(next) = args.get(i + 1) {
                if !next.starts_with('-') {
                    virtual_path = Some(next.clone());
                    i += 2;
                    continue;
                }
            }
            i += 1;
        } else if arg == "-" {
            from_stdin = true;
            i += 1;
        } else if arg.starts_with('-') {
            eprintln!("Unknown flag '{arg}'. Usage: blaze inspect [--target <vm|c|native|wasm32|rp2040>] [--stdin [path]] <file.bl>");
            return false;
        } else if input.is_none() {
            input = Some(arg.clone());
            i += 1;
        } else {
            eprintln!("Unexpected argument '{arg}'");
            return false;
        }
    }

    let (source_text, resolved_path) = if from_stdin {
        let mut buf = String::new();
        if let Err(e) = std::io::stdin().read_to_string(&mut buf) {
            eprintln!("Failed to read stdin: {e}");
            return false;
        }
        let vpath = virtual_path.or(input).map(PathBuf::from);
        (buf, vpath)
    } else {
        let Some(ref raw_input) = input else {
            eprintln!("Usage: blaze inspect [--target <vm|c|native|wasm32|rp2040>] <file.bl>");
            return false;
        };
        let path = match crate::targets::resolve_blaze_file(raw_input) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{e}");
                return false;
            }
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => (text, Some(path)),
            Err(e) => {
                eprintln!("Failed to read {}: {e}", path.display());
                return false;
            }
        }
    };

    match inspect_source(&source_text, resolved_path.as_deref(), target) {
        Ok(output) => {
            print!("{output}");
            true
        }
        Err(err) => {
            eprintln!("{err}");
            false
        }
    }
}

pub fn inspect_source(
    source_text: &str,
    source_path: Option<&Path>,
    target: InspectTarget,
) -> Result<String, String> {
    let name = source_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<stdin>".to_string());
    let ast = crate::parse_program(source_text, &name)
        .ok_or_else(|| format!("Parse failed for {name}"))?;

    match target {
        InspectTarget::Vm => inspect_vm(source_text, ast),
        InspectTarget::C | InspectTarget::Native => inspect_c(source_text, source_path, &name, ast, target),
        InspectTarget::Wasm32 => inspect_wasm(source_text, source_path, &name, ast),
        InspectTarget::Rp2040 => inspect_rp2040(source_text, source_path, ast),
    }
}

fn inspect_vm(source_text: &str, ast: crate::ast::Program) -> Result<String, String> {
    let compiled = crate::compiler::compile_to_bytecode(ast, 0);
    let mut out = String::new();
    let strict = source_text.lines().any(|l| l.trim() == "# @strict");
    let _ = writeln!(
        out,
        ";; blaze inspect vm (strict={}, functions={}, main_ops={})",
        strict,
        compiled.functions.len(),
        compiled.instructions.len()
    );

    let mut fn_entries: Vec<(&String, &usize)> = compiled.functions.iter().collect();
    fn_entries.sort_by_key(|(_, addr)| **addr);

    let main_end = fn_entries
        .first()
        .map(|(_, addr)| **addr)
        .unwrap_or(compiled.instructions.len());
    let _ = writeln!(out, "\n<main>:");
    for (idx, instr) in compiled.instructions[..main_end].iter().enumerate() {
        let _ = writeln!(out, "  {idx:04}: {instr:?}");
    }

    for (w, (fname, start)) in fn_entries.iter().enumerate() {
        let end = fn_entries
            .get(w + 1)
            .map(|(_, a)| **a)
            .unwrap_or(compiled.instructions.len());
        let params = compiled
            .function_params
            .get(*fname)
            .map(|s| s.params.len())
            .unwrap_or(0);
        let _ = writeln!(out, "\ndef {fname} (params={params}, addr={start}):");
        for (rel, instr) in compiled.instructions[**start..end].iter().enumerate() {
            let addr = **start + rel;
            let _ = writeln!(out, "  {addr:04}: {instr:?}");
        }
    }
    Ok(out)
}

fn inspect_c(
    source_text: &str,
    source_path: Option<&Path>,
    name: &str,
    ast: crate::ast::Program,
    target: InspectTarget,
) -> Result<String, String> {
    let freestanding = source_text.lines().any(|l| l.trim() == "# @freestanding");
    let linked = if let Some(path) = source_path {
        if freestanding {
            crate::codegen::link_freestanding_imports(path, ast)?
        } else {
            crate::codegen::link_hosted_imports(path, ast)?
        }
    } else {
        ast
    };

    let mode = if freestanding {
        crate::codegen::CodegenMode::Freestanding
    } else {
        crate::codegen::CodegenMode::Hosted
    };
    let unsupported = crate::codegen::unsupported_constructs_for_mode(&linked, mode);
    if !unsupported.is_empty() {
        crate::report_unsupported(source_text, name, &unsupported);
        return Err(format!("Unsupported constructs for C/native codegen ({} item(s))", unsupported.len()));
    }

    let is_strict = source_text.lines().any(|l| l.trim() == "# @strict");
    let mut transpiler = crate::codegen::Codegen::with_mode(mode);
    transpiler.set_strict(is_strict);
    let c_code = transpiler.transpile_program(&linked);

    let raw_count = c_code.matches("raw_").count();
    let release_count = c_code.matches("blaze_release(").count() + c_code.matches("blaze_tmp_drain(").count();
    let label = if target == InspectTarget::Native { "native" } else { "c" };
    Ok(format!(
        "// blaze inspect {label} (strict={is_strict}, freestanding={freestanding}, raw_refs={raw_count}, arc_releases={release_count})\n{c_code}"
    ))
}

fn inspect_wasm(
    source_text: &str,
    source_path: Option<&Path>,
    _name: &str,
    ast: crate::ast::Program,
) -> Result<String, String> {
    let linked = if let Some(path) = source_path {
        crate::codegen::link_freestanding_imports(path, ast)?
    } else {
        ast
    };

    if crate::wasm::program_requires_clang(&linked) {
        let mut transpiler = crate::codegen::Codegen::with_mode(crate::codegen::CodegenMode::Freestanding);
        transpiler.set_strict(source_text.lines().any(|l| l.trim() == "# @strict"));
        let c_code = transpiler.transpile_program(&linked);
        return Ok(format!(
            "// blaze inspect wasm32 (uses clang C fallback — showing freestanding C11 output)\n{c_code}"
        ));
    }

    if let Err(errors) =
        crate::typechecker::check_program_with_mode(&linked, crate::typechecker::CheckMode::Strict)
    {
        let msgs: Vec<String> = errors
            .into_iter()
            .map(|e| format!("wasm32 type check error: {}", e.message))
            .collect();
        return Err(msgs.join("\n"));
    }

    let artifact = crate::wasm::compile_program_to_wasm(&linked)?;
    let wat = crate::inspect_wasm::disassemble_wasm(&artifact.bytes)?;
    let export_names: Vec<&str> = artifact.exports.iter().map(|e| e.name.as_str()).collect();
    Ok(format!(
        ";; blaze inspect wasm32 ({} bytes, {} exports: [{}], web_imports={})\n{}",
        artifact.bytes.len(),
        artifact.exports.len(),
        export_names.join(", "),
        artifact.web_imports.len(),
        wat
    ))
}

fn inspect_rp2040(
    source_text: &str,
    source_path: Option<&Path>,
    ast: crate::ast::Program,
) -> Result<String, String> {
    let linked = if let Some(path) = source_path {
        crate::codegen::link_freestanding_imports(path, ast)?
    } else {
        ast
    };

    if !crate::rp2040::program_uses_c_interop(&linked) {
        if let Ok(uf2) = crate::rp2040::compile_program_to_uf2(&linked) {
            return Ok(disassemble_rp2040_uf2(&uf2));
        }
    }

    let mut transpiler = crate::codegen::Codegen::with_mode(crate::codegen::CodegenMode::Freestanding);
    transpiler.set_strict(source_text.lines().any(|l| l.trim() == "# @strict"));
    let c_code = transpiler.transpile_program(&linked);
    Ok(format!(
        "// blaze inspect rp2040 (freestanding C fallback)\n{c_code}"
    ))
}

fn disassemble_rp2040_uf2(uf2: &[u8]) -> String {
    let num_blocks = uf2.len() / 512;
    let mut image = Vec::with_capacity(num_blocks * 256);
    for blk in uf2.as_chunks::<512>().0 {
        let payload_len = u32::from_le_bytes(blk[16..20].try_into().unwrap()) as usize;
        let len = payload_len.min(476);
        image.extend_from_slice(&blk[32..32 + len]);
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        ";; blaze inspect rp2040: UF2 {} bytes ({} blocks x 512B), flash image {} bytes, XIP base 0x10000000",
        uf2.len(),
        num_blocks,
        image.len()
    );
    if image.len() >= 256 {
        let crc = u32::from_le_bytes(image[252..256].try_into().unwrap());
        let valid = crc == crate::rp2040::rp2040_crc32(&image[..252]);
        let _ = writeln!(out, ";; boot2 (0x10000000..0x10000100): 256 bytes, CRC32=0x{crc:08x} (valid={valid})");
    }
    if image.len() >= 272 {
        let sp = u32::from_le_bytes(image[256..260].try_into().unwrap());
        let reset = u32::from_le_bytes(image[260..264].try_into().unwrap());
        let _ = writeln!(out, "\n.vectors @ 0x10000100:");
        let _ = writeln!(out, "  initial_sp : 0x{sp:08x}");
        let _ = writeln!(out, "  reset_pc   : 0x{reset:08x}");
    }

    // Disassemble Thumb-1 instructions starting right after vector table (offset >= 0x100 + 192 = 0x1c0 if present, or scan from reset vector).
    let reset_offset = if image.len() >= 264 {
        let reset = u32::from_le_bytes(image[260..264].try_into().unwrap()) & !1;
        reset.saturating_sub(0x1000_0000) as usize
    } else {
        0x140
    };
    let start = reset_offset.min(image.len());
    let _ = writeln!(out, "\n.text (ARMv6-M Thumb-1 from 0x{:08x}):", 0x1000_0000 + start);
    let mut off = start;
    while off + 2 <= image.len() {
        let hw = u16::from_le_bytes([image[off], image[off + 1]]);
        let addr = 0x1000_0000 + off as u32;
        if (hw & 0xf800) == 0xf000 && off + 4 <= image.len() {
            let hw2 = u16::from_le_bytes([image[off + 2], image[off + 3]]);
            let s = ((hw >> 10) & 1) as i32;
            let imm10 = (hw & 0x03ff) as i32;
            let j1 = ((hw2 >> 13) & 1) as i32;
            let j2 = ((hw2 >> 11) & 1) as i32;
            let i1 = (!(j1 ^ s)) & 1;
            let i2 = (!(j2 ^ s)) & 1;
            let imm11 = (hw2 & 0x07ff) as i32;
            let mut offset = (s << 24) | (i1 << 23) | (i2 << 22) | (imm10 << 12) | (imm11 << 1);
            if s != 0 {
                offset |= !((1 << 25) - 1);
            }
            let target = addr.wrapping_add(4).wrapping_add(offset as u32);
            let _ = writeln!(out, "  0x{addr:08x}: {hw:04x} {hw2:04x}  bl 0x{target:08x}");
            off += 4;
            continue;
        }
        let text = decode_thumb16(hw, addr);
        let _ = writeln!(out, "  0x{addr:08x}: {hw:04x}       {text}");
        off += 2;
    }
    out
}

fn decode_thumb16(hw: u16, addr: u32) -> String {
    let rd = hw & 7;
    let rm = (hw >> 3) & 7;
    if hw == 0xbf00 {
        return "nop".to_string();
    }
    if hw == 0xbf30 {
        return "wfi".to_string();
    }
    if hw == 0xb672 {
        return "cpsid i".to_string();
    }
    if hw == 0xb662 {
        return "cpsie i".to_string();
    }
    if (hw & 0xff87) == 0x4700 {
        return format!("bx r{}", (hw >> 3) & 0xf);
    }
    if (hw & 0xff00) == 0xb500 || (hw & 0xff00) == 0xb400 {
        let lr = if (hw & 0x0100) != 0 { ", lr" } else { "" };
        return format!("push {{mask=0x{:02x}{lr}}}", hw & 0xff);
    }
    if (hw & 0xff00) == 0xbd00 || (hw & 0xff00) == 0xbc00 {
        let pc = if (hw & 0x0100) != 0 { ", pc" } else { "" };
        return format!("pop {{mask=0x{:02x}{pc}}}", hw & 0xff);
    }
    match hw >> 11 {
        0b00000 => format!("lsls r{rd}, r{rm}, #{}", (hw >> 6) & 0x1f),
        0b00001 => format!("lsrs r{rd}, r{rm}, #{}", (hw >> 6) & 0x1f),
        0b00010 => format!("asrs r{rd}, r{rm}, #{}", (hw >> 6) & 0x1f),
        0b00011 => {
            let rn = (hw >> 6) & 7;
            let is_sub = (hw & 0x0200) != 0;
            let is_imm = (hw & 0x0400) != 0;
            let op = if is_sub { "subs" } else { "adds" };
            if is_imm {
                format!("{op} r{rd}, r{rm}, #{rn}")
            } else {
                format!("{op} r{rd}, r{rm}, r{rn}")
            }
        }
        0b00100 => format!("movs r{}, #0x{:02x}", (hw >> 8) & 7, hw & 0xff),
        0b00101 => format!("cmp r{}, #0x{:02x}", (hw >> 8) & 7, hw & 0xff),
        0b00110 => format!("adds r{}, #0x{:02x}", (hw >> 8) & 7, hw & 0xff),
        0b00111 => format!("subs r{}, #0x{:02x}", (hw >> 8) & 7, hw & 0xff),
        0b01001 => {
            let rt = (hw >> 8) & 7;
            let imm = (hw & 0xff) as u32 * 4;
            let target = ((addr + 4) & !3) + imm;
            format!("ldr r{rt}, [pc, #{imm}] ; @0x{target:08x}")
        }
        0b01100 => format!("str r{rd}, [r{rm}, #{}]", ((hw >> 6) & 0x1f) * 4),
        0b01101 => format!("ldr r{rd}, [r{rm}, #{}]", ((hw >> 6) & 0x1f) * 4),
        0b01110 => format!("strb r{rd}, [r{rm}, #{}]", (hw >> 6) & 0x1f),
        0b01111 => format!("ldrb r{rd}, [r{rm}, #{}]", (hw >> 6) & 0x1f),
        0b11100 => {
            let mut off = ((hw & 0x07ff) as i32) << 1;
            if (off & 0x0800) != 0 {
                off |= !0x0fff;
            }
            let target = addr.wrapping_add(4).wrapping_add(off as u32);
            format!("b 0x{target:08x}")
        }
        0b11010 | 0b11011 => {
            let cond = (hw >> 8) & 0xf;
            let mut off = ((hw & 0xff) as i8 as i32) << 1;
            let _ = &mut off;
            let target = addr.wrapping_add(4).wrapping_add(off as u32);
            format!("b.{cond:x} 0x{target:08x}")
        }
        _ => format!(".hword 0x{hw:04x}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspects_c_and_wasm32() {
        let c_src = "# @strict\ndef sq(x: i64) -> i64 {\n    return x * x\n}\n";
        let c_out = inspect_source(c_src, None, InspectTarget::Native).unwrap();
        assert!(c_out.contains("strict=true"));
        assert!(c_out.contains("raw_sq") || c_out.contains("sq("));

        let wasm_src = "# @strict\n@wasm_export\ndef sq(x: i32) -> i32 {\n    return x * x\n}\n";
        let wasm_out = inspect_source(wasm_src, None, InspectTarget::Wasm32).unwrap();
        assert!(wasm_out.contains("wasm32"));
        // An i32 multiply is done in i64 and range-checked, so it can raise
        // on overflow instead of wrapping.
        assert!(wasm_out.contains("i64.mul"));
    }

    #[test]
    fn inspects_vm_and_rp2040() {
        let vm_src = "def f(x) { return x + 1 }\nprint(f(2))\n";
        let vm_out = inspect_source(vm_src, None, InspectTarget::Vm).unwrap();
        assert!(vm_out.contains("<main>:"));
        assert!(vm_out.contains("def f"));

        let pico_src = "# @freestanding\ndef main() -> i32 {\n    return 0\n}\n";
        let pico_out = inspect_source(pico_src, None, InspectTarget::Rp2040).unwrap();
        assert!(pico_out.contains("rp2040") || pico_out.contains("Freestanding") || pico_out.contains("boot2"));
    }
}
