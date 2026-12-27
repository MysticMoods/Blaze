//! Native RP2040 (ARMv6-M Thumb-1 + Stage-2 Bootloader + UF2) compiler backend.
//!
//! Compiles freestanding Blaze programs directly to a flashable RP2040 `.uf2`
//! firmware image without requiring `arm-none-eabi-gcc` or `PICO_SDK_PATH`.

use std::collections::HashMap;

use crate::ast::{
    BlazeType, Expr, FunctionDef, Operator, Program, Statement, StatementNode,
};

pub const FLASH_BASE: u32 = 0x1000_0000;
pub const SRAM_DATA_BASE: u32 = 0x2000_0000;
pub const INITIAL_MSP: u32 = 0x2004_0000;
pub const BOOT2_BASE: u32 = 0x2004_1F00;
pub const RP2040_UF2_FAMILY_ID: u32 = 0xE48B_FF56;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
enum Cond {
    Eq = 0x0,
    Ne = 0x1,
    Hs = 0x2,
    Lo = 0x3,
    Hi = 0x8,
    Ls = 0x9,
    Ge = 0xA,
    Lt = 0xB,
    Gt = 0xC,
    Le = 0xD,
}

impl Cond {
    fn invert(self) -> Self {
        match self {
            Cond::Eq => Cond::Ne,
            Cond::Ne => Cond::Eq,
            Cond::Hs => Cond::Lo,
            Cond::Lo => Cond::Hs,
            Cond::Hi => Cond::Ls,
            Cond::Ls => Cond::Hi,
            Cond::Ge => Cond::Lt,
            Cond::Lt => Cond::Ge,
            Cond::Gt => Cond::Le,
            Cond::Le => Cond::Gt,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LabelId(usize);

enum FixupKind {
    Branch11 { pos: usize, target: LabelId },
    Bl { pos: usize, target: LabelId },
}

/// Minimal ARMv6-M Thumb-1 assembler with automatic literal-pool placement.
struct ThumbAsm {
    code: Vec<u8>,
    labels: Vec<Option<usize>>,
    fixups: Vec<FixupKind>,
    pending_lits: Vec<(usize, u8, u32)>,
}

impl ThumbAsm {
    fn new() -> Self {
        Self {
            code: Vec::new(),
            labels: Vec::new(),
            fixups: Vec::new(),
            pending_lits: Vec::new(),
        }
    }

    fn new_label(&mut self) -> LabelId {
        let id = self.labels.len();
        self.labels.push(None);
        LabelId(id)
    }

    fn bind(&mut self, label: LabelId) {
        self.labels[label.0] = Some(self.code.len());
    }

    fn emit_u16(&mut self, hw: u16) {
        self.code.extend_from_slice(&hw.to_le_bytes());
    }

    fn emit_u32(&mut self, w: u32) {
        self.code.extend_from_slice(&w.to_le_bytes());
    }

    fn align4(&mut self) {
        if !self.code.len().is_multiple_of(4) {
            self.emit_u16(0x46C0); // NOP (mov r8, r8)
        }
    }

    // --- Core ARMv6-M Thumb-1 instructions ---

    fn movs_imm8(&mut self, rd: u8, imm8: u8) {
        self.emit_u16(0x2000 | ((rd as u16 & 7) << 8) | imm8 as u16);
    }

    fn mov_lo(&mut self, rd: u8, rm: u8) {
        self.emit_u16(((rm as u16 & 7) << 3) | (rd as u16 & 7));
    }

    fn mov_hi(&mut self, rd: u8, rm: u8) {
        let d_bit = ((rd as u16) & 8) >> 3;
        self.emit_u16(0x4600 | (d_bit << 7) | (((rm as u16) & 15) << 3) | ((rd as u16) & 7));
    }

    fn adds_reg(&mut self, rd: u8, rn: u8, rm: u8) {
        self.emit_u16(0x1800 | ((rm as u16 & 7) << 6) | ((rn as u16 & 7) << 3) | (rd as u16 & 7));
    }

    fn subs_reg(&mut self, rd: u8, rn: u8, rm: u8) {
        self.emit_u16(0x1A00 | ((rm as u16 & 7) << 6) | ((rn as u16 & 7) << 3) | (rd as u16 & 7));
    }

    fn ands(&mut self, rdn: u8, rm: u8) {
        self.emit_u16(0x4000 | ((rm as u16 & 7) << 3) | (rdn as u16 & 7));
    }

    fn eors(&mut self, rdn: u8, rm: u8) {
        self.emit_u16(0x4040 | ((rm as u16 & 7) << 3) | (rdn as u16 & 7));
    }

    fn orrs(&mut self, rdn: u8, rm: u8) {
        self.emit_u16(0x4300 | ((rm as u16 & 7) << 3) | (rdn as u16 & 7));
    }

    fn muls(&mut self, rdn: u8, rm: u8) {
        self.emit_u16(0x4340 | ((rm as u16 & 7) << 3) | (rdn as u16 & 7));
    }

    fn lsls_reg(&mut self, rdn: u8, rs: u8) {
        self.emit_u16(0x4080 | ((rs as u16 & 7) << 3) | (rdn as u16 & 7));
    }

    fn lsrs_reg(&mut self, rdn: u8, rs: u8) {
        self.emit_u16(0x40C0 | ((rs as u16 & 7) << 3) | (rdn as u16 & 7));
    }

    fn asrs_reg(&mut self, rdn: u8, rs: u8) {
        self.emit_u16(0x4100 | ((rs as u16 & 7) << 3) | (rdn as u16 & 7));
    }

    fn lsls_imm(&mut self, rd: u8, rm: u8, imm5: u8) {
        self.emit_u16(((imm5 as u16 & 31) << 6) | ((rm as u16 & 7) << 3) | (rd as u16 & 7));
    }

    fn lsrs_imm(&mut self, rd: u8, rm: u8, imm5: u8) {
        self.emit_u16(0x0800 | ((imm5 as u16 & 31) << 6) | ((rm as u16 & 7) << 3) | (rd as u16 & 7));
    }

    fn asrs_imm(&mut self, rd: u8, rm: u8, imm5: u8) {
        self.emit_u16(0x1000 | ((imm5 as u16 & 31) << 6) | ((rm as u16 & 7) << 3) | (rd as u16 & 7));
    }

    fn rsbs_zero(&mut self, rd: u8, rn: u8) {
        self.emit_u16(0x4240 | ((rn as u16 & 7) << 3) | (rd as u16 & 7));
    }

    fn mvns(&mut self, rd: u8, rm: u8) {
        self.emit_u16(0x43C0 | ((rm as u16 & 7) << 3) | (rd as u16 & 7));
    }

    fn cmp_imm8(&mut self, rn: u8, imm8: u8) {
        self.emit_u16(0x2800 | ((rn as u16 & 7) << 8) | imm8 as u16);
    }

    fn cmp_reg(&mut self, rn: u8, rm: u8) {
        self.emit_u16(0x4280 | ((rm as u16 & 7) << 3) | (rn as u16 & 7));
    }

    fn push(&mut self, reg_mask: u8, push_lr: bool) {
        let lr = if push_lr { 1u16 << 8 } else { 0 };
        self.emit_u16(0xB400 | lr | reg_mask as u16);
    }

    fn pop(&mut self, reg_mask: u8, pop_pc: bool) {
        let pc = if pop_pc { 1u16 << 8 } else { 0 };
        self.emit_u16(0xBC00 | pc | reg_mask as u16);
    }

    fn sub_sp_words(&mut self, words: u8) {
        if words > 0 {
            debug_assert!(words <= 127);
            self.emit_u16(0xB080 | (words as u16 & 0x7F));
        }
    }

    fn ldr_imm(&mut self, rt: u8, rn: u8, byte_offset: u8) {
        debug_assert!(byte_offset.is_multiple_of(4) && byte_offset / 4 < 32);
        let imm5 = (byte_offset / 4) as u16;
        self.emit_u16(0x6800 | (imm5 << 6) | ((rn as u16 & 7) << 3) | (rt as u16 & 7));
    }

    fn str_imm(&mut self, rt: u8, rn: u8, byte_offset: u8) {
        debug_assert!(byte_offset.is_multiple_of(4) && byte_offset / 4 < 32);
        let imm5 = (byte_offset / 4) as u16;
        self.emit_u16(0x6000 | (imm5 << 6) | ((rn as u16 & 7) << 3) | (rt as u16 & 7));
    }

    fn ldrh_imm(&mut self, rt: u8, rn: u8, byte_offset: u8) {
        debug_assert!(byte_offset.is_multiple_of(2) && byte_offset / 2 < 32);
        let imm5 = (byte_offset / 2) as u16;
        self.emit_u16(0x8800 | (imm5 << 6) | ((rn as u16 & 7) << 3) | (rt as u16 & 7));
    }

    fn strh_imm(&mut self, rt: u8, rn: u8, byte_offset: u8) {
        debug_assert!(byte_offset.is_multiple_of(2) && byte_offset / 2 < 32);
        let imm5 = (byte_offset / 2) as u16;
        self.emit_u16(0x8000 | (imm5 << 6) | ((rn as u16 & 7) << 3) | (rt as u16 & 7));
    }

    fn ldrb_imm(&mut self, rt: u8, rn: u8, byte_offset: u8) {
        debug_assert!(byte_offset < 32);
        self.emit_u16(0x7800 | ((byte_offset as u16) << 6) | ((rn as u16 & 7) << 3) | (rt as u16 & 7));
    }

    fn strb_imm(&mut self, rt: u8, rn: u8, byte_offset: u8) {
        debug_assert!(byte_offset < 32);
        self.emit_u16(0x7000 | ((byte_offset as u16) << 6) | ((rn as u16 & 7) << 3) | (rt as u16 & 7));
    }

    fn ldr_lit(&mut self, rd: u8, value: u32) {
        let pos = self.code.len();
        self.emit_u16(0x4800 | ((rd as u16 & 7) << 8));
        self.pending_lits.push((pos, rd, value));
    }

    fn load_u32(&mut self, rd: u8, value: u32) {
        if value <= 255 {
            self.movs_imm8(rd, value as u8);
        } else {
            self.ldr_lit(rd, value);
        }
    }

    fn b(&mut self, target: LabelId) {
        let pos = self.code.len();
        self.emit_u16(0xE000);
        self.fixups.push(FixupKind::Branch11 { pos, target });
    }

    /// Conditional branch with +/-2KB range (inverted `B<!cond> +0` skipping `B target`).
    fn b_cond(&mut self, cond: Cond, target: LabelId) {
        let skip_hw = 0xD000 | ((cond.invert() as u16) << 8); // imm8 = 0 skips the next B
        self.emit_u16(skip_hw);
        self.b(target);
    }

    fn bl(&mut self, target: LabelId) {
        let pos = self.code.len();
        self.emit_u16(0xF000);
        self.emit_u16(0xF800);
        self.fixups.push(FixupKind::Bl { pos, target });
    }

    /// Flush accumulated literal-pool constants immediately (without jumping over).
    fn flush_pool(&mut self) {
        if self.pending_lits.is_empty() {
            return;
        }
        self.align4();
        let mut seen: HashMap<u32, usize> = HashMap::new();
        for (pos, rd, value) in std::mem::take(&mut self.pending_lits) {
            let pool_pos = *seen.entry(value).or_insert_with(|| {
                let p = self.code.len();
                self.emit_u32(value);
                p
            });
            let pc_aligned = (pos + 4) & !3;
            let offset_words = (pool_pos - pc_aligned) / 4;
            debug_assert!(offset_words <= 255, "literal pool exceeded +1020 byte range");
            let hw = 0x4800 | ((rd as u16 & 7) << 8) | (offset_words as u16 & 0xFF);
            self.code[pos..pos + 2].copy_from_slice(&hw.to_le_bytes());
        }
    }

    /// Between statements, emit a jump-over literal pool if any pending load gets near 700 bytes.
    fn maybe_flush_mid_fn(&mut self) {
        if let Some(&(first_pos, _, _)) = self.pending_lits.first() {
            if self.code.len().saturating_sub(first_pos) >= 680 {
                let after = self.new_label();
                self.b(after);
                self.flush_pool();
                self.bind(after);
            }
        }
    }

    fn finish(mut self) -> Result<Vec<u8>, String> {
        self.flush_pool();
        for fixup in self.fixups {
            match fixup {
                FixupKind::Branch11 { pos, target } => {
                    let target_pos = self.labels[target.0]
                        .ok_or_else(|| "rp2040: unbound branch label".to_string())?;
                    let diff = (target_pos as isize) - ((pos + 4) as isize);
                    let imm11 = diff >> 1;
                    if !(-1024..=1023).contains(&imm11) {
                        return Err(format!("rp2040: branch target out of +/-2KB range ({diff} bytes)"));
                    }
                    let hw = 0xE000 | ((imm11 as u16) & 0x07FF);
                    self.code[pos..pos + 2].copy_from_slice(&hw.to_le_bytes());
                }
                FixupKind::Bl { pos, target } => {
                    let target_pos = self.labels[target.0]
                        .ok_or_else(|| "rp2040: unbound call label".to_string())?;
                    let diff = (target_pos as i32) - ((pos as i32) + 4);
                    let s = ((diff >> 24) & 1) as u16;
                    let i1 = ((diff >> 23) & 1) as u16;
                    let i2 = ((diff >> 22) & 1) as u16;
                    let j1 = i1 ^ s ^ 1;
                    let j2 = i2 ^ s ^ 1;
                    let imm10 = ((diff >> 12) & 0x3FF) as u16;
                    let imm11 = ((diff >> 1) & 0x7FF) as u16;
                    let hw1 = 0xF000 | (s << 10) | imm10;
                    let hw2 = 0xD000 | (j1 << 13) | (j2 << 11) | imm11;
                    self.code[pos..pos + 2].copy_from_slice(&hw1.to_le_bytes());
                    self.code[pos + 2..pos + 4].copy_from_slice(&hw2.to_le_bytes());
                }
            }
        }
        Ok(self.code)
    }
}

/// CRC-32/MPEG-2 over 252 bytes of boot2 (poly `0x04C11DB7`, init `0xFFFFFFFF`, no xorout).
pub fn rp2040_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= (byte as u32) << 24;
        for _ in 0..8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ 0x04C1_1DB7;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Build RP2040 256-byte stage-2 bootloader (`03h` generic QSPI XIP mode + CRC32 trailer).
pub fn build_boot2_03h() -> Result<[u8; 256], String> {
    let mut a = ThumbAsm::new();

    // If LR != 0 (called via bootrom exit_from_boot2), return cleanly to caller.
    a.emit_u16(0x4670); // mov r0, lr
    a.cmp_imm8(0, 0);
    let enter_app = a.new_label();
    a.b_cond(Cond::Eq, enter_app);
    a.emit_u16(0x4770); // bx lr

    a.bind(enter_app);
    // Configure XIP_SSI (0x1800_0000) for continuous 0x03 SPI flash reads.
    a.ldr_lit(3, 0x1800_0000);
    a.movs_imm8(0, 0);
    a.str_imm(0, 3, 0x08); // SSIENR = 0
    a.movs_imm8(0, 4);
    a.str_imm(0, 3, 0x14); // BAUDR = 4
    a.ldr_lit(0, 0x001F_0300); // DFS_32=31, TMOD=EEPROM_READ(3)
    a.str_imm(0, 3, 0x00); // CTRLR0
    a.movs_imm8(0, 0);
    a.str_imm(0, 3, 0x04); // CTRLR1 = 0
    a.ldr_lit(2, 0x1800_00F4); // SSI_SPI_CTRLR0
    a.ldr_lit(0, 0x0300_0218); // XIP_CMD=0x03, INST_L=8bit, ADDR_L=24bit
    a.str_imm(0, 2, 0x00);
    a.movs_imm8(0, 1);
    a.str_imm(0, 3, 0x10); // SER = 1
    a.str_imm(0, 3, 0x08); // SSIENR = 1

    // Point PPB_VTOR at application vector table (0x1000_0100), load SP, jump to Reset_Handler.
    a.ldr_lit(0, FLASH_BASE + 0x100);
    a.ldr_lit(1, 0xE000_ED08);
    a.str_imm(0, 1, 0x00);
    a.ldr_imm(2, 0, 0x00);
    a.emit_u16(0xF382); // msr msp, r2
    a.emit_u16(0x8808);
    a.ldr_imm(2, 0, 0x04);
    a.emit_u16(0x4710); // bx r2

    let code = a.finish()?;
    if code.len() > 252 {
        return Err(format!("rp2040 boot2 overflow: {} > 252 bytes", code.len()));
    }
    let mut block = [0u8; 256];
    block[..code.len()].copy_from_slice(&code);
    let crc = rp2040_crc32(&block[..252]);
    block[252..256].copy_from_slice(&crc.to_le_bytes());
    Ok(block)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScalarType {
    U32,
    I32,
    U16,
    I16,
    U8,
    I8,
    Bool,
    Ptr { width: u8, signed: bool },
}

impl ScalarType {
    fn from_blaze(ty: &BlazeType) -> Result<Self, String> {
        match ty {
            BlazeType::U32 | BlazeType::Usize | BlazeType::Nil => Ok(ScalarType::U32),
            BlazeType::I32 | BlazeType::Isize => Ok(ScalarType::I32),
            // These were cut to 32 bits, a silent wrong answer past 2**31.
            // Refused until rp2040 has 64-bit (and checked) arithmetic.
            BlazeType::Int | BlazeType::I64 | BlazeType::U64 => Err(format!(
                "`{}` is not supported on rp2040 yet (it would be cut to 32 bits); use i32 or u32",
                ty.render()
            )),
            BlazeType::U16 => Ok(ScalarType::U16),
            BlazeType::I16 => Ok(ScalarType::I16),
            BlazeType::U8 => Ok(ScalarType::U8),
            BlazeType::I8 => Ok(ScalarType::I8),
            BlazeType::Bool => Ok(ScalarType::Bool),
            BlazeType::Ptr { inner, .. }
            | BlazeType::Array(inner, _)
            | BlazeType::Slice(inner) => {
                let inner_s = Self::from_blaze(inner)?;
                Ok(ScalarType::Ptr {
                    width: inner_s.byte_width(),
                    signed: inner_s.is_signed(),
                })
            }
            BlazeType::Custom(_) => Ok(ScalarType::Ptr {
                width: 4,
                signed: false,
            }),
            other => Err(format!(
                "rp2040 native compiler does not yet support type {:?}",
                other
            )),
        }
    }

    fn byte_width(self) -> u8 {
        match self {
            ScalarType::U8 | ScalarType::I8 | ScalarType::Bool => 1,
            ScalarType::U16 | ScalarType::I16 => 2,
            ScalarType::U32 | ScalarType::I32 | ScalarType::Ptr { .. } => 4,
        }
    }

    fn is_signed(self) -> bool {
        matches!(self, ScalarType::I8 | ScalarType::I16 | ScalarType::I32)
    }
}

#[derive(Clone, Copy)]
enum GlobalValue {
    Const(u32, ScalarType),
    Static { addr: u32, ty: ScalarType },
}

struct FnContext {
    locals: HashMap<String, (u8, ScalarType)>,
    local_structs: HashMap<String, String>,
    local_arrays: HashMap<String, (u8, u8, u32)>,
    next_slot: u8,
    next_temp: u8,
    epilogue: LabelId,
    loops: Vec<(LabelId, LabelId)>, // (continue_target, break_target)
}

impl FnContext {
    fn alloc_local(&mut self, name: &str, ty: ScalarType) -> Result<u8, String> {
        if let Some(&(slot, _)) = self.locals.get(name) {
            return Ok(slot);
        }
        if self.next_slot >= 31 {
            return Err(format!(
                "rp2040 function exceeded 31 local slots (adding '{name}')"
            ));
        }
        let slot = self.next_slot;
        self.next_slot += 1;
        self.locals.insert(name.to_string(), (slot, ty));
        Ok(slot)
    }

    fn alloc_words(&mut self, words: u8) -> Result<u8, String> {
        let words = words.max(1);
        if self.next_slot.saturating_add(words) > 31 {
            return Err("rp2040 function exceeded 31 local stack words".to_string());
        }
        let base = self.next_slot;
        self.next_slot += words;
        Ok(base)
    }

    fn alloc_end_temp(&mut self) -> Result<u8, String> {
        let name = format!("__end_{}", self.next_temp);
        self.next_temp += 1;
        self.alloc_local(&name, ScalarType::I32)
    }
}

struct StructInfo {
    size: u32,
    fields: HashMap<String, (u32, ScalarType)>,
    ordered: Vec<(String, u32, ScalarType)>,
}

struct Compiler<'a> {
    asm: ThumbAsm,
    globals: HashMap<String, GlobalValue>,
    global_array_lens: HashMap<String, u32>,
    global_structs: HashMap<String, String>,
    structs: HashMap<String, StructInfo>,
    enums: HashMap<String, HashMap<String, i32>>,
    fn_labels: HashMap<String, LabelId>,
    fn_sigs: HashMap<String, (Vec<ScalarType>, ScalarType)>,
    _program: &'a Program,
}

pub(crate) fn program_uses_c_interop(program: &Program) -> bool {
    if !program.externs.is_empty() {
        return true;
    }
    program.statements.iter().any(|s| match &s.node {
        StatementNode::ExprStatement(Expr::Call { callee, .. }) => {
            matches!(callee.as_ref(), Expr::Variable(n) if n == "c_import")
        }
        _ => false,
    })
}

impl<'a> Compiler<'a> {
    fn compile(program: &'a Program) -> Result<Vec<u8>, String> {
        if program_uses_c_interop(program) {
            return Err(
                "program uses `c_import`/`extern def`, which requires PICO_SDK_PATH or arm-none-eabi-gcc"
                    .to_string(),
            );
        }

        let mut asm = ThumbAsm::new();
        // Reserve 48 Cortex-M0+ / RP2040 vector entries (48 * 4 = 192 bytes) at 0x1000_0100.
        for _ in 0..48 {
            asm.emit_u32(0);
        }

        let mut globals = HashMap::new();
        let mut global_array_lens = HashMap::new();
        let mut global_structs = HashMap::new();
        let mut static_inits = Vec::new();
        let mut next_sram = SRAM_DATA_BASE;

        let mut structs = HashMap::new();
        for s in &program.structs {
            let mut off = 0u32;
            let mut fields = HashMap::new();
            let mut ordered = Vec::new();
            for (fname, fty) in &s.fields {
                let sty = ScalarType::from_blaze(fty)?;
                let sz = sty.byte_width() as u32;
                let align = if s.is_packed { 1 } else { sz };
                off = (off + align - 1) & !(align - 1);
                fields.insert(fname.clone(), (off, sty));
                ordered.push((fname.clone(), off, sty));
                off += sz;
            }
            let total_align = s.align.map(|a| a as u32).unwrap_or(if s.is_packed { 1 } else { 4 }).max(1);
            let size = ((off + total_align - 1) & !(total_align - 1)).max(1);
            structs.insert(s.name.clone(), StructInfo { size, fields, ordered });
        }

        let mut enums = HashMap::new();
        for e in &program.enums {
            let mut map = HashMap::new();
            for (idx, (vname, _)) in e.variants.iter().enumerate() {
                map.insert(vname.clone(), idx as i32);
            }
            enums.insert(e.name.clone(), map);
        }

        for g in &program.globals {
            if let BlazeType::Array(inner, len) = &g.ty {
                let inner_s = ScalarType::from_blaze(inner)?;
                let esz = inner_s.byte_width() as usize;
                let total_bytes = ((*len * esz + 3) & !3).max(4);
                let addr = next_sram;
                next_sram += total_bytes as u32;
                let ptr_ty = ScalarType::Ptr {
                    width: inner_s.byte_width(),
                    signed: inner_s.is_signed(),
                };
                globals.insert(g.name.clone(), GlobalValue::Const(addr, ptr_ty));
                global_array_lens.insert(g.name.clone(), *len as u32);
                let mut buf = vec![0u8; total_bytes];
                if let Expr::List(items) = &g.value {
                    for (j, item) in items.iter().enumerate() {
                        if let Ok(v) = eval_const_expr(item, &globals) {
                            let vb = v.to_le_bytes();
                            let pos = j * esz;
                            if pos + esz <= buf.len() {
                                buf[pos..pos + esz].copy_from_slice(&vb[..esz]);
                            }
                        }
                    }
                }
                for (w_idx, &chunk) in buf.as_chunks::<4>().0.iter().enumerate() {
                    let word = u32::from_le_bytes(chunk);
                    static_inits.push((addr + (w_idx as u32) * 4, word));
                }
                continue;
            }
            if let BlazeType::Custom(sname) = &g.ty {
                global_structs.insert(g.name.clone(), sname.clone());
            }
            let val = eval_const_expr(&g.value, &globals)?;
            let sty = ScalarType::from_blaze(&g.ty)?;
            if g.is_const || !g.is_mut {
                globals.insert(g.name.clone(), GlobalValue::Const(val, sty));
            } else {
                let addr = next_sram;
                next_sram += 4;
                globals.insert(
                    g.name.clone(),
                    GlobalValue::Static { addr, ty: sty },
                );
                static_inits.push((addr, val));
            }
        }

        let mut fn_labels = HashMap::new();
        let mut fn_sigs = HashMap::new();
        for f in &program.functions {
            if f.is_async {
                return Err(format!("rp2040 cannot compile async '{}'", f.name));
            }
            if f.params.len() > 4 {
                return Err(format!(
                    "rp2040 function '{}' has {} params (max 4 supported cleanly)",
                    f.name,
                    f.params.len()
                ));
            }
            let lbl = asm.new_label();
            fn_labels.insert(f.name.clone(), lbl);
            let mut p_tys = Vec::with_capacity(f.params.len());
            for p in &f.params {
                p_tys.push(ScalarType::from_blaze(&p.ty)?);
            }
            let ret_ty = match &f.return_type {
                Some(t) => ScalarType::from_blaze(t)?,
                None => ScalarType::U32,
            };
            fn_sigs.insert(f.name.clone(), (p_tys, ret_ty));
        }

        let entry_name = if fn_labels.contains_key("main") {
            "main"
        } else if fn_labels.len() == 1 {
            program.functions[0].name.as_str()
        } else {
            return Err("rp2040 firmware requires a `def main() -> i32` entry function".to_string());
        };
        let entry_label = fn_labels[entry_name];

        // Emit Default_Handler and Reset_Handler right after the vector table.
        let default_handler = asm.new_label();
        asm.bind(default_handler);
        asm.b(default_handler);

        let reset_handler = asm.new_label();
        asm.bind(reset_handler);
        for &(sram_addr, init_word) in &static_inits {
            asm.load_u32(0, sram_addr);
            asm.load_u32(1, init_word);
            asm.str_imm(1, 0, 0);
        }
        asm.bl(entry_label);
        let halt = asm.new_label();
        asm.bind(halt);
        asm.b(halt);
        asm.flush_pool();

        let mut compiler = Self {
            asm,
            globals,
            global_array_lens,
            global_structs,
            structs,
            enums,
            fn_labels,
            fn_sigs,
            _program: program,
        };

        for f in &program.functions {
            compiler.compile_function(f)?;
        }

        let reset_off = compiler.asm.labels[reset_handler.0]
            .ok_or_else(|| "missing Reset_Handler".to_string())?;
        let def_off = compiler.asm.labels[default_handler.0]
            .ok_or_else(|| "missing Default_Handler".to_string())?;

        let mut app_bin = compiler.asm.finish()?;

        // Patch vector table at offset 0..192 (flash address 0x1000_0100).
        let reset_vec = (FLASH_BASE + 0x100 + reset_off as u32) | 1;
        let def_vec = (FLASH_BASE + 0x100 + def_off as u32) | 1;
        app_bin[0..4].copy_from_slice(&INITIAL_MSP.to_le_bytes());
        app_bin[4..8].copy_from_slice(&reset_vec.to_le_bytes());
        for vec_idx in 2..48 {
            let off = vec_idx * 4;
            app_bin[off..off + 4].copy_from_slice(&def_vec.to_le_bytes());
        }

        // Combine 256-byte boot2 + application image into final flash binary, then wrap in UF2.
        let boot2 = build_boot2_03h()?;
        let mut flash_image = Vec::with_capacity(256 + app_bin.len());
        flash_image.extend_from_slice(&boot2);
        flash_image.extend_from_slice(&app_bin);
        Ok(bin_to_uf2(&flash_image, FLASH_BASE, RP2040_UF2_FAMILY_ID))
    }

    fn compile_function(&mut self, func: &FunctionDef) -> Result<(), String> {
        let fn_lbl = self.fn_labels[&func.name];
        self.asm.bind(fn_lbl);

        // Pre-scan variable declarations so we reserve exact frame size in one SUB SP.
        let mut ctx = FnContext {
            locals: HashMap::new(),
            local_structs: HashMap::new(),
            local_arrays: HashMap::new(),
            next_slot: 0,
            next_temp: 0,
            epilogue: self.asm.new_label(),
            loops: Vec::new(),
        };
        for p in &func.params {
            let sty = ScalarType::from_blaze(&p.ty)?;
            ctx.alloc_local(&p.name, sty)?;
            if let BlazeType::Custom(sname) = &p.ty {
                ctx.local_structs.insert(p.name.clone(), sname.clone());
            } else if let BlazeType::Array(inner, len) = &p.ty {
                let inner_s = ScalarType::from_blaze(inner)?;
                let slot = ctx.locals[&p.name].0;
                ctx.local_arrays.insert(p.name.clone(), (slot, inner_s.byte_width(), *len as u32));
            }
        }
        collect_locals(&func.body, &mut ctx, &self.structs)?;
        ctx.next_temp = 0;

        let frame_words = ctx.next_slot.max(1);
        // Save callee-saved r4, frame pointer r7, and link register lr.
        self.asm.push((1 << 4) | (1 << 7), true);
        self.asm.sub_sp_words(frame_words);
        // MOV r7, SP (0x466F)
        self.asm.mov_hi(7, 13);

        // Copy incoming r0..r3 argument registers into parameter frame slots.
        let param_count = func.params.len();
        for (idx, p) in func.params.iter().enumerate() {
            let slot = ctx.locals[&p.name].0;
            self.asm.str_imm(idx as u8, 7, slot * 4);
        }
        // Initialize local array pointer slots (skipping array parameters passed via r0..r3).
        let param_names: std::collections::HashSet<&str> =
            func.params.iter().map(|p| p.name.as_str()).collect();
        let arr_inits: Vec<(u8, u8)> = ctx
            .local_arrays
            .iter()
            .filter(|(n, _)| !param_names.contains(n.as_str()))
            .map(|(n, &(buf_slot, _, _))| (ctx.locals[n].0, buf_slot))
            .collect();
        let _ = param_count;
        for (ptr_slot, buf_slot) in arr_inits {
            self.asm.mov_lo(0, 7);
            let off = (buf_slot as u32) * 4;
            if off > 0 && off <= 255 {
                self.asm.emit_u16(0x3000 | (off as u16));
            } else if off > 255 {
                self.asm.load_u32(1, off);
                self.asm.adds_reg(0, 0, 1);
            }
            self.asm.str_imm(0, 7, ptr_slot * 4);
        }

        // Default return value = 0.
        self.asm.movs_imm8(0, 0);
        for stmt in &func.body {
            self.compile_stmt(stmt, &mut ctx)?;
            self.asm.maybe_flush_mid_fn();
        }

        self.asm.bind(ctx.epilogue);
        // Restore SP = r7 + frame_words*4, then POP {r4, r7, pc} (leaving r0 intact).
        self.asm.mov_hi(13, 7);
        self.asm.emit_u16(0xB000 | (frame_words as u16 & 0x7F)); // ADD SP, #imm7*4
        self.asm.pop((1 << 4) | (1 << 7), true);
        self.asm.flush_pool();
        Ok(())
    }

    fn compile_stmt(&mut self, stmt: &Statement, ctx: &mut FnContext) -> Result<(), String> {
        match &stmt.node {
            StatementNode::Unsafe { body } => {
                for s in body {
                    self.compile_stmt(s, ctx)?;
                }
            }
            StatementNode::ExprStatement(expr) => {
                let _ = self.compile_expr(expr, ctx)?;
            }
            StatementNode::Assignment {
                names,
                types,
                values,
                star,
            } => {
                if star.is_some() || names.len() != 1 || values.len() != 1 {
                    return Err("rp2040 only supports single-variable assignment".to_string());
                }
                if let Some(&(ptr_slot, elem_w, _)) = ctx.local_arrays.get(&names[0]) {
                    if let Expr::List(items) = &values[0] {
                        let base_slot = ctx.locals[&names[0]].0;
                        // backing words live right after ptr_slot if initialized via List literal:
                        // Note: `collect_locals` puts local arrays in backing slots stored in local_arrays.
                        let _ = ptr_slot;
                        for (i, item) in items.iter().enumerate() {
                            self.compile_expr(item, ctx)?;
                            self.asm.mov_lo(1, 0);
                            self.asm.ldr_imm(0, 7, base_slot * 4);
                            let byte_off = (i as u32) * (elem_w as u32);
                            if byte_off > 0 && byte_off <= 255 {
                                self.asm.emit_u16(0x3000 | (byte_off as u16)); // ADDS r0, #imm8
                            } else if byte_off > 255 {
                                self.asm.load_u32(2, byte_off);
                                self.asm.adds_reg(0, 0, 2);
                            }
                            match elem_w {
                                1 => self.asm.strb_imm(1, 0, 0),
                                2 => self.asm.strh_imm(1, 0, 0),
                                _ => self.asm.str_imm(1, 0, 0),
                            }
                        }
                        return Ok(());
                    }
                }
                if let Some(GlobalValue::Static { addr, ty }) = self.globals.get(&names[0]).copied() {
                    self.compile_expr(&values[0], ctx)?;
                    self.emit_truncate(0, ty);
                    self.asm.mov_lo(1, 0);
                    self.asm.load_u32(0, addr);
                    self.asm.str_imm(1, 0, 0);
                    return Ok(());
                }
                let ty = match types.first().and_then(|t| t.as_ref()) {
                    Some(t) => ScalarType::from_blaze(t)?,
                    None => match ctx.locals.get(&names[0]) {
                        Some(&(_, existing)) => existing,
                        None => self.infer_expr_type(&values[0], ctx)?,
                    },
                };
                if let Some(BlazeType::Custom(sname)) = types.first().and_then(|t| t.as_ref()) {
                    ctx.local_structs.insert(names[0].clone(), sname.clone());
                } else if let Expr::Call { callee, .. } = &values[0] {
                    if let Expr::Variable(sname) = &**callee {
                        if self.structs.contains_key(sname) {
                            ctx.local_structs.insert(names[0].clone(), sname.clone());
                        }
                    }
                } else if let Expr::Instantiate { class_name, .. } = &values[0] {
                    ctx.local_structs.insert(names[0].clone(), class_name.clone());
                }
                let slot = ctx.alloc_local(&names[0], ty)?;
                self.compile_expr(&values[0], ctx)?;
                self.emit_truncate(0, ty);
                self.asm.str_imm(0, 7, slot * 4);
            }
            StatementNode::SetIndex {
                target,
                index,
                value,
            } => {
                let ptr_ty = self.compile_expr(target, ctx)?;
                let elem_w = match ptr_ty {
                    ScalarType::Ptr { width, .. } => width,
                    _ => 1,
                };
                self.asm.push(1, false); // save base ptr
                self.compile_expr(index, ctx)?;
                if elem_w == 2 {
                    self.asm.lsls_imm(0, 0, 1);
                } else if elem_w == 4 {
                    self.asm.lsls_imm(0, 0, 2);
                }
                self.asm.pop(1 << 1, false); // r1 = base ptr
                self.asm.adds_reg(0, 1, 0); // r0 = base + scaled_idx
                self.asm.push(1, false); // save elem addr
                self.compile_expr(value, ctx)?;
                self.asm.pop(1 << 1, false); // r1 = elem addr
                match elem_w {
                    1 => self.asm.strb_imm(0, 1, 0),
                    2 => self.asm.strh_imm(0, 1, 0),
                    _ => self.asm.str_imm(0, 1, 0),
                }
            }
            StatementNode::SetProperty {
                obj,
                property,
                value,
            } => {
                let sname = self.expr_struct_name(obj, ctx).ok_or_else(|| {
                    "rp2040 field assignment requires a struct instance".to_string()
                })?;
                let (offset, fty) = self
                    .structs
                    .get(&sname)
                    .and_then(|s| s.fields.get(property))
                    .copied()
                    .ok_or_else(|| format!("rp2040 struct '{sname}' has no field '{property}'"))?;
                self.compile_expr(obj, ctx)?;
                if offset > 0 {
                    self.asm.load_u32(1, offset);
                    self.asm.adds_reg(0, 0, 1);
                }
                self.asm.push(1, false);
                self.compile_expr(value, ctx)?;
                self.emit_truncate(0, fty);
                self.asm.pop(1 << 1, false);
                match fty.byte_width() {
                    1 => self.asm.strb_imm(0, 1, 0),
                    2 => self.asm.strh_imm(0, 1, 0),
                    _ => self.asm.str_imm(0, 1, 0),
                }
            }
            StatementNode::CompoundAssign {
                target,
                operator,
                value,
            } => {
                let Expr::Variable(name) = target else {
                    return Err("rp2040 compound assignment only supports variable targets".to_string());
                };
                if let Some(&(slot, ty)) = ctx.locals.get(name) {
                    self.asm.ldr_imm(0, 7, slot * 4);
                    self.asm.push(1, false);
                    let rhs_ty = self.compile_expr(value, ctx)?;
                    self.asm.mov_lo(1, 0);
                    self.asm.pop(1, false);
                    self.emit_binop(operator.clone(), (ty, None), (rhs_ty, int_literal(value)))?;
                    self.emit_truncate(0, ty);
                    self.asm.str_imm(0, 7, slot * 4);
                } else if let Some(GlobalValue::Static { addr, ty }) = self.globals.get(name).copied() {
                    self.asm.load_u32(0, addr);
                    self.asm.ldr_imm(0, 0, 0);
                    self.asm.push(1, false);
                    let rhs_ty = self.compile_expr(value, ctx)?;
                    self.asm.mov_lo(1, 0);
                    self.asm.pop(1, false);
                    self.emit_binop(operator.clone(), (ty, None), (rhs_ty, int_literal(value)))?;
                    self.emit_truncate(0, ty);
                    self.asm.mov_lo(1, 0);
                    self.asm.load_u32(0, addr);
                    self.asm.str_imm(1, 0, 0);
                } else {
                    return Err(format!("rp2040 cannot compound-assign non-local '{name}'"));
                }
            }
            StatementNode::Return(opt) => {
                if let Some(expr) = opt {
                    self.compile_expr(expr, ctx)?;
                } else {
                    self.asm.movs_imm8(0, 0);
                }
                self.asm.b(ctx.epilogue);
            }
            StatementNode::IfBlock {
                condition,
                body,
                else_body,
            } => {
                let end_lbl = self.asm.new_label();
                let next_branch = self.asm.new_label();
                self.compile_expr(condition, ctx)?;
                self.asm.cmp_imm8(0, 0);
                self.asm.b_cond(Cond::Eq, next_branch);
                for s in body {
                    self.compile_stmt(s, ctx)?;
                }
                self.asm.b(end_lbl);
                self.asm.bind(next_branch);
                if let Some(eb) = else_body {
                    for s in eb {
                        self.compile_stmt(s, ctx)?;
                    }
                }
                self.asm.bind(end_lbl);
            }
            StatementNode::WhileBlock { condition, body } => {
                let head = self.asm.new_label();
                let exit = self.asm.new_label();
                self.asm.bind(head);
                self.compile_expr(condition, ctx)?;
                self.asm.cmp_imm8(0, 0);
                self.asm.b_cond(Cond::Eq, exit);
                ctx.loops.push((head, exit));
                for s in body {
                    self.compile_stmt(s, ctx)?;
                }
                ctx.loops.pop();
                self.asm.b(head);
                self.asm.bind(exit);
            }
            StatementNode::ForBlock {
                loop_variable,
                iterable,
                body,
            } => {
                let (start_expr, end_expr) = match iterable {
                    Expr::Call {
                        callee, arguments, ..
                    } if matches!(callee.as_ref(), Expr::Variable(n) if n == "__blaze_range" || n == "range")
                        && (arguments.len() == 1 || arguments.len() == 2) =>
                    {
                        if arguments.len() == 1 {
                            (Expr::Int(0), arguments[0].clone())
                        } else {
                            (arguments[0].clone(), arguments[1].clone())
                        }
                    }
                    _ => {
                        return Err(
                            "rp2040 `for` loop currently supports `a..b` or `range(...)`".to_string()
                        )
                    }
                };
                let slot = ctx.alloc_local(loop_variable, ScalarType::I32)?;
                let end_slot = ctx.alloc_end_temp()?;
                self.compile_expr(&start_expr, ctx)?;
                self.asm.str_imm(0, 7, slot * 4);
                self.compile_expr(&end_expr, ctx)?;
                self.asm.str_imm(0, 7, end_slot * 4);

                let head = self.asm.new_label();
                let step = self.asm.new_label();
                let exit = self.asm.new_label();
                self.asm.bind(head);
                self.asm.ldr_imm(0, 7, slot * 4);
                self.asm.ldr_imm(1, 7, end_slot * 4);
                self.asm.cmp_reg(0, 1);
                self.asm.b_cond(Cond::Ge, exit);
                ctx.loops.push((step, exit));
                for s in body {
                    self.compile_stmt(s, ctx)?;
                }
                ctx.loops.pop();
                self.asm.bind(step);
                self.asm.ldr_imm(0, 7, slot * 4);
                self.asm.movs_imm8(1, 1);
                self.asm.adds_reg(0, 0, 1);
                self.asm.str_imm(0, 7, slot * 4);
                self.asm.b(head);
                self.asm.bind(exit);
            }
            StatementNode::Break => {
                let Some(&(_, exit)) = ctx.loops.last() else {
                    return Err("rp2040: `break` outside loop".to_string());
                };
                self.asm.b(exit);
            }
            StatementNode::Continue => {
                let Some(&(cont, _)) = ctx.loops.last() else {
                    return Err("rp2040: `continue` outside loop".to_string());
                };
                self.asm.b(cont);
            }
            other => {
                return Err(format!(
                    "rp2040 native compiler does not support statement {:?}",
                    other
                ))
            }
        }
        Ok(())
    }

    fn compile_expr(&mut self, expr: &Expr, ctx: &mut FnContext) -> Result<ScalarType, String> {
        match expr {
            Expr::Int(n) => {
                check_literal_range(*n)?;
                self.asm.load_u32(0, *n as i32 as u32);
                Ok(if *n >= 0 {
                    ScalarType::U32
                } else {
                    ScalarType::I32
                })
            }
            Expr::Bool(b) => {
                self.asm.movs_imm8(0, u8::from(*b));
                Ok(ScalarType::Bool)
            }
            Expr::Nil => {
                self.asm.movs_imm8(0, 0);
                Ok(ScalarType::U32)
            }
            Expr::Variable(name) => {
                if let Some(&(slot, ty)) = ctx.locals.get(name) {
                    self.asm.ldr_imm(0, 7, slot * 4);
                    return Ok(ty);
                }
                if let Some(gv) = self.globals.get(name) {
                    match *gv {
                        GlobalValue::Const(val, ty) => {
                            self.asm.load_u32(0, val);
                            return Ok(ty);
                        }
                        GlobalValue::Static { addr, ty } => {
                            self.asm.load_u32(0, addr);
                            self.asm.ldr_imm(0, 0, 0);
                            return Ok(ty);
                        }
                    }
                }
                Err(format!("rp2040: unknown identifier '{name}'"))
            }
            Expr::Cast { value, ty } => {
                self.compile_expr(value, ctx)?;
                let target = ScalarType::from_blaze(ty)?;
                self.emit_truncate(0, target);
                Ok(target)
            }
            Expr::UnaryOp { operator, operand } => {
                let inner = self.compile_expr(operand, ctx)?;
                match operator {
                    Operator::Neg | Operator::Sub => {
                        self.asm.rsbs_zero(0, 0);
                        Ok(ScalarType::I32)
                    }
                    Operator::BitNot => {
                        self.asm.mvns(0, 0);
                        self.emit_truncate(0, inner);
                        Ok(inner)
                    }
                    Operator::Not => {
                        self.asm.cmp_imm8(0, 0);
                        let is_zero = self.asm.new_label();
                        let done = self.asm.new_label();
                        self.asm.b_cond(Cond::Eq, is_zero);
                        self.asm.movs_imm8(0, 0);
                        self.asm.b(done);
                        self.asm.bind(is_zero);
                        self.asm.movs_imm8(0, 1);
                        self.asm.bind(done);
                        Ok(ScalarType::Bool)
                    }
                    other => Err(format!("rp2040 unsupported unary operator {:?}", other)),
                }
            }
            Expr::Compare { first, rest } => {
                if rest.is_empty() {
                    return self.compile_expr(first, ctx);
                }
                if rest.len() == 1 {
                    let lty = self.compile_expr(first, ctx)?;
                    self.asm.push(1, false);
                    let (op, rhs) = &rest[0];
                    let rty = self.compile_expr(rhs, ctx)?;
                    self.asm.mov_lo(1, 0);
                    self.asm.pop(1, false);
                    return self.emit_binop(op.clone(), (lty, int_literal(first)), (rty, int_literal(rhs)));
                }
                let mut cur_ty = self.compile_expr(first, ctx)?;
                let mut cur_lit = int_literal(first);
                let end_lbl = self.asm.new_label();
                for (op, rhs) in rest {
                    self.asm.push(1, false); // stack: [lhs]
                    let rty = self.compile_expr(rhs, ctx)?;
                    self.asm.mov_lo(2, 0); // r2 = rhs
                    self.asm.pop(1, false); // r0 = lhs
                    self.asm.mov_lo(1, 2); // r1 = rhs
                    self.asm.push(1 << 2, false); // stack: [rhs]
                    self.emit_binop(op.clone(), (cur_ty, cur_lit), (rty, int_literal(rhs)))?;
                    self.asm.cmp_imm8(0, 0);
                    let cont_lbl = self.asm.new_label();
                    self.asm.b_cond(Cond::Ne, cont_lbl);
                    self.asm.pop(1 << 1, false); // discard saved rhs
                    self.asm.movs_imm8(0, 0);
                    self.asm.b(end_lbl);
                    self.asm.bind(cont_lbl);
                    self.asm.pop(1, false); // r0 = rhs for next comparison
                    cur_ty = rty;
                    cur_lit = int_literal(rhs);
                }
                self.asm.movs_imm8(0, 1);
                self.asm.bind(end_lbl);
                Ok(ScalarType::Bool)
            }
            Expr::BinaryOp {
                left,
                operator,
                right,
            } => {
                match operator {
                    Operator::And => {
                        let done_false = self.asm.new_label();
                        let done = self.asm.new_label();
                        self.compile_expr(left, ctx)?;
                        self.asm.cmp_imm8(0, 0);
                        self.asm.b_cond(Cond::Eq, done_false);
                        self.compile_expr(right, ctx)?;
                        self.asm.cmp_imm8(0, 0);
                        self.asm.b_cond(Cond::Eq, done_false);
                        self.asm.movs_imm8(0, 1);
                        self.asm.b(done);
                        self.asm.bind(done_false);
                        self.asm.movs_imm8(0, 0);
                        self.asm.bind(done);
                        return Ok(ScalarType::Bool);
                    }
                    Operator::Or => {
                        let done_true = self.asm.new_label();
                        let done = self.asm.new_label();
                        self.compile_expr(left, ctx)?;
                        self.asm.cmp_imm8(0, 0);
                        self.asm.b_cond(Cond::Ne, done_true);
                        self.compile_expr(right, ctx)?;
                        self.asm.cmp_imm8(0, 0);
                        self.asm.b_cond(Cond::Ne, done_true);
                        self.asm.movs_imm8(0, 0);
                        self.asm.b(done);
                        self.asm.bind(done_true);
                        self.asm.movs_imm8(0, 1);
                        self.asm.bind(done);
                        return Ok(ScalarType::Bool);
                    }
                    _ => {}
                }
                let lty = self.compile_expr(left, ctx)?;
                self.asm.push(1, false); // save r0
                let rty = self.compile_expr(right, ctx)?;
                self.asm.mov_lo(1, 0); // r1 = right
                self.asm.pop(1, false); // r0 = left
                self.emit_binop(operator.clone(), (lty, int_literal(left)), (rty, int_literal(right)))
            }
            Expr::Index { array, index } => {
                let ptr_ty = self.compile_expr(array, ctx)?;
                let (elem_w, signed) = match ptr_ty {
                    ScalarType::Ptr { width, signed } => (width, signed),
                    _ => (1, false),
                };
                self.asm.push(1, false);
                self.compile_expr(index, ctx)?;
                if elem_w == 2 {
                    self.asm.lsls_imm(0, 0, 1);
                } else if elem_w == 4 {
                    self.asm.lsls_imm(0, 0, 2);
                }
                self.asm.pop(1 << 1, false);
                self.asm.adds_reg(0, 1, 0);
                match elem_w {
                    1 => {
                        self.asm.ldrb_imm(0, 0, 0);
                        if signed {
                            self.emit_truncate(0, ScalarType::I8);
                            Ok(ScalarType::I8)
                        } else {
                            Ok(ScalarType::U8)
                        }
                    }
                    2 => {
                        self.asm.ldrh_imm(0, 0, 0);
                        if signed {
                            self.emit_truncate(0, ScalarType::I16);
                            Ok(ScalarType::I16)
                        } else {
                            Ok(ScalarType::U16)
                        }
                    }
                    _ => {
                        self.asm.ldr_imm(0, 0, 0);
                        Ok(if signed { ScalarType::I32 } else { ScalarType::U32 })
                    }
                }
            }
            Expr::PropertyAccess { obj, property } => {
                if let Expr::Variable(ename) = &**obj {
                    if let Some(variants) = self.enums.get(ename) {
                        if let Some(&tag) = variants.get(property) {
                            self.asm.load_u32(0, tag as u32);
                            return Ok(ScalarType::U32);
                        }
                    }
                }
                let sname = self.expr_struct_name(obj, ctx).ok_or_else(|| {
                    "rp2040 property access requires a struct or enum".to_string()
                })?;
                let (offset, fty) = self
                    .structs
                    .get(&sname)
                    .and_then(|s| s.fields.get(property))
                    .copied()
                    .ok_or_else(|| format!("rp2040 struct '{sname}' has no field '{property}'"))?;
                self.compile_expr(obj, ctx)?;
                if offset > 0 {
                    self.asm.load_u32(1, offset);
                    self.asm.adds_reg(0, 0, 1);
                }
                match fty.byte_width() {
                    1 => {
                        self.asm.ldrb_imm(0, 0, 0);
                        self.emit_truncate(0, fty);
                    }
                    2 => {
                        self.asm.ldrh_imm(0, 0, 0);
                        self.emit_truncate(0, fty);
                    }
                    _ => self.asm.ldr_imm(0, 0, 0),
                }
                Ok(fty)
            }
            Expr::Instantiate {
                class_name,
                arguments,
                ..
            } => self.emit_struct_init(class_name, arguments, ctx),
            Expr::Call {
                callee,
                arguments: args,
                ..
            } => {
                let Expr::Variable(name) = callee.as_ref() else {
                    return Err("rp2040 only supports direct named function calls".to_string());
                };
                if name == "len" && args.len() == 1 {
                    if let Expr::Variable(vname) = &args[0] {
                        if let Some(&(_, _, len)) = ctx.local_arrays.get(vname) {
                            self.asm.load_u32(0, len);
                            return Ok(ScalarType::U32);
                        }
                        if let Some(&len) = self.global_array_lens.get(vname) {
                            self.asm.load_u32(0, len);
                            return Ok(ScalarType::U32);
                        }
                    }
                }
                if self.structs.contains_key(name) {
                    return self.emit_struct_init(name, args, ctx);
                }
                match name.as_str() {
                    "volatile_read" => {
                        if args.len() != 1 {
                            return Err("volatile_read expects 1 argument".to_string());
                        }
                        let addr_ty = self.compile_expr(&args[0], ctx)?;
                        match addr_ty {
                            ScalarType::Ptr { width: 1, .. } => {
                                self.asm.ldrb_imm(0, 0, 0);
                                Ok(ScalarType::U8)
                            }
                            ScalarType::Ptr { width: 2, .. } => {
                                self.asm.ldrh_imm(0, 0, 0);
                                Ok(ScalarType::U16)
                            }
                            _ => {
                                self.asm.ldr_imm(0, 0, 0);
                                Ok(ScalarType::U32)
                            }
                        }
                    }
                    "volatile_write" => {
                        if args.len() != 2 {
                            return Err("volatile_write expects 2 arguments".to_string());
                        }
                        let addr_ty = self.compile_expr(&args[0], ctx)?;
                        self.asm.push(1, false); // save ptr
                        self.compile_expr(&args[1], ctx)?;
                        self.asm.mov_lo(1, 0); // r1 = val
                        self.asm.pop(1, false); // r0 = ptr
                        match addr_ty {
                            ScalarType::Ptr { width: 1, .. } => self.asm.strb_imm(1, 0, 0),
                            ScalarType::Ptr { width: 2, .. } => self.asm.strh_imm(1, 0, 0),
                            _ => self.asm.str_imm(1, 0, 0),
                        }
                        Ok(ScalarType::U32)
                    }
                    "asm" => {
                        if let [Expr::String(ins)] = args.as_slice() {
                            match ins.as_str() {
                                "nop" => self.asm.emit_u16(0xBF00),
                                "wfi" => self.asm.emit_u16(0xBF30),
                                "wfe" => self.asm.emit_u16(0xBF20),
                                "sev" => self.asm.emit_u16(0xBF40),
                                other => {
                                    return Err(format!("rp2040 unsupported inline asm '{other}'"))
                                }
                            }
                            Ok(ScalarType::U32)
                        } else {
                            Err("asm() expects string literal".to_string())
                        }
                    }
                    _ => {
                        let Some(&target) = self.fn_labels.get(name) else {
                            return Err(format!("rp2040: unknown function '{name}'"));
                        };
                        if args.len() > 4 {
                            return Err(format!("rp2040 call to '{name}' has > 4 args"));
                        }
                        for arg in args {
                            self.compile_expr(arg, ctx)?;
                            self.asm.push(1, false);
                        }
                        for reg in (0..args.len() as u8).rev() {
                            self.asm.pop(1 << reg, false);
                        }
                        self.asm.bl(target);
                        let ret_ty = self
                            .fn_sigs
                            .get(name)
                            .map(|(_, r)| *r)
                            .unwrap_or(ScalarType::U32);
                        Ok(ret_ty)
                    }
                }
            }
            other => Err(format!(
                "rp2040 native compiler does not support expression {:?}",
                other
            )),
        }
    }

    /// Each operand comes with its value when it is an integer literal.
    fn emit_binop(
        &mut self,
        op: Operator,
        (lty, l_lit): (ScalarType, Option<i64>),
        (rty, r_lit): (ScalarType, Option<i64>),
    ) -> Result<ScalarType, String> {
        // Signed if either side is. A side whose every value is also a
        // non-negative i32 -- a small literal, a u8/u16, a bool -- takes the
        // other's signedness; a real mix of signed and u32 has no 32-bit
        // answer and is refused. This used to be signed only when *both*
        // sides were, so `x < 5` on an i32 compared unsigned: -1 < 5 false.
        let fits_signed = |ty: ScalarType, lit: Option<i64>| {
            lit.is_some_and(|v| (0..=i64::from(i32::MAX)).contains(&v))
                || matches!(ty, ScalarType::U8 | ScalarType::U16 | ScalarType::Bool)
        };
        let signed = match (lty.is_signed(), rty.is_signed()) {
            (true, true) => true,
            (false, false) => false,
            (true, false) if fits_signed(rty, r_lit) => true,
            (false, true) if fits_signed(lty, l_lit) => true,
            _ => {
                return Err(
                    "mixing a signed and an unsigned 32-bit operand is not supported on rp2040; cast one with `as`"
                        .to_string(),
                )
            }
        };
        let res_ty = if signed { ScalarType::I32 } else { ScalarType::U32 };
        match op {
            Operator::Add => {
                self.asm.adds_reg(0, 0, 1);
                Ok(res_ty)
            }
            Operator::Sub => {
                self.asm.subs_reg(0, 0, 1);
                Ok(res_ty)
            }
            Operator::Mul => {
                self.asm.muls(0, 1);
                Ok(res_ty)
            }
            Operator::FloorDiv | Operator::Mod if signed => Err(
                // The division below is unsigned, so -7 // 2 came out as a
                // huge positive number. Refused until a signed one is tested.
                "signed `//` and `%` are not supported on rp2040 yet; use unsigned operands".to_string(),
            ),
            Operator::FloorDiv | Operator::Mod => {
                let div_zero = self.asm.new_label();
                let loop_lbl = self.asm.new_label();
                let skip_inc = self.asm.new_label();
                let skip_sub = self.asm.new_label();
                let done = self.asm.new_label();

                self.asm.cmp_imm8(1, 0);
                self.asm.b_cond(Cond::Eq, div_zero);
                self.asm.push(1 << 4, false); // save r4
                self.asm.movs_imm8(2, 0); // r2 = quotient
                self.asm.movs_imm8(3, 0); // r3 = remainder
                self.asm.movs_imm8(4, 32); // r4 = bit counter

                self.asm.bind(loop_lbl);
                self.asm.lsls_imm(3, 3, 1); // rem <<= 1
                self.asm.lsls_imm(0, 0, 1); // C = MSB(dividend)
                self.asm.b_cond(Cond::Lo, skip_inc); // skip if C == 0
                self.asm.emit_u16(0x3301); // ADDS r3, #1
                self.asm.bind(skip_inc);
                self.asm.lsls_imm(2, 2, 1); // quot <<= 1
                self.asm.cmp_reg(3, 1);
                self.asm.b_cond(Cond::Lo, skip_sub); // rem < divisor
                self.asm.subs_reg(3, 3, 1);
                self.asm.emit_u16(0x3201); // ADDS r2, #1
                self.asm.bind(skip_sub);
                self.asm.emit_u16(0x3C01); // SUBS r4, #1
                self.asm.b_cond(Cond::Ne, loop_lbl);

                if matches!(op, Operator::FloorDiv) {
                    self.asm.mov_lo(0, 2);
                } else {
                    self.asm.mov_lo(0, 3);
                }
                self.asm.pop(1 << 4, false); // restore r4
                self.asm.b(done);

                // Division by zero raises everywhere else; here it gave 0.
                // With no runtime to raise into, stop: UDF faults, and the
                // fault handler halts the core.
                self.asm.bind(div_zero);
                self.asm.emit_u16(0xDE01); // UDF #1
                self.asm.bind(done);
                Ok(ScalarType::U32)
            }
            Operator::BitAnd => {
                self.asm.ands(0, 1);
                Ok(ScalarType::U32)
            }
            Operator::BitOr => {
                self.asm.orrs(0, 1);
                Ok(ScalarType::U32)
            }
            Operator::BitXor => {
                self.asm.eors(0, 1);
                Ok(ScalarType::U32)
            }
            Operator::Shl => {
                self.asm.lsls_reg(0, 1);
                Ok(ScalarType::U32)
            }
            Operator::Shr => {
                if lty.is_signed() {
                    self.asm.asrs_reg(0, 1);
                } else {
                    self.asm.lsrs_reg(0, 1);
                }
                Ok(lty)
            }
            Operator::Eq
            | Operator::NotEq
            | Operator::Lt
            | Operator::LessEq
            | Operator::Gt
            | Operator::GreaterEq => {
                self.asm.cmp_reg(0, 1);
                let cond = match (op, signed) {
                    (Operator::Eq, _) => Cond::Eq,
                    (Operator::NotEq, _) => Cond::Ne,
                    (Operator::Lt, true) => Cond::Lt,
                    (Operator::Lt, false) => Cond::Lo,
                    (Operator::LessEq, true) => Cond::Le,
                    (Operator::LessEq, false) => Cond::Ls,
                    (Operator::Gt, true) => Cond::Gt,
                    (Operator::Gt, false) => Cond::Hi,
                    (Operator::GreaterEq, true) => Cond::Ge,
                    (Operator::GreaterEq, false) => Cond::Hs,
                    _ => unreachable!(),
                };
                let t_lbl = self.asm.new_label();
                let end_lbl = self.asm.new_label();
                self.asm.b_cond(cond, t_lbl);
                self.asm.movs_imm8(0, 0);
                self.asm.b(end_lbl);
                self.asm.bind(t_lbl);
                self.asm.movs_imm8(0, 1);
                self.asm.bind(end_lbl);
                Ok(ScalarType::Bool)
            }
            other => Err(format!("rp2040 does not support binary operator {:?}", other)),
        }
    }

    fn expr_struct_name(&self, expr: &Expr, ctx: &FnContext) -> Option<String> {
        match expr {
            Expr::Variable(n) => ctx
                .local_structs
                .get(n)
                .or_else(|| self.global_structs.get(n))
                .cloned(),
            Expr::Instantiate { class_name, .. } => Some(class_name.clone()),
            Expr::Call { callee, .. } => {
                if let Expr::Variable(n) = &**callee {
                    if self.structs.contains_key(n) {
                        return Some(n.clone());
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn emit_struct_init(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut FnContext,
    ) -> Result<ScalarType, String> {
        let info = self
            .structs
            .get(name)
            .ok_or_else(|| format!("rp2040 unknown struct '{name}'"))?;
        let words = info.size.div_ceil(4).max(1) as u8;
        let ordered = info.ordered.clone();
        let base_slot = ctx.alloc_words(words)?;
        let ptr_slot = ctx.alloc_words(1)?;
        // ptr = r7 + base_slot * 4
        self.asm.mov_lo(0, 7);
        let byte_off = (base_slot as u32) * 4;
        if byte_off > 0 && byte_off <= 255 {
            self.asm.emit_u16(0x3000 | (byte_off as u16));
        } else if byte_off > 255 {
            self.asm.load_u32(1, byte_off);
            self.asm.adds_reg(0, 0, 1);
        }
        self.asm.str_imm(0, 7, ptr_slot * 4);

        for (i, (_, foff, fty)) in ordered.iter().enumerate() {
            if let Some(arg) = args.get(i) {
                self.compile_expr(arg, ctx)?;
                self.emit_truncate(0, *fty);
            } else {
                self.asm.movs_imm8(0, 0);
            }
            self.asm.mov_lo(1, 0); // r1 = val
            self.asm.ldr_imm(0, 7, ptr_slot * 4);
            if *foff > 0 {
                self.asm.load_u32(2, *foff);
                self.asm.adds_reg(0, 0, 2);
            }
            match fty.byte_width() {
                1 => self.asm.strb_imm(1, 0, 0),
                2 => self.asm.strh_imm(1, 0, 0),
                _ => self.asm.str_imm(1, 0, 0),
            }
        }
        self.asm.ldr_imm(0, 7, ptr_slot * 4);
        Ok(ScalarType::Ptr {
            width: 4,
            signed: false,
        })
    }

    fn emit_truncate(&mut self, rd: u8, ty: ScalarType) {
        match ty {
            ScalarType::U8 => {
                self.asm.lsls_imm(rd, rd, 24);
                self.asm.lsrs_imm(rd, rd, 24);
            }
            ScalarType::I8 => {
                self.asm.lsls_imm(rd, rd, 24);
                self.asm.asrs_imm(rd, rd, 24);
            }
            ScalarType::U16 => {
                self.asm.lsls_imm(rd, rd, 16);
                self.asm.lsrs_imm(rd, rd, 16);
            }
            ScalarType::I16 => {
                self.asm.lsls_imm(rd, rd, 16);
                self.asm.asrs_imm(rd, rd, 16);
            }
            ScalarType::Bool => {
                self.asm.cmp_imm8(rd, 0);
                let zero = self.asm.new_label();
                let done = self.asm.new_label();
                self.asm.b_cond(Cond::Eq, zero);
                self.asm.movs_imm8(rd, 1);
                self.asm.b(done);
                self.asm.bind(zero);
                self.asm.movs_imm8(rd, 0);
                self.asm.bind(done);
            }
            ScalarType::U32 | ScalarType::I32 | ScalarType::Ptr { .. } => {}
        }
    }

    fn infer_expr_type(&self, expr: &Expr, ctx: &FnContext) -> Result<ScalarType, String> {
        match expr {
            Expr::Int(n) => Ok(if *n >= 0 {
                ScalarType::U32
            } else {
                ScalarType::I32
            }),
            Expr::Bool(_) => Ok(ScalarType::Bool),
            Expr::Cast { ty, .. } => ScalarType::from_blaze(ty),
            Expr::Variable(name) => {
                if let Some(&(_, ty)) = ctx.locals.get(name) {
                    Ok(ty)
                } else if let Some(gv) = self.globals.get(name) {
                    match *gv {
                        GlobalValue::Const(_, ty) | GlobalValue::Static { ty, .. } => Ok(ty),
                    }
                } else {
                    Ok(ScalarType::U32)
                }
            }
            _ => Ok(ScalarType::U32),
        }
    }
}

fn collect_locals(
    stmts: &[Statement],
    ctx: &mut FnContext,
    structs: &HashMap<String, StructInfo>,
) -> Result<(), String> {
    for stmt in stmts {
        match &stmt.node {
            StatementNode::Unsafe { body } => collect_locals(body, ctx, structs)?,
            StatementNode::Assignment { names, types, values, .. } => {
                if let Some(name) = names.first() {
                    if let Some(Some(BlazeType::Array(inner, len))) = types.first() {
                        let inner_s = ScalarType::from_blaze(inner)?;
                        let elem_w = inner_s.byte_width();
                        let words = (*len as u32 * elem_w as u32).div_ceil(4).max(1) as u8;
                        let buf_slot = ctx.alloc_words(words)?;
                        let ptr_ty = ScalarType::Ptr {
                            width: elem_w,
                            signed: inner_s.is_signed(),
                        };
                        let ptr_slot = ctx.alloc_local(name, ptr_ty)?;
                        ctx.local_arrays.insert(name.clone(), (buf_slot, elem_w, *len as u32));
                        let _ = ptr_slot;
                        continue;
                    }
                    let ty = match types.first().and_then(|t| t.as_ref()) {
                        Some(t) => ScalarType::from_blaze(t)?,
                        None => ScalarType::U32,
                    };
                    if let Some(Some(BlazeType::Custom(sname))) = types.first() {
                        ctx.local_structs.insert(name.clone(), sname.clone());
                    } else if let Some(Expr::Call { callee, .. }) = values.first() {
                        if let Expr::Variable(sname) = &**callee {
                            if structs.contains_key(sname) {
                                ctx.local_structs.insert(name.clone(), sname.clone());
                            }
                        }
                    }
                    ctx.alloc_local(name, ty)?;
                }
            }
            StatementNode::IfBlock {
                body, else_body, ..
            } => {
                collect_locals(body, ctx, structs)?;
                if let Some(b) = else_body {
                    collect_locals(b, ctx, structs)?;
                }
            }
            StatementNode::WhileBlock { body, .. } => collect_locals(body, ctx, structs)?,
            StatementNode::ForBlock {
                loop_variable,
                body,
                ..
            } => {
                ctx.alloc_local(loop_variable, ScalarType::I32)?;
                ctx.alloc_end_temp()?;
                collect_locals(body, ctx, structs)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn eval_const_expr(expr: &Expr, globals: &HashMap<String, GlobalValue>) -> Result<u32, String> {
    match expr {
        Expr::Int(n) => {
            check_literal_range(*n)?;
            Ok(*n as i32 as u32)
        }
        Expr::Bool(b) => Ok(u32::from(*b)),
        Expr::Nil => Ok(0),
        Expr::Cast { value, .. } => eval_const_expr(value, globals),
        Expr::Variable(name) => match globals.get(name) {
            Some(GlobalValue::Const(v, _)) => Ok(*v),
            _ => Err(format!("rp2040 non-constant initializer '{name}'")),
        },
        Expr::UnaryOp { operator, operand } => {
            let v = eval_const_expr(operand, globals)?;
            match operator {
                Operator::Neg | Operator::Sub => Ok((-(v as i32)) as u32),
                Operator::BitNot => Ok(!v),
                Operator::Not => Ok(u32::from(v == 0)),
                other => Err(format!("rp2040 unsupported unary constant op {:?}", other)),
            }
        }
        Expr::BinaryOp {
            left,
            operator,
            right,
        } => {
            let l = eval_const_expr(left, globals)?;
            let r = eval_const_expr(right, globals)?;
            Ok(match operator {
                Operator::Add => l.wrapping_add(r),
                Operator::Sub => l.wrapping_sub(r),
                Operator::Mul => l.wrapping_mul(r),
                Operator::BitAnd => l & r,
                Operator::BitOr => l | r,
                Operator::BitXor => l ^ r,
                Operator::Shl => l.wrapping_shl(r),
                Operator::Shr => l.wrapping_shr(r),
                _ => {
                    return Err(format!(
                        "rp2040 unsupported operator {:?} in constant expression",
                        operator
                    ))
                }
            })
        }
        other => Err(format!(
            "rp2040 global initializer must be constant expression, got {:?}",
            other
        )),
    }
}

/// Pack a flat binary image into 512-byte UF2 blocks with 256-byte payloads.
pub fn bin_to_uf2(image: &[u8], base_addr: u32, family_id: u32) -> Vec<u8> {
    const UF2_MAGIC_START0: u32 = 0x0A32_4655;
    const UF2_MAGIC_START1: u32 = 0x9E5D_5157;
    const UF2_FLAG_FAMILY_ID_PRESENT: u32 = 0x0000_2000;
    const UF2_MAGIC_END: u32 = 0x0AB1_6F30;

    let num_blocks = image.len().div_ceil(256).max(1) as u32;
    let mut out = Vec::with_capacity(num_blocks as usize * 512);

    for block_no in 0..num_blocks {
        let start = block_no as usize * 256;
        let end = (start + 256).min(image.len());
        let mut block = [0u8; 512];

        block[0..4].copy_from_slice(&UF2_MAGIC_START0.to_le_bytes());
        block[4..8].copy_from_slice(&UF2_MAGIC_START1.to_le_bytes());
        block[8..12].copy_from_slice(&UF2_FLAG_FAMILY_ID_PRESENT.to_le_bytes());
        block[12..16].copy_from_slice(&(base_addr + start as u32).to_le_bytes());
        block[16..20].copy_from_slice(&256u32.to_le_bytes());
        block[20..24].copy_from_slice(&block_no.to_le_bytes());
        block[24..28].copy_from_slice(&num_blocks.to_le_bytes());
        block[28..32].copy_from_slice(&family_id.to_le_bytes());

        if start < end {
            block[32..32 + (end - start)].copy_from_slice(&image[start..end]);
        }
        block[508..512].copy_from_slice(&UF2_MAGIC_END.to_le_bytes());
        out.extend_from_slice(&block);
    }

    out
}

/// Compile a pure freestanding Blaze `Program` directly into a complete RP2040 `.uf2` image.
pub fn compile_program_to_uf2(program: &Program) -> Result<Vec<u8>, String> {
    Compiler::compile(program)
}

/// An integer literal, possibly negated.
fn int_literal(e: &Expr) -> Option<i64> {
    match e {
        Expr::Int(v) => Some(*v),
        Expr::UnaryOp { operator: Operator::Neg, operand } => match &**operand {
            Expr::Int(v) => v.checked_neg(),
            _ => None,
        },
        _ => None,
    }
}

/// A literal must fit in 32 bits, as an i32 or a u32; it used to be cut.
fn check_literal_range(n: i64) -> Result<(), String> {
    if n < i64::from(i32::MIN) || n > i64::from(u32::MAX) {
        return Err(format!("integer literal {n} does not fit in 32 bits on rp2040"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot2_crc32_matches_rp2040_mpeg2_spec() {
        let boot2 = build_boot2_03h().expect("boot2 should assemble within 252 bytes");
        assert_eq!(boot2.len(), 256);
        let stored_crc = u32::from_le_bytes(boot2[252..256].try_into().unwrap());
        assert_eq!(stored_crc, rp2040_crc32(&boot2[..252]));
        assert_eq!(rp2040_crc32(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF]), 0x09EE_DE06);
    }

    #[test]
    fn compiles_pure_blaze_blink_to_valid_rp2040_uf2() {
        let src = r#"
const RESETS_CLR: *mut u32 = 0x4000F000 as *mut u32
const RESETS_DONE: *u32 = 0x4000C008 as *u32
const PADS_GPIO25: *mut u32 = 0x4001C068 as *mut u32
const GPIO25_CTRL: *mut u32 = 0x400140CC as *mut u32
const SIO_GPIO_OE_SET: *mut u32 = 0xD0000024 as *mut u32
const SIO_GPIO_OUT_SET: *mut u32 = 0xD0000014 as *mut u32
const SIO_GPIO_OUT_CLR: *mut u32 = 0xD0000018 as *mut u32
const LED_BIT: u32 = 1 << 25

def delay(cycles: u32) -> nil {
    i: u32 = 0
    while i < cycles {
        i = i + 1
    }
}

def main() -> i32 {
    unsafe {
        volatile_write(RESETS_CLR, 0x120)
        while (volatile_read(RESETS_DONE) & 0x120) != 0x120 {
        }
        volatile_write(PADS_GPIO25, 0x56)
        volatile_write(GPIO25_CTRL, 5)
        volatile_write(SIO_GPIO_OE_SET, LED_BIT)
        while true {
            volatile_write(SIO_GPIO_OUT_SET, LED_BIT)
            delay(500000)
            volatile_write(SIO_GPIO_OUT_CLR, LED_BIT)
            delay(500000)
        }
    }
    return 0
}
"#;
        let program = crate::parse_program(src, "pico_pure_blink.bl").expect("parse");
        crate::typechecker::check_program_with_mode(
            &program,
            crate::typechecker::CheckMode::Freestanding,
        )
        .expect("typecheck");
        let uf2 = compile_program_to_uf2(&program).expect("compile uf2");

        assert!(uf2.len() >= 1024 && uf2.len().is_multiple_of(512));
        // Verify UF2 header and RP2040 family ID in every block.
        let num_blocks = (uf2.len() / 512) as u32;
        for (idx, blk) in uf2.as_chunks::<512>().0.iter().enumerate() {
            assert_eq!(&blk[0..4], &0x0A32_4655u32.to_le_bytes());
            assert_eq!(&blk[4..8], &0x9E5D_5157u32.to_le_bytes());
            assert_eq!(
                u32::from_le_bytes(blk[12..16].try_into().unwrap()),
                FLASH_BASE + (idx as u32) * 256
            );
            assert_eq!(
                u32::from_le_bytes(blk[20..24].try_into().unwrap()),
                idx as u32
            );
            assert_eq!(
                u32::from_le_bytes(blk[24..28].try_into().unwrap()),
                num_blocks
            );
            assert_eq!(
                u32::from_le_bytes(blk[28..32].try_into().unwrap()),
                RP2040_UF2_FAMILY_ID
            );
            assert_eq!(&blk[508..512], &0x0AB1_6F30u32.to_le_bytes());
        }

        // Verify block 0 payload has valid Boot2 CRC32 and block 1 payload starts with MSP + Thumb Reset_Handler.
        let boot2_payload = &uf2[32..32 + 256];
        let crc = u32::from_le_bytes(boot2_payload[252..256].try_into().unwrap());
        assert_eq!(crc, rp2040_crc32(&boot2_payload[..252]));

        let vec_payload = &uf2[512 + 32..512 + 32 + 16];
        let msp = u32::from_le_bytes(vec_payload[0..4].try_into().unwrap());
        let reset_vec = u32::from_le_bytes(vec_payload[4..8].try_into().unwrap());
        assert_eq!(msp, INITIAL_MSP);
        assert_eq!(reset_vec & 1, 1);
        assert!(reset_vec >= FLASH_BASE + 0x1C0);
    }
}
