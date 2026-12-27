//! Native WebAssembly (`wasm32`) binary emitter for Blaze.
//!
//! Compiles typed Blaze functions, structs, enums, `@wasm_export` / `@wasm_import`
//! declarations, linear-memory string literals, and `web.*` browser bindings
//! directly into valid WebAssembly 1.0 (`.wasm`) binary modules without
//! requiring an external `clang` / `wasm-ld` toolchain.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::ast::{
    BlazeType, EnumDef, Expr, FunctionDef, Operator, Program, Statement, StatementNode, StructDef,
};

/// WebAssembly value types used on the operand stack, locals, params, and globals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ValType {
    I32 = 0x7F,
    I64 = 0x7E,
    F32 = 0x7D,
    F64 = 0x7C,
}

impl ValType {
    fn byte(self) -> u8 {
        self as u8
    }

    pub fn from_blaze(ty: &BlazeType) -> Self {
        match ty {
            // Plain `int` is Python's int; with no bigint here it is a
            // checked i64, which raises where the VM would promote.
            BlazeType::Int | BlazeType::I64 | BlazeType::U64 => ValType::I64,
            BlazeType::F32 => ValType::F32,
            BlazeType::F64 | BlazeType::Float => ValType::F64,
            _ => ValType::I32,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FuncSig {
    params: Vec<ValType>,
    result: Option<ValType>,
}

/// Metadata for a built-in `web.*` host import.
#[derive(Debug, Clone)]
pub struct WebBinding {
    pub name: &'static str,
    pub params: &'static [ValType],
    pub result: Option<ValType>,
    pub param_types: &'static [BlazeTypeTag],
    pub return_tag: Option<BlazeTypeTag>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlazeTypeTag {
    Str,
    I32,
}

pub const WEB_BINDINGS: &[WebBinding] = &[
    WebBinding {
        name: "log",
        params: &[ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "log_int",
        params: &[ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::I32],
        return_tag: None,
    },
    WebBinding {
        name: "print_str",
        params: &[ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "print_i32",
        params: &[ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::I32],
        return_tag: None,
    },
    WebBinding {
        name: "print_u32",
        params: &[ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::I32],
        return_tag: None,
    },
    WebBinding {
        name: "print_i64",
        params: &[ValType::I64],
        result: None,
        param_types: &[],
        return_tag: None,
    },
    WebBinding {
        name: "print_u64",
        params: &[ValType::I64],
        result: None,
        param_types: &[],
        return_tag: None,
    },
    WebBinding {
        name: "print_f64",
        params: &[ValType::F64],
        result: None,
        param_types: &[],
        return_tag: None,
    },
    WebBinding {
        name: "print_bool",
        params: &[ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::I32],
        return_tag: None,
    },
    WebBinding {
        name: "print_nil",
        params: &[],
        result: None,
        param_types: &[],
        return_tag: None,
    },
    WebBinding {
        name: "print_sep",
        params: &[],
        result: None,
        param_types: &[],
        return_tag: None,
    },
    WebBinding {
        name: "print_end",
        params: &[],
        result: None,
        param_types: &[],
        return_tag: None,
    },
    WebBinding {
        name: "dom_set_text",
        params: &[ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "dom_get_text",
        params: &[ValType::I32],
        result: Some(ValType::I32),
        param_types: &[BlazeTypeTag::Str],
        return_tag: Some(BlazeTypeTag::Str),
    },
    WebBinding {
        name: "dom_get_value",
        params: &[ValType::I32],
        result: Some(ValType::I32),
        param_types: &[BlazeTypeTag::Str],
        return_tag: Some(BlazeTypeTag::Str),
    },
    WebBinding {
        name: "dom_set_value",
        params: &[ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "dom_set_html",
        params: &[ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "dom_add_class",
        params: &[ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "dom_remove_class",
        params: &[ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "dom_set_attr",
        params: &[ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "dom_append",
        params: &[ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "on_event",
        params: &[ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "fetch_get",
        params: &[ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "fetch_post",
        params: &[ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "ws_connect",
        params: &[ValType::I32, ValType::I32],
        result: Some(ValType::I32),
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: Some(BlazeTypeTag::I32),
    },
    WebBinding {
        name: "ws_send",
        params: &[ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::I32, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "canvas_clear",
        params: &[ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "canvas_fill_rect",
        params: &[ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[
            BlazeTypeTag::Str,
            BlazeTypeTag::I32,
            BlazeTypeTag::I32,
            BlazeTypeTag::I32,
            BlazeTypeTag::I32,
            BlazeTypeTag::Str,
        ],
        return_tag: None,
    },
    WebBinding {
        name: "canvas_fill_circle",
        params: &[ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[
            BlazeTypeTag::Str,
            BlazeTypeTag::I32,
            BlazeTypeTag::I32,
            BlazeTypeTag::I32,
            BlazeTypeTag::Str,
        ],
        return_tag: None,
    },
    WebBinding {
        name: "canvas_draw_text",
        params: &[ValType::I32, ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[
            BlazeTypeTag::Str,
            BlazeTypeTag::Str,
            BlazeTypeTag::I32,
            BlazeTypeTag::I32,
            BlazeTypeTag::Str,
        ],
        return_tag: None,
    },
    WebBinding {
        name: "canvas_begin_path",
        params: &[ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "canvas_move_to",
        params: &[ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::I32, BlazeTypeTag::I32],
        return_tag: None,
    },
    WebBinding {
        name: "canvas_line_to",
        params: &[ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::I32, BlazeTypeTag::I32],
        return_tag: None,
    },
    WebBinding {
        name: "canvas_stroke",
        params: &[ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str, BlazeTypeTag::I32],
        return_tag: None,
    },
    WebBinding {
        name: "request_animation_frame",
        params: &[ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::Str],
        return_tag: None,
    },
    WebBinding {
        name: "ws_connect_bin",
        params: &[ValType::I32, ValType::I32],
        result: Some(ValType::I32),
        param_types: &[BlazeTypeTag::Str, BlazeTypeTag::Str],
        return_tag: Some(BlazeTypeTag::I32),
    },
    WebBinding {
        name: "ws_send_bytes",
        params: &[ValType::I32, ValType::I32, ValType::I32],
        result: None,
        param_types: &[BlazeTypeTag::I32, BlazeTypeTag::I32, BlazeTypeTag::I32],
        return_tag: None,
    },
];

/// The host imports a `print` call may use; all are imported once any
/// `print` appears, since which ones are needed depends on argument types.
const PRINT_IMPORTS: &[&str] = &[
    "print_str", "print_i32", "print_u32", "print_i64", "print_u64", "print_f64", "print_bool",
    "print_nil", "print_sep", "print_end",
];

/// Which import prints a value of this type, or `None` if wasm32 cannot
/// print it the way the VM would.
fn print_import_for(ty: &BlazeType) -> Option<&'static str> {
    Some(match ty {
        BlazeType::Str => "print_str",
        BlazeType::Bool => "print_bool",
        BlazeType::F64 | BlazeType::Float => "print_f64",
        BlazeType::U8 | BlazeType::U16 | BlazeType::U32 | BlazeType::Usize => "print_u32",
        BlazeType::U64 => "print_u64",
        BlazeType::I64 => "print_i64",
        BlazeType::Int | BlazeType::I8 | BlazeType::I16 | BlazeType::I32 | BlazeType::Isize => {
            match ValType::from_blaze(ty) {
                ValType::I64 => "print_i64",
                _ => "print_i32",
            }
        }
        _ => return None,
    })
}

pub fn lookup_web_binding(name: &str) -> Option<&'static WebBinding> {
    WEB_BINDINGS.iter().find(|b| b.name == name)
}

/// True when the program explicitly asks for C headers (`c_import(...)`) or
/// inline target assembly (`asm(...)`), which require `clang`.
pub fn program_requires_clang(program: &Program) -> bool {
    fn expr_has_c(expr: &Expr) -> bool {
        match expr {
            Expr::Call { callee, arguments, .. } => {
                if let Expr::Variable(name) = &**callee {
                    if name == "c_import" || name == "asm" {
                        return true;
                    }
                }
                expr_has_c(callee) || arguments.iter().any(expr_has_c)
            }
            Expr::BinaryOp { left, right, .. } => expr_has_c(left) || expr_has_c(right),
            Expr::UnaryOp { operand, .. } => expr_has_c(operand),
            _ => false,
        }
    }
    fn stmts_have_c(stmts: &[Statement]) -> bool {
        stmts.iter().any(|s| match &s.node {
            StatementNode::ExprStatement(e) | StatementNode::Return(Some(e)) => expr_has_c(e),
            StatementNode::IfBlock { condition, body, else_body } => {
                expr_has_c(condition)
                    || stmts_have_c(body)
                    || else_body.as_ref().is_some_and(|b| stmts_have_c(b))
            }
            StatementNode::WhileBlock { condition, body } => {
                expr_has_c(condition) || stmts_have_c(body)
            }
            StatementNode::ForBlock { body, .. } | StatementNode::Unsafe { body } => {
                stmts_have_c(body)
            }
            _ => false,
        })
    }
    stmts_have_c(&program.statements)
        || program.functions.iter().any(|f| stmts_have_c(&f.body))
}

#[derive(Debug, Clone)]
struct StructLayout {
    size: u32,
    fields: HashMap<String, (u32, BlazeType)>,
    ordered_fields: Vec<(String, u32, BlazeType)>,
}

#[derive(Debug, Clone)]
struct ImportEntry {
    module: String,
    name: String,
    sig: FuncSig,
}

#[derive(Debug, Clone)]
struct GlobalVar {
    idx: u32,
    val_ty: ValType,
    blaze_ty: BlazeType,
    mutable: bool,
    init_i64: i64,
    init_f64: f64,
}

#[derive(Debug, Clone)]
pub struct ExportedFuncMeta {
    pub name: String,
    pub params: Vec<(String, BlazeType)>,
    pub return_type: BlazeType,
}

#[derive(Debug, Clone)]
pub struct WasmArtifact {
    pub bytes: Vec<u8>,
    pub exports: Vec<ExportedFuncMeta>,
    pub uses_web: bool,
    pub web_imports: Vec<String>,
    /// Where a raised error leaves its message's address before trapping
    /// (an i32, 0 = none), if anything in the module can raise. The JS glue
    /// reads it to turn the trap back into an `Error` with that message;
    /// another host sees only the trap, which is still not a wrong answer.
    pub error_slot: Option<u32>,
}

/// Compile a linked Blaze AST directly into a valid `.wasm` binary + export metadata.
pub fn compile_program_to_wasm(program: &Program) -> Result<WasmArtifact, String> {
    let mut compiler = WasmCompiler::new(program)?;
    compiler.compile_module(program)
}

struct WasmCompiler {
    sigs: Vec<FuncSig>,
    sig_map: HashMap<FuncSig, u32>,
    imports: Vec<ImportEntry>,
    import_by_blaze: HashMap<String, u32>,
    web_imports_used: BTreeMap<String, u32>,
    error_slot: Option<i32>,

    func_indices: HashMap<String, u32>,
    func_sigs: HashMap<String, (Vec<BlazeType>, BlazeType)>,
    func_exports: HashMap<String, String>,

    structs: HashMap<String, StructLayout>,
    enums: HashMap<String, HashMap<String, i32>>,
    globals: HashMap<String, GlobalVar>,
    global_order: Vec<String>,

    /// Static strings at offset >= 1024 inside linear memory.
    data_bytes: Vec<u8>,
    string_offsets: HashMap<String, i32>,

    /// Internal runtime helpers (`__blaze_alloc`, `__blaze_strlen`, `__blaze_streq`, `__blaze_str_contains`, `blaze_heap_mark`, `blaze_heap_restore`).
    alloc_idx: u32,
    strlen_idx: u32,
    streq_idx: u32,
    strcontains_idx: u32,
    heap_mark_idx: u32,
    heap_restore_idx: u32,
}

const DATA_BASE: u32 = 1024;

impl WasmCompiler {
    fn new(program: &Program) -> Result<Self, String> {
        let mut c = Self {
            sigs: Vec::new(),
            sig_map: HashMap::new(),
            imports: Vec::new(),
            import_by_blaze: HashMap::new(),
            web_imports_used: BTreeMap::new(),
            error_slot: None,
            func_indices: HashMap::new(),
            func_sigs: HashMap::new(),
            func_exports: HashMap::new(),
            structs: HashMap::new(),
            enums: HashMap::new(),
            globals: HashMap::new(),
            global_order: Vec::new(),
            data_bytes: Vec::new(),
            string_offsets: HashMap::new(),
            alloc_idx: 0,
            strlen_idx: 0,
            streq_idx: 0,
            strcontains_idx: 0,
            heap_mark_idx: 0,
            heap_restore_idx: 0,
        };

        c.register_structs(&program.structs);
        c.register_enums(&program.enums);
        c.collect_imports(program)?;
        Ok(c)
    }

    fn intern_sig(&mut self, sig: FuncSig) -> u32 {
        if let Some(&idx) = self.sig_map.get(&sig) {
            return idx;
        }
        let idx = self.sigs.len() as u32;
        self.sig_map.insert(sig.clone(), idx);
        self.sigs.push(sig);
        idx
    }

    fn intern_string(&mut self, s: &str) -> i32 {
        if let Some(&ptr) = self.string_offsets.get(s) {
            return ptr;
        }
        let ptr = (DATA_BASE + self.data_bytes.len() as u32) as i32;
        self.data_bytes.extend_from_slice(s.as_bytes());
        self.data_bytes.push(0);
        self.string_offsets.insert(s.to_string(), ptr);
        ptr
    }

    fn error_slot(&mut self) -> i32 {
        if let Some(p) = self.error_slot {
            return p;
        }
        let p = self.intern_buffer(1, 4);
        self.error_slot = Some(p);
        p
    }

    fn intern_buffer(&mut self, len: usize, elem_size: u32) -> i32 {
        let aligned = (DATA_BASE as usize + self.data_bytes.len() + 7) & !7;
        let pad = aligned - (DATA_BASE as usize + self.data_bytes.len());
        self.data_bytes.resize(self.data_bytes.len() + pad, 0);
        let ptr = (DATA_BASE as usize + self.data_bytes.len()) as i32;
        self.data_bytes.resize(self.data_bytes.len() + len * elem_size as usize, 0);
        ptr
    }

    fn register_structs(&mut self, defs: &[StructDef]) {
        for s in defs {
            let mut offset = 0u32;
            let mut fields = HashMap::new();
            let mut ordered = Vec::new();
            for (fname, fty) in &s.fields {
                let sz = blaze_field_size(fty);
                let align = if s.is_packed { 1 } else { blaze_field_align(fty) };
                offset = (offset + align - 1) & !(align - 1);
                fields.insert(fname.clone(), (offset, fty.clone()));
                ordered.push((fname.clone(), offset, fty.clone()));
                offset += sz;
            }
            let total_align = s.align.map(|a| a as u32).unwrap_or(if s.is_packed { 1 } else { 4 }).max(1);
            let size = ((offset + total_align - 1) & !(total_align - 1)).max(1);
            self.structs.insert(
                s.name.clone(),
                StructLayout {
                    size,
                    fields,
                    ordered_fields: ordered,
                },
            );
        }
    }

    fn register_enums(&mut self, defs: &[EnumDef]) {
        for e in defs {
            let mut map = HashMap::new();
            for (idx, (vname, _)) in e.variants.iter().enumerate() {
                map.insert(vname.clone(), idx as i32);
            }
            self.enums.insert(e.name.clone(), map);
        }
    }

    fn parse_wasm_import(func: &FunctionDef) -> Option<(String, String)> {
        for dec in &func.decorators {
            if let Expr::Call { callee, arguments, .. } = dec {
                if let Expr::Variable(name) = &**callee {
                    if name == "wasm_import" && arguments.len() == 2 {
                        if let (Expr::String(m), Expr::String(n)) = (&arguments[0], &arguments[1])
                        {
                            return Some((m.clone(), n.clone()));
                        }
                    }
                }
            }
        }
        None
    }

    fn parse_wasm_export(func: &FunctionDef) -> Option<String> {
        for dec in &func.decorators {
            if let Expr::Call { callee, arguments, .. } = dec {
                if let Expr::Variable(name) = &**callee {
                    if name == "wasm_export" {
                        if let Some(Expr::String(export_name)) = arguments.first() {
                            return Some(export_name.clone());
                        }
                        return Some(func.name.clone());
                    }
                }
            } else if let Expr::Variable(name) = dec {
                if name == "wasm_export" || name == "export" {
                    return Some(func.name.clone());
                }
            }
        }
        None
    }

    fn collect_imports(&mut self, program: &Program) -> Result<(), String> {
        // 1. `@wasm_import("mod", "fn")` functions.
        for f in &program.functions {
            if let Some((module, name)) = Self::parse_wasm_import(f) {
                let sig = func_sig_from_ast(&f.params, f.return_type.as_ref());
                let ret_ty = f.return_type.clone().unwrap_or(BlazeType::Nil);
                self.func_sigs.insert(
                    f.name.clone(),
                    (f.params.iter().map(|p| p.ty.clone()).collect(), ret_ty),
                );
                let idx = self.imports.len() as u32;
                self.imports.push(ImportEntry {
                    module,
                    name,
                    sig: sig.clone(),
                });
                self.import_by_blaze.insert(f.name.clone(), idx);
                self.func_indices.insert(f.name.clone(), idx);
                self.intern_sig(sig);
            }
        }

        // 2. `extern def ...` declarations imported from `"env"`.
        for ext in &program.externs {
            if self.import_by_blaze.contains_key(&ext.name) {
                continue;
            }
            let sig = func_sig_from_ast(&ext.params, ext.return_type.as_ref());
            let ret_ty = ext.return_type.clone().unwrap_or(BlazeType::Nil);
            self.func_sigs.insert(
                ext.name.clone(),
                (ext.params.iter().map(|p| p.ty.clone()).collect(), ret_ty),
            );
            let idx = self.imports.len() as u32;
            self.imports.push(ImportEntry {
                module: "env".to_string(),
                name: ext.name.clone(),
                sig: sig.clone(),
            });
            self.import_by_blaze.insert(ext.name.clone(), idx);
            self.func_indices.insert(ext.name.clone(), idx);
            self.intern_sig(sig);
        }

        // 3. Scan AST for `web.<fn>` calls and register only referenced browser imports.
        let mut used_web: HashSet<String> = HashSet::new();
        for f in &program.functions {
            scan_web_calls_stmts(&f.body, &mut used_web);
        }
        for s in &program.structs {
            for m in &s.methods {
                scan_web_calls_stmts(&m.body, &mut used_web);
            }
        }
        scan_web_calls_stmts(&program.statements, &mut used_web);

        let mut sorted_web: Vec<String> = used_web.into_iter().collect();
        sorted_web.sort();
        for wname in sorted_web {
            let binding = lookup_web_binding(&wname).ok_or_else(|| {
                format!("unknown web binding 'web.{wname}' for wasm32 target")
            })?;
            let sig = FuncSig {
                params: binding.params.to_vec(),
                result: binding.result,
            };
            let idx = self.imports.len() as u32;
            self.imports.push(ImportEntry {
                module: "web".to_string(),
                name: wname.clone(),
                sig: sig.clone(),
            });
            self.web_imports_used.insert(wname, idx);
            self.intern_sig(sig);
        }

        Ok(())
    }

    fn compile_module(&mut self, program: &Program) -> Result<WasmArtifact, String> {
        let mut defined_funcs: Vec<(String, FunctionDef, Option<String>)> = Vec::new();
        for f in &program.functions {
            if Self::parse_wasm_import(f).is_some() {
                continue;
            }
            let export_name = Self::parse_wasm_export(f).or_else(|| {
                if !f.name.starts_with('_') {
                    Some(f.name.clone())
                } else {
                    None
                }
            });
            defined_funcs.push((f.name.clone(), f.clone(), export_name));
        }

        for s in &program.structs {
            for m in &s.methods {
                let mut method_fn = m.clone();
                let mangled = format!("{}__{}", s.name, m.name);
                method_fn.name = mangled.clone();
                if let Some(first) = method_fn.params.first_mut() {
                    if first.name == "self" && matches!(first.ty, BlazeType::Any) {
                        first.ty = BlazeType::Custom(s.name.clone());
                    }
                }
                defined_funcs.push((mangled, method_fn, None));
            }
        }

        // Register function indices: imports first, then 6 internal runtime helpers, then user defs.
        let mut next_idx = self.imports.len() as u32;
        self.alloc_idx = next_idx;
        next_idx += 1;
        self.strlen_idx = next_idx;
        next_idx += 1;
        self.streq_idx = next_idx;
        next_idx += 1;
        self.strcontains_idx = next_idx;
        next_idx += 1;
        self.heap_mark_idx = next_idx;
        next_idx += 1;
        self.heap_restore_idx = next_idx;
        next_idx += 1;

        for (name, f, export_name) in &defined_funcs {
            let ret_ty = f.return_type.clone().unwrap_or(BlazeType::Nil);
            self.func_sigs.insert(
                name.clone(),
                (f.params.iter().map(|p| p.ty.clone()).collect(), ret_ty),
            );
            self.func_indices.insert(name.clone(), next_idx);
            if let Some(exp) = export_name {
                self.func_exports.insert(name.clone(), exp.clone());
            }
            next_idx += 1;
        }

        // Register module globals (`GlobalDecl`) — global 0 is reserved for `__heap_ptr`.
        for (i, g) in program.globals.iter().enumerate() {
            let idx = (i + 1) as u32;
            let val_ty = ValType::from_blaze(&g.ty);
            let (init_i64, init_f64) = match (&g.ty, &g.value) {
                (BlazeType::Array(inner, len), Expr::List(items)) => {
                    let elem_sz = blaze_field_size(inner);
                    let base = self.intern_buffer(*len, elem_sz);
                    let start_off = (base as u32 - DATA_BASE) as usize;
                    for (j, item) in items.iter().enumerate() {
                        if let Expr::Int(v) = item {
                            let val = *v;
                            let bytes = val.to_le_bytes();
                            let count = (elem_sz as usize).min(bytes.len());
                            let pos = start_off + j * elem_sz as usize;
                            self.data_bytes[pos..pos + count].copy_from_slice(&bytes[..count]);
                        }
                    }
                    (base as i64, base as f64)
                }
                (BlazeType::Array(inner, len), _) => {
                    let base = self.intern_buffer(*len, blaze_field_size(inner));
                    (base as i64, base as f64)
                }
                (_, Expr::Int(v)) => (*v, *v as f64),
                (_, Expr::Bool(b)) => (i64::from(*b), if *b { 1.0 } else { 0.0 }),
                (_, Expr::Float(v)) => (*v as i64, *v),
                (_, Expr::String(s)) => {
                    let ptr = self.intern_string(s) as i64;
                    (ptr, ptr as f64)
                }
                _ => (0, 0.0),
            };
            self.globals.insert(
                g.name.clone(),
                GlobalVar {
                    idx,
                    val_ty,
                    blaze_ty: g.ty.clone(),
                    mutable: g.is_mut || !g.is_const,
                    init_i64,
                    init_f64,
                },
            );
            self.global_order.push(g.name.clone());
        }

        // Compile all user functions (this interns any string literals in their bodies too).
        let alloc_sig = FuncSig {
            params: vec![ValType::I32],
            result: Some(ValType::I32),
        };
        let i32_i32_ret_i32 = FuncSig {
            params: vec![ValType::I32, ValType::I32],
            result: Some(ValType::I32),
        };
        let ret_i32_sig = FuncSig {
            params: vec![],
            result: Some(ValType::I32),
        };
        let take_i32_sig = FuncSig {
            params: vec![ValType::I32],
            result: None,
        };
        let alloc_sig_idx = self.intern_sig(alloc_sig.clone());
        let strlen_sig_idx = alloc_sig_idx;
        let streq_sig_idx = self.intern_sig(i32_i32_ret_i32.clone());
        let strcontains_sig_idx = streq_sig_idx;
        let heap_mark_sig_idx = self.intern_sig(ret_i32_sig);
        let heap_restore_sig_idx = self.intern_sig(take_i32_sig);

        let mut user_bodies: Vec<(u32, Vec<u8>)> = Vec::with_capacity(defined_funcs.len());
        let mut exported_meta = Vec::new();
        for (_name, f, export_name) in &defined_funcs {
            let sig = func_sig_from_ast(&f.params, f.return_type.as_ref());
            let sig_idx = self.intern_sig(sig);
            let body = self.compile_function(f)?;
            user_bodies.push((sig_idx, body));
            if let Some(exp) = export_name {
                exported_meta.push(ExportedFuncMeta {
                    name: exp.clone(),
                    params: f
                        .params
                        .iter()
                        .map(|p| (p.name.clone(), p.ty.clone()))
                        .collect(),
                    return_type: f.return_type.clone().unwrap_or(BlazeType::Nil),
                });
            }
        }

        // Initial heap pointer starts after static strings, 16-byte aligned.
        let heap_start = ((DATA_BASE + self.data_bytes.len() as u32 + 15) & !15).max(4096);

        // Emit WebAssembly Binary Sections.
        let mut out = Vec::new();
        out.extend_from_slice(&[0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00]);

        // 1. Type Section
        let mut type_sec = Vec::new();
        write_uleb(&mut type_sec, self.sigs.len() as u32);
        for sig in &self.sigs {
            type_sec.push(0x60);
            write_uleb(&mut type_sec, sig.params.len() as u32);
            for p in &sig.params {
                type_sec.push(p.byte());
            }
            match sig.result {
                Some(r) => {
                    type_sec.push(1);
                    type_sec.push(r.byte());
                }
                None => type_sec.push(0),
            }
        }
        emit_section(&mut out, 1, &type_sec);

        // 2. Import Section
        if !self.imports.is_empty() {
            let mut imp_sec = Vec::new();
            write_uleb(&mut imp_sec, self.imports.len() as u32);
            for imp in &self.imports {
                write_str(&mut imp_sec, &imp.module);
                write_str(&mut imp_sec, &imp.name);
                imp_sec.push(0x00); // func import
                let sig_idx = self.sig_map[&imp.sig];
                write_uleb(&mut imp_sec, sig_idx);
            }
            emit_section(&mut out, 2, &imp_sec);
        }

        // 3. Function Section (6 runtime helpers + user functions)
        let mut fn_sec = Vec::new();
        write_uleb(&mut fn_sec, (6 + user_bodies.len()) as u32);
        write_uleb(&mut fn_sec, alloc_sig_idx);
        write_uleb(&mut fn_sec, strlen_sig_idx);
        write_uleb(&mut fn_sec, streq_sig_idx);
        write_uleb(&mut fn_sec, strcontains_sig_idx);
        write_uleb(&mut fn_sec, heap_mark_sig_idx);
        write_uleb(&mut fn_sec, heap_restore_sig_idx);
        for (sig_idx, _) in &user_bodies {
            write_uleb(&mut fn_sec, *sig_idx);
        }
        emit_section(&mut out, 3, &fn_sec);

        // 5. Memory Section (2 initial pages = 128 KB, growable)
        let mut mem_sec = Vec::new();
        write_uleb(&mut mem_sec, 1);
        mem_sec.push(0x00); // no max
        write_uleb(&mut mem_sec, 4); // 256 KB
        emit_section(&mut out, 5, &mem_sec);

        // 6. Global Section (global 0 = __heap_ptr, then module globals)
        let mut glob_sec = Vec::new();
        write_uleb(&mut glob_sec, (1 + self.global_order.len()) as u32);
        glob_sec.push(ValType::I32.byte());
        glob_sec.push(0x01); // mut
        glob_sec.push(0x41); // i32.const
        write_sleb(&mut glob_sec, heap_start as i64);
        glob_sec.push(0x0B); // end
        for gname in &self.global_order {
            let g = &self.globals[gname];
            glob_sec.push(g.val_ty.byte());
            glob_sec.push(u8::from(g.mutable));
            match g.val_ty {
                ValType::I32 => {
                    glob_sec.push(0x41);
                    write_sleb(&mut glob_sec, g.init_i64 as i32 as i64);
                }
                ValType::I64 => {
                    glob_sec.push(0x42);
                    write_sleb(&mut glob_sec, g.init_i64);
                }
                ValType::F32 => {
                    glob_sec.push(0x43);
                    glob_sec.extend_from_slice(&(g.init_f64 as f32).to_le_bytes());
                }
                ValType::F64 => {
                    glob_sec.push(0x44);
                    glob_sec.extend_from_slice(&g.init_f64.to_le_bytes());
                }
            }
            glob_sec.push(0x0B);
        }
        emit_section(&mut out, 6, &glob_sec);

        // 7. Export Section (`memory`, `blaze_alloc`, `blaze_heap_mark`, `blaze_heap_restore`, and exported user functions)
        let mut exports: Vec<(String, u8, u32)> = vec![
            ("memory".to_string(), 0x02, 0),
            ("blaze_alloc".to_string(), 0x00, self.alloc_idx),
            ("blaze_heap_mark".to_string(), 0x00, self.heap_mark_idx),
            ("blaze_heap_restore".to_string(), 0x00, self.heap_restore_idx),
        ];
        for (blaze_name, _, exp_opt) in &defined_funcs {
            if let Some(exp) = exp_opt {
                if let Some(&fidx) = self.func_indices.get(blaze_name) {
                    exports.push((exp.clone(), 0x00, fidx));
                }
            }
        }
        let mut exp_sec = Vec::new();
        write_uleb(&mut exp_sec, exports.len() as u32);
        for (name, kind, idx) in exports {
            write_str(&mut exp_sec, &name);
            exp_sec.push(kind);
            write_uleb(&mut exp_sec, idx);
        }
        emit_section(&mut out, 7, &exp_sec);

        // 10. Code Section (6 helpers + user function bodies)
        let mut code_sec = Vec::new();
        write_uleb(&mut code_sec, (6 + user_bodies.len()) as u32);
        write_code_body(&mut code_sec, &emit_alloc_helper());
        write_code_body(&mut code_sec, &emit_strlen_helper());
        write_code_body(&mut code_sec, &emit_streq_helper());
        write_code_body(&mut code_sec, &emit_strcontains_helper());
        write_code_body(&mut code_sec, &emit_heap_mark_helper());
        write_code_body(&mut code_sec, &emit_heap_restore_helper());
        for (_, body) in user_bodies {
            write_code_body(&mut code_sec, &body);
        }
        emit_section(&mut out, 10, &code_sec);

        // 11. Data Section (static string literals at DATA_BASE)
        if !self.data_bytes.is_empty() {
            let mut data_sec = Vec::new();
            write_uleb(&mut data_sec, 1);
            data_sec.push(0x00); // active segment memory 0
            data_sec.push(0x41); // i32.const
            write_sleb(&mut data_sec, DATA_BASE as i64);
            data_sec.push(0x0B); // end
            write_uleb(&mut data_sec, self.data_bytes.len() as u32);
            data_sec.extend_from_slice(&self.data_bytes);
            emit_section(&mut out, 11, &data_sec);
        }

        Ok(WasmArtifact {
            bytes: out,
            exports: exported_meta,
            uses_web: !self.web_imports_used.is_empty(),
            web_imports: self.web_imports_used.keys().cloned().collect(),
            error_slot: self.error_slot.map(|p| p as u32),
        })
    }

    fn compile_function(&mut self, func: &FunctionDef) -> Result<Vec<u8>, String> {
        let mut locals: HashMap<String, (u32, BlazeType, ValType)> = HashMap::new();
        let extra_locals: Vec<ValType> = Vec::new();
        let mut next_local = 0u32;
        for p in &func.params {
            let vt = ValType::from_blaze(&p.ty);
            locals.insert(p.name.clone(), (next_local, p.ty.clone(), vt));
            next_local += 1;
        }

        let ret_ty = func.return_type.clone().unwrap_or(BlazeType::Nil);
        let mut fc = FuncCompiler {
            module: self,
            locals,
            extra_locals,
            next_local,
            ret_ty: ret_ty.clone(),
            code: Vec::new(),
            loop_stack: Vec::new(),
            block_depth: 0,
        };
        fc.emit_stmts(&func.body)?;

        // Implicit return if control reaches end of function with non-void return.
        if !matches!(ret_ty, BlazeType::Nil) && !ends_with_return(&func.body) {
            emit_zero_const(&mut fc.code, ValType::from_blaze(&ret_ty));
        }

        // Pack locals declarations + code body + `end` opcode.
        let mut full = Vec::new();
        // Run-length encode extra_locals cleanly.
        let mut runs: Vec<(u32, ValType)> = Vec::new();
        for vt in &fc.extra_locals {
            if let Some((count, prev)) = runs.last_mut() {
                if *prev == *vt {
                    *count += 1;
                    continue;
                }
            }
            runs.push((1, *vt));
        }
        write_uleb(&mut full, runs.len() as u32);
        for (count, vt) in runs {
            write_uleb(&mut full, count);
            full.push(vt.byte());
        }
        full.extend_from_slice(&fc.code);
        full.push(0x0B); // end
        Ok(full)
    }
}

struct LoopTarget {
    break_depth: u32,
    continue_depth: u32,
}

struct FuncCompiler<'a> {
    module: &'a mut WasmCompiler,
    locals: HashMap<String, (u32, BlazeType, ValType)>,
    extra_locals: Vec<ValType>,
    next_local: u32,
    ret_ty: BlazeType,
    code: Vec<u8>,
    loop_stack: Vec<LoopTarget>,
    block_depth: u32,
}

impl<'a> FuncCompiler<'a> {
    fn alloc_local(&mut self, name: Option<&str>, blaze_ty: BlazeType) -> (u32, ValType) {
        if let Some(n) = name {
            if let Some(&(idx, _, vt)) = self.locals.get(n) {
                return (idx, vt);
            }
        }
        let vt = ValType::from_blaze(&blaze_ty);
        let idx = self.next_local;
        self.next_local += 1;
        self.extra_locals.push(vt);
        if let Some(n) = name {
            self.locals.insert(n.to_string(), (idx, blaze_ty, vt));
        }
        (idx, vt)
    }

    fn infer_expr_type(&self, expr: &Expr) -> BlazeType {
        match expr {
            Expr::Int(_) => BlazeType::Int,
            Expr::BigInt(_) => BlazeType::I64,
            Expr::Float(_) => BlazeType::F64,
            Expr::String(_) => BlazeType::Str,
            Expr::Bool(_) => BlazeType::Bool,
            Expr::Nil => BlazeType::I32,
            Expr::Cast { ty, .. } => ty.clone(),
            Expr::Variable(name) => {
                if let Some((_, bty, _)) = self.locals.get(name) {
                    return bty.clone();
                }
                if let Some(g) = self.module.globals.get(name) {
                    return g.blaze_ty.clone();
                }
                BlazeType::I32
            }
            Expr::UnaryOp { operator, operand } => match operator {
                Operator::Not => BlazeType::Bool,
                _ => self.infer_expr_type(operand),
            },
            Expr::BinaryOp { left, operator, right } => match operator {
                Operator::Eq
                | Operator::NotEq
                | Operator::Gt
                | Operator::Lt
                | Operator::LessEq
                | Operator::GreaterEq => BlazeType::Bool,
                Operator::And | Operator::Or => self.and_or_type(left, right).unwrap_or(BlazeType::Bool),
                Operator::Div => BlazeType::F64,
                _ => self.operand_type(left, right),
            },
            Expr::Compare { .. } => BlazeType::Bool,
            Expr::Conditional { then_val, .. } => self.infer_expr_type(then_val),
            Expr::PropertyAccess { obj, property } => {
                if let Expr::Variable(ename) = &**obj {
                    if self.module.enums.contains_key(ename) {
                        return BlazeType::I32;
                    }
                }
                if let BlazeType::Custom(sname) = self.infer_expr_type(obj) {
                    if let Some(layout) = self.module.structs.get(&sname) {
                        if let Some((_, fty)) = layout.fields.get(property) {
                            return fty.clone();
                        }
                    }
                }
                BlazeType::I32
            }
            Expr::Index { array, .. } => match self.infer_expr_type(array) {
                BlazeType::Array(inner, _) | BlazeType::Slice(inner) | BlazeType::Ptr { inner, .. } => {
                    *inner
                }
                BlazeType::Str => BlazeType::U8,
                _ => BlazeType::I32,
            },
            Expr::Instantiate { class_name, .. } => BlazeType::Custom(class_name.clone()),
            Expr::Call { callee, .. } => match &**callee {
                Expr::Variable(name) => {
                    if name == "print" {
                        BlazeType::Nil
                    } else if self.module.structs.contains_key(name) {
                        BlazeType::Custom(name.clone())
                    } else if let Some((_, rt)) = self.module.func_sigs.get(name) {
                        rt.clone()
                    } else {
                        BlazeType::I32
                    }
                }
                Expr::PropertyAccess { obj, property } => {
                    if matches!(&**obj, Expr::Variable(m) if m == "web") {
                        return match lookup_web_binding(property).and_then(|b| b.return_tag) {
                            Some(BlazeTypeTag::Str) => BlazeType::Str,
                            Some(BlazeTypeTag::I32) => BlazeType::I32,
                            None => BlazeType::Nil,
                        };
                    }
                    if let BlazeType::Custom(sname) = self.infer_expr_type(obj) {
                        let mangled = format!("{sname}__{property}");
                        if let Some((_, rt)) = self.module.func_sigs.get(&mangled) {
                            return rt.clone();
                        }
                    }
                    BlazeType::I32
                }
                _ => BlazeType::I32,
            },
            _ => BlazeType::I32,
        }
    }

    fn emit_stmts(&mut self, stmts: &[Statement]) -> Result<(), String> {
        for s in stmts {
            self.emit_stmt(s)?;
        }
        Ok(())
    }

    fn emit_stmt(&mut self, stmt: &Statement) -> Result<(), String> {
        match &stmt.node {
            StatementNode::Import { .. } | StatementNode::ImportFrom { .. } => Ok(()),
            StatementNode::Assignment { names, types, values, .. } => {
                if names.len() != values.len() {
                    return Err("wasm32 target requires 1-to-1 assignments".to_string());
                }
                for ((name, ann_ty), val) in names.iter().zip(types.iter()).zip(values.iter()) {
                    let inferred = self.infer_expr_type(val);
                    let target_ty = ann_ty.clone().unwrap_or(inferred);
                    if let (BlazeType::Array(elem_ty, len), Expr::List(items)) = (&target_ty, val) {
                        let esz = blaze_field_size(elem_ty);
                        let (ptr_local, _) = if let Some(g) = self.module.globals.get(name).cloned() {
                            self.code.push(0x23);
                            write_uleb(&mut self.code, g.idx);
                            let (tmp, _) = self.alloc_local(None, BlazeType::I32);
                            self.code.push(0x21);
                            write_uleb(&mut self.code, tmp);
                            (tmp, ValType::I32)
                        } else {
                            let (idx, vt) = self.alloc_local(Some(name), target_ty.clone());
                            self.code.push(0x41);
                            write_sleb(&mut self.code, (*len as u32 * esz) as i64);
                            self.code.push(0x10);
                            write_uleb(&mut self.code, self.module.alloc_idx);
                            self.code.push(0x21);
                            write_uleb(&mut self.code, idx);
                            (idx, vt)
                        };
                        let vt = ValType::from_blaze(elem_ty);
                        for (i, item) in items.iter().enumerate() {
                            self.code.push(0x20);
                            write_uleb(&mut self.code, ptr_local);
                            self.emit_expr_as(item, vt)?;
                            emit_blaze_store(&mut self.code, elem_ty, (i as u32) * esz);
                        }
                        continue;
                    }
                    if let Some(g) = self.module.globals.get(name).cloned() {
                        self.emit_expr_as(val, g.val_ty)?;
                        self.code.push(0x24); // global.set
                        write_uleb(&mut self.code, g.idx);
                    } else {
                        let (idx, vt) = self.alloc_local(Some(name), target_ty);
                        self.emit_expr_as(val, vt)?;
                        self.code.push(0x21); // local.set
                        write_uleb(&mut self.code, idx);
                    }
                }
                Ok(())
            }
            StatementNode::CompoundAssign { target, operator, value } => {
                match target {
                    Expr::Variable(name) => {
                        let lhs = Expr::BinaryOp {
                            left: Box::new(Expr::Variable(name.clone())),
                            operator: operator.clone(),
                            right: Box::new(value.clone()),
                        };
                        if let Some(g) = self.module.globals.get(name).cloned() {
                            self.emit_expr_as(&lhs, g.val_ty)?;
                            self.code.push(0x24);
                            write_uleb(&mut self.code, g.idx);
                        } else if let Some(&(idx, _, vt)) = self.locals.get(name) {
                            self.emit_expr_as(&lhs, vt)?;
                            self.code.push(0x21);
                            write_uleb(&mut self.code, idx);
                        } else {
                            return Err(format!("undefined variable '{name}' in compound assignment"));
                        }
                        Ok(())
                    }
                    Expr::PropertyAccess { obj, property } => {
                        let rhs = Expr::BinaryOp {
                            left: Box::new(target.clone()),
                            operator: operator.clone(),
                            right: Box::new(value.clone()),
                        };
                        self.emit_set_property(obj, property, &rhs)
                    }
                    _ => Err("unsupported compound assignment target for wasm32".to_string()),
                }
            }
            StatementNode::SetProperty { obj, property, value } => {
                self.emit_set_property(obj, property, value)
            }
            StatementNode::SetIndex { target, index, value } => {
                let elem_ty = match self.infer_expr_type(target) {
                    BlazeType::Array(inner, _)
                    | BlazeType::Slice(inner)
                    | BlazeType::Ptr { inner, .. } => *inner,
                    BlazeType::Str => BlazeType::U8,
                    _ => BlazeType::I32,
                };
                let esz = blaze_field_size(&elem_ty);
                let vt = ValType::from_blaze(&elem_ty);
                self.emit_expr_as(target, ValType::I32)?;
                self.emit_expr_as(index, ValType::I32)?;
                if esz > 1 {
                    self.code.push(0x41);
                    write_sleb(&mut self.code, esz as i64);
                    self.code.push(0x6C); // i32.mul
                }
                self.code.push(0x6A); // i32.add
                self.emit_expr_as(value, vt)?;
                emit_blaze_store(&mut self.code, &elem_ty, 0);
                Ok(())
            }
            StatementNode::Return(expr_opt) => {
                if !matches!(self.ret_ty, BlazeType::Nil) {
                    let vt = ValType::from_blaze(&self.ret_ty);
                    match expr_opt {
                        Some(e) => self.emit_expr_as(e, vt)?,
                        None => emit_zero_const(&mut self.code, vt),
                    }
                }
                self.code.push(0x0F); // return
                Ok(())
            }
            StatementNode::ExprStatement(expr) => {
                let ty = self.infer_expr_type(expr);
                self.emit_expr(expr)?;
                if !matches!(ty, BlazeType::Nil) {
                    self.code.push(0x1A); // drop
                }
                Ok(())
            }
            StatementNode::IfBlock { condition, body, else_body } => {
                self.emit_truthy(condition)?;
                self.code.push(0x04); // if void
                self.code.push(0x40);
                self.block_depth += 1;
                self.emit_stmts(body)?;
                if let Some(eb) = else_body {
                    self.code.push(0x05); // else
                    self.emit_stmts(eb)?;
                }
                self.block_depth -= 1;
                self.code.push(0x0B); // end
                Ok(())
            }
            StatementNode::WhileBlock { condition, body } => {
                let break_depth = self.block_depth;
                self.code.push(0x02); // block void ($break)
                self.code.push(0x40);
                self.block_depth += 1;

                let continue_depth = self.block_depth;
                self.code.push(0x03); // loop void ($continue)
                self.code.push(0x40);
                self.block_depth += 1;

                self.emit_truthy(condition)?;
                self.code.push(0x45); // i32.eqz
                self.code.push(0x0D); // br_if $break
                write_uleb(&mut self.code, self.block_depth - break_depth - 1);

                self.loop_stack.push(LoopTarget {
                    break_depth,
                    continue_depth,
                });
                self.emit_stmts(body)?;
                self.loop_stack.pop();

                self.code.push(0x0C); // br $continue
                write_uleb(&mut self.code, self.block_depth - continue_depth - 1);

                self.block_depth -= 1;
                self.code.push(0x0B); // end loop
                self.block_depth -= 1;
                self.code.push(0x0B); // end block
                Ok(())
            }
            StatementNode::ForBlock { loop_variable, iterable, body } => {
                let (start_e, end_e, step_e) = parse_range_args(iterable).ok_or_else(|| {
                    "wasm32 `for` loops currently support `range(n)` / `range(start, stop[, step])`".to_string()
                })?;
                let ty = self.range_type(&[&start_e, &end_e, &step_e])?;
                let wide = ValType::from_blaze(&ty) == ValType::I64;
                let vt = if wide { ValType::I64 } else { ValType::I32 };
                // (ge_s, le_s, gt_s, add, const) for the loop's width
                let (ge_s, le_s, gt_s, add, konst) =
                    if wide { (0x59, 0x57, 0x55, 0x7C, 0x42) } else { (0x4E, 0x4C, 0x4A, 0x6A, 0x41) };
                let (idx_local, _) = self.alloc_local(Some(loop_variable), ty.clone());
                let (end_local, _) = self.alloc_local(None, ty.clone());
                let (step_local, _) = self.alloc_local(None, ty);

                self.emit_expr_as(&start_e, vt)?;
                self.code.push(0x21);
                write_uleb(&mut self.code, idx_local);

                self.emit_expr_as(&end_e, vt)?;
                self.code.push(0x21);
                write_uleb(&mut self.code, end_local);

                self.emit_expr_as(&step_e, vt)?;
                self.code.push(0x21);
                write_uleb(&mut self.code, step_local);

                let break_depth = self.block_depth;
                self.code.push(0x02); // block $break
                self.code.push(0x40);
                self.block_depth += 1;

                let top_depth = self.block_depth;
                self.code.push(0x03); // loop $top
                self.code.push(0x40);
                self.block_depth += 1;

                // Stop when (step > 0 && idx >= end) || (step < 0 && idx <= end) || step == 0
                // Check: step > 0 ? idx >= end : idx <= end
                self.code.push(0x20);
                write_uleb(&mut self.code, idx_local);
                self.code.push(0x20);
                write_uleb(&mut self.code, end_local);
                self.code.push(ge_s);
                self.code.push(0x20);
                write_uleb(&mut self.code, idx_local);
                self.code.push(0x20);
                write_uleb(&mut self.code, end_local);
                self.code.push(le_s);
                self.code.push(0x20);
                write_uleb(&mut self.code, step_local);
                self.code.push(konst);
                write_sleb(&mut self.code, 0);
                self.code.push(gt_s);
                self.code.push(0x1B); // select
                self.code.push(0x0D); // br_if $break
                write_uleb(&mut self.code, self.block_depth - break_depth - 1);

                let continue_depth = self.block_depth;
                self.code.push(0x02); // block $continue (so `continue` runs step increment)
                self.code.push(0x40);
                self.block_depth += 1;

                self.loop_stack.push(LoopTarget {
                    break_depth,
                    continue_depth,
                });
                self.emit_stmts(body)?;
                self.loop_stack.pop();

                self.block_depth -= 1;
                self.code.push(0x0B); // end $continue

                // idx += step
                self.code.push(0x20);
                write_uleb(&mut self.code, idx_local);
                self.code.push(0x20);
                write_uleb(&mut self.code, step_local);
                self.code.push(add); // idx + step
                self.code.push(0x21);
                write_uleb(&mut self.code, idx_local);

                self.code.push(0x0C); // br $top
                write_uleb(&mut self.code, self.block_depth - top_depth - 1);

                self.block_depth -= 1;
                self.code.push(0x0B); // end $top
                self.block_depth -= 1;
                self.code.push(0x0B); // end $break
                Ok(())
            }
            StatementNode::Break => {
                let target = self
                    .loop_stack
                    .last()
                    .ok_or_else(|| "`break` outside loop".to_string())?;
                self.code.push(0x0C);
                write_uleb(&mut self.code, self.block_depth - target.break_depth - 1);
                Ok(())
            }
            StatementNode::Continue => {
                let target = self
                    .loop_stack
                    .last()
                    .ok_or_else(|| "`continue` outside loop".to_string())?;
                self.code.push(0x0C);
                write_uleb(&mut self.code, self.block_depth - target.continue_depth - 1);
                Ok(())
            }
            StatementNode::Unsafe { body } => self.emit_stmts(body),
            other => Err(format!(
                "statement {:?} is not supported in direct wasm32 emitter",
                std::mem::discriminant(other)
            )),
        }
    }

    fn emit_set_property(
        &mut self,
        obj: &Expr,
        property: &str,
        value: &Expr,
    ) -> Result<(), String> {
        let obj_ty = self.infer_expr_type(obj);
        let BlazeType::Custom(sname) = obj_ty else {
            return Err("field assignment requires a struct instance in wasm32".to_string());
        };
        let (offset, fty) = self
            .module
            .structs
            .get(&sname)
            .and_then(|l| l.fields.get(property))
            .cloned()
            .ok_or_else(|| format!("struct '{sname}' has no field '{property}'"))?;
        let vt = ValType::from_blaze(&fty);
        self.emit_expr_as(obj, ValType::I32)?;
        self.emit_expr_as(value, vt)?;
        emit_blaze_store(&mut self.code, &fty, offset);
        Ok(())
    }

    fn emit_expr_as(&mut self, expr: &Expr, target: ValType) -> Result<(), String> {
        let actual = ValType::from_blaze(&self.infer_expr_type(expr));
        if matches!(actual, ValType::F32 | ValType::F64) && matches!(target, ValType::I32 | ValType::I64) {
            // The VM keeps the float (`n = n / 2` makes `n` a float); cutting
            // it to an integer here printed `20` where the answer is `20.0`.
            return Err("a float used where wasm32 needs an integer; convert it with `as`".to_string());
        }
        self.emit_expr_cast(expr, target)
    }

    /// `emit_expr_as` without its refusal: an explicit `as` may truncate.
    fn emit_expr_cast(&mut self, expr: &Expr, target: ValType) -> Result<(), String> {
        let ty = self.infer_expr_type(expr);
        let actual = ValType::from_blaze(&ty);
        self.emit_expr(expr)?;
        if is_unsigned(&ty) && actual == ValType::I32 && target == ValType::I64 {
            self.code.push(0xAD); // i64.extend_i32_u: a u32 is never negative
        } else if is_unsigned(&ty) && target == ValType::F64 && actual != ValType::F64 {
            self.code.push(if actual == ValType::I32 { 0xB8 } else { 0xBA }); // f64.convert_*_u
        } else {
            emit_convert(&mut self.code, actual, target);
        }
        Ok(())
    }

    /// The integer type a `range(...)` loop counts in: its non-literal
    /// bounds' common type, or plain `int` when all are literals. A u32
    /// bound counts as `int`, since the loop's tests are signed.
    fn range_type(&self, bounds: &[&Expr]) -> Result<BlazeType, String> {
        let mut ty: Option<BlazeType> = None;
        for e in bounds {
            if int_literal(e).is_none() {
                let t = self.infer_expr_type(e);
                ty = Some(match ty {
                    None => t,
                    Some(p) => promote_arith(&p, &t),
                });
            }
        }
        let mut ty = ty.unwrap_or(BlazeType::Int);
        if bounds.iter().any(|e| int_literal(e).is_some_and(|v| !literal_fits(v, &ty))) {
            ty = promote_arith(&ty, &BlazeType::Int);
        }
        if is_unsigned(&ty) && ty != BlazeType::U64 {
            ty = BlazeType::Int;
        }
        if int_range(&ty).is_none() || ty == BlazeType::U64 {
            return Err(format!("range() over {} is not supported on wasm32", ty.render()));
        }
        Ok(ty)
    }

    /// The one type an `and`/`or` value can have: both operands' type, or a
    /// fixed-width integer's when the other side is a literal that fits it.
    /// `None` where the result could be either of two types.
    fn and_or_type(&self, left: &Expr, right: &Expr) -> Option<BlazeType> {
        let lt = self.infer_expr_type(left);
        let rt = self.infer_expr_type(right);
        if matches!(lt, BlazeType::Nil) {
            return None; // a nil call leaves no value to give back
        }
        if lt == rt {
            return Some(lt);
        }
        let t = self.operand_type(left, right);
        let literal_side = if t == lt { right } else { left };
        ((t == lt || t == rt) && int_literal(literal_side).is_some()).then_some(t)
    }

    /// The type two operands meet at. An integer literal takes the type of
    /// a fixed-width integer beside it when it fits there, so `x + 1` on an
    /// `i32` stays `i32`; otherwise `promote_arith` decides.
    fn operand_type(&self, left: &Expr, right: &Expr) -> BlazeType {
        let lt = self.infer_expr_type(left);
        let rt = self.infer_expr_type(right);
        if let Some(v) = int_literal(left) {
            if literal_fits(v, &rt) {
                return rt;
            }
        }
        if let Some(v) = int_literal(right) {
            if literal_fits(v, &lt) {
                return lt;
            }
        }
        promote_arith(&lt, &rt)
    }

    /// Leave an i32 0/1 saying whether `expr` is truthy. Converting the
    /// value to i32 instead cut an i64 to its low half (`2**32` was false)
    /// and took a string's address (`""` was true).
    fn emit_truthy(&mut self, expr: &Expr) -> Result<(), String> {
        // In a condition only truthiness matters, so `and`/`or` short-circuit
        // on each side's truthiness whatever their types.
        if let Expr::BinaryOp { left, operator: op @ (Operator::And | Operator::Or), right } = expr {
            self.emit_truthy(left)?;
            self.code.push(0x04); // if (result i32)
            self.code.push(ValType::I32.byte());
            self.block_depth += 1;
            if matches!(op, Operator::And) {
                self.emit_truthy(right)?;
                self.code.push(0x05);
                self.code.push(0x41);
                write_sleb(&mut self.code, 0);
            } else {
                self.code.push(0x41);
                write_sleb(&mut self.code, 1);
                self.code.push(0x05);
                self.emit_truthy(right)?;
            }
            self.block_depth -= 1;
            self.code.push(0x0B);
            return Ok(());
        }
        let ty = self.infer_expr_type(expr);
        self.emit_expr(expr)?;
        if matches!(ty, BlazeType::Nil) {
            // A call returning nil leaves nothing; nil is falsy.
            self.code.push(0x41);
            write_sleb(&mut self.code, 0);
            return Ok(());
        }
        self.emit_truthy_top(&ty);
        Ok(())
    }

    /// Replace a value of type `ty` on the stack with its truthiness (i32 0/1).
    fn emit_truthy_top(&mut self, ty: &BlazeType) {
        match ValType::from_blaze(ty) {
            _ if matches!(ty, BlazeType::Str) => {
                self.code.push(0x10);
                write_uleb(&mut self.code, self.module.strlen_idx);
                self.code.push(0x41);
                write_sleb(&mut self.code, 0);
                self.code.push(0x47); // i32.ne
            }
            ValType::I64 => {
                self.code.push(0x50); // i64.eqz
                self.code.push(0x45); // i32.eqz
            }
            ValType::F64 => {
                self.code.push(0x44);
                self.code.extend_from_slice(&0f64.to_le_bytes());
                self.code.push(0x62); // f64.ne (NaN is truthy, as in Python)
            }
            ValType::F32 => {
                self.code.push(0x43);
                self.code.extend_from_slice(&0f32.to_le_bytes());
                self.code.push(0x5C); // f32.ne
            }
            ValType::I32 => {
                self.code.push(0x41);
                write_sleb(&mut self.code, 0);
                self.code.push(0x47); // i32.ne
            }
        }
    }

    fn emit_expr(&mut self, expr: &Expr) -> Result<(), String> {
        match expr {
            Expr::Int(v) => {
                // A literal is a plain `int` (i64); `operand_type` lets it
                // take a fixed-width neighbour's type, and `emit_expr_as`
                // narrows it there. It used to be cut to 32 bits.
                self.code.push(0x42); // i64.const
                write_sleb(&mut self.code, *v);
                Ok(())
            }
            Expr::BigInt(s) => {
                let val: i64 = s.parse().map_err(|_| {
                    format!("integer literal {s} does not fit in 64 bits on wasm32")
                })?;
                self.code.push(0x42); // i64.const
                write_sleb(&mut self.code, val);
                Ok(())
            }
            Expr::Float(v) => {
                self.code.push(0x44); // f64.const
                self.code.extend_from_slice(&v.to_le_bytes());
                Ok(())
            }
            Expr::Bool(b) => {
                self.code.push(0x41);
                write_sleb(&mut self.code, i64::from(*b));
                Ok(())
            }
            Expr::Nil => {
                self.code.push(0x41);
                write_sleb(&mut self.code, 0);
                Ok(())
            }
            Expr::String(s) => {
                let ptr = self.module.intern_string(s);
                self.code.push(0x41);
                write_sleb(&mut self.code, ptr as i64);
                Ok(())
            }
            Expr::Variable(name) => {
                if let Some(&(idx, _, _)) = self.locals.get(name) {
                    self.code.push(0x20); // local.get
                    write_uleb(&mut self.code, idx);
                    Ok(())
                } else if let Some(g) = self.module.globals.get(name) {
                    self.code.push(0x23); // global.get
                    write_uleb(&mut self.code, g.idx);
                    Ok(())
                } else if self.module.func_indices.contains_key(name) {
                    // Passing a handler function name (e.g. `web.on_event("#btn", "click", on_click)`)
                    let ptr = self.module.intern_string(name);
                    self.code.push(0x41);
                    write_sleb(&mut self.code, ptr as i64);
                    Ok(())
                } else {
                    Err(format!("undefined identifier '{name}' in wasm32 function"))
                }
            }
            Expr::Cast { value, ty } => {
                let target = ValType::from_blaze(ty);
                self.emit_expr_cast(value, target)
            }
            Expr::UnaryOp { operator, operand } => {
                let op_ty = self.infer_expr_type(operand);
                let vt = ValType::from_blaze(&op_ty);
                match operator {
                    Operator::Not => {
                        self.emit_truthy(operand)?;
                        self.code.push(0x45); // i32.eqz
                    }
                    Operator::Neg if int_range(&op_ty).is_some() => {
                        emit_zero_const(&mut self.code, vt);
                        self.emit_expr_as(operand, vt)?;
                        self.emit_checked_arith(&Operator::Sub, &op_ty)?;
                    }
                    Operator::Neg => match vt {
                        ValType::I32 => {
                            self.code.push(0x41);
                            write_sleb(&mut self.code, 0);
                            self.emit_expr_as(operand, ValType::I32)?;
                            self.code.push(0x6B); // i32.sub
                        }
                        ValType::I64 => {
                            self.code.push(0x42);
                            write_sleb(&mut self.code, 0);
                            self.emit_expr_as(operand, ValType::I64)?;
                            self.code.push(0x7D); // i64.sub
                        }
                        ValType::F32 => {
                            self.emit_expr_as(operand, ValType::F32)?;
                            self.code.push(0x8C); // f32.neg
                        }
                        ValType::F64 => {
                            self.emit_expr_as(operand, ValType::F64)?;
                            self.code.push(0x9A); // f64.neg
                        }
                    },
                    Operator::BitNot => {
                        self.emit_expr_as(operand, vt)?;
                        match vt {
                            ValType::I64 => {
                                self.code.push(0x42);
                                write_sleb(&mut self.code, -1);
                                self.code.push(0x85); // i64.xor
                            }
                            _ => {
                                self.code.push(0x41);
                                write_sleb(&mut self.code, -1);
                                self.code.push(0x73); // i32.xor
                            }
                        }
                    }
                    _ => return Err(format!("unsupported unary operator {:?} in wasm32", operator)),
                }
                Ok(())
            }
            Expr::BinaryOp { left, operator, right } => self.emit_binary(left, operator, right),
            Expr::Compare { first, rest } => {
                if rest.is_empty() {
                    return self.emit_expr(first);
                }
                // Each middle operand is emitted twice (once on each side), so
                // it must be one that cannot have an effect.
                for (_, mid) in &rest[..rest.len() - 1] {
                    if !matches!(mid, Expr::Variable(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_)) {
                        return Err(
                            "a chained comparison with a computed middle operand is not supported on wasm32"
                                .to_string(),
                        );
                    }
                }
                let mut acc: Option<Expr> = None;
                let mut prev = first.as_ref().clone();
                for (op, next) in rest {
                    let pair = Expr::BinaryOp {
                        left: Box::new(prev),
                        operator: op.clone(),
                        right: Box::new(next.clone()),
                    };
                    acc = Some(match acc {
                        None => pair,
                        Some(a) => Expr::BinaryOp {
                            left: Box::new(a),
                            operator: Operator::And,
                            right: Box::new(pair),
                        },
                    });
                    prev = next.clone();
                }
                self.emit_expr(&acc.unwrap())
            }
            Expr::Conditional { condition, then_val, else_val } => {
                let res_ty = ValType::from_blaze(&self.infer_expr_type(then_val));
                self.emit_truthy(condition)?;
                self.code.push(0x04); // if res_ty
                self.code.push(res_ty.byte());
                self.block_depth += 1;
                self.emit_expr_as(then_val, res_ty)?;
                self.code.push(0x05); // else
                self.emit_expr_as(else_val, res_ty)?;
                self.block_depth -= 1;
                self.code.push(0x0B); // end
                Ok(())
            }
            Expr::PropertyAccess { obj, property } => {
                if let Expr::Variable(ename) = &**obj {
                    if let Some(variants) = self.module.enums.get(ename) {
                        if let Some(&tag) = variants.get(property) {
                            self.code.push(0x41);
                            write_sleb(&mut self.code, tag as i64);
                            return Ok(());
                        }
                    }
                }
                let obj_ty = self.infer_expr_type(obj);
                let BlazeType::Custom(sname) = obj_ty else {
                    return Err("property access requires struct or enum in wasm32".to_string());
                };
                let (offset, fty) = self
                    .module
                    .structs
                    .get(&sname)
                    .and_then(|l| l.fields.get(property))
                    .cloned()
                    .ok_or_else(|| format!("struct '{sname}' has no field '{property}'"))?;
                self.emit_expr_as(obj, ValType::I32)?;
                emit_blaze_load(&mut self.code, &fty, offset);
                Ok(())
            }
            Expr::Index { array, index } => {
                let elem_ty = match self.infer_expr_type(array) {
                    BlazeType::Array(inner, _)
                    | BlazeType::Slice(inner)
                    | BlazeType::Ptr { inner, .. } => *inner,
                    BlazeType::Str => BlazeType::U8,
                    _ => BlazeType::I32,
                };
                let esz = blaze_field_size(&elem_ty);
                self.emit_expr_as(array, ValType::I32)?;
                self.emit_expr_as(index, ValType::I32)?;
                if esz > 1 {
                    self.code.push(0x41);
                    write_sleb(&mut self.code, esz as i64);
                    self.code.push(0x6C); // i32.mul
                }
                self.code.push(0x6A); // i32.add
                emit_blaze_load(&mut self.code, &elem_ty, 0);
                Ok(())
            }
            Expr::Instantiate { class_name, arguments, .. } => {
                self.emit_struct_init(class_name, arguments)
            }
            Expr::Call { callee, arguments, keywords } => {
                if !keywords.is_empty() {
                    // Dropping them would call with the wrong arguments (or
                    // print with the wrong `end`) and look like it worked.
                    return Err("keyword arguments are not supported on wasm32".to_string());
                }
                self.emit_call(callee, arguments)
            }
            other => Err(format!(
                "expression {:?} is not supported in direct wasm32 emitter",
                std::mem::discriminant(other)
            )),
        }
    }

    fn emit_struct_init(&mut self, name: &str, args: &[Expr]) -> Result<(), String> {
        let layout = self
            .module
            .structs
            .get(name)
            .cloned()
            .ok_or_else(|| format!("unknown struct '{name}' in wasm32"))?;
        let (ptr_local, _) = self.alloc_local(None, BlazeType::I32);
        self.code.push(0x41);
        write_sleb(&mut self.code, layout.size as i64);
        self.code.push(0x10); // call $__blaze_alloc
        write_uleb(&mut self.code, self.module.alloc_idx);
        self.code.push(0x21); // local.set ptr
        write_uleb(&mut self.code, ptr_local);

        for (i, (_, offset, fty)) in layout.ordered_fields.iter().enumerate() {
            let vt = ValType::from_blaze(fty);
            self.code.push(0x20);
            write_uleb(&mut self.code, ptr_local);
            if let Some(arg) = args.get(i) {
                self.emit_expr_as(arg, vt)?;
            } else {
                emit_zero_const(&mut self.code, vt);
            }
            emit_blaze_store(&mut self.code, fty, *offset);
        }

        self.code.push(0x20); // leave struct ptr on stack
        write_uleb(&mut self.code, ptr_local);
        Ok(())
    }

    /// `print(a, b, ...)`. Every argument is evaluated into a temporary
    /// first, then the pieces are written, so a call among the arguments
    /// that prints does so before this line, as in Python. Each piece goes
    /// to a host import chosen by its type; `print_end` emits the line.
    fn emit_print(&mut self, args: &[Expr]) -> Result<(), String> {
        let mut pieces: Vec<(Option<u32>, &'static str)> = Vec::new();
        for arg in args {
            if matches!(arg, Expr::Nil) {
                pieces.push((None, "print_nil"));
                continue;
            }
            let ty = self.infer_expr_type(arg);
            let import = print_import_for(&ty).ok_or_else(|| {
                format!("print of a {} value is not supported on wasm32", ty.render())
            })?;
            let vt = ValType::from_blaze(&ty);
            self.emit_expr_as(arg, vt)?;
            let (tmp, _) = self.alloc_local(None, ty);
            self.code.push(0x21); // local.set
            write_uleb(&mut self.code, tmp);
            pieces.push((Some(tmp), import));
        }
        for (i, (tmp, import)) in pieces.iter().enumerate() {
            if i > 0 {
                self.call_web("print_sep");
            }
            if let Some(t) = tmp {
                self.code.push(0x20); // local.get
                write_uleb(&mut self.code, *t);
            }
            self.call_web(import);
        }
        // Like any call returning nil, leaves nothing on the stack.
        self.call_web("print_end");
        Ok(())
    }

    fn call_web(&mut self, name: &str) {
        let idx = self.module.web_imports_used[name];
        self.code.push(0x10);
        write_uleb(&mut self.code, idx);
    }

    fn emit_call(&mut self, callee: &Expr, args: &[Expr]) -> Result<(), String> {
        match callee {
            Expr::Variable(name) => {
                // Builtin string/scalar helpers
                if name == "len" && args.len() == 1 {
                    if let BlazeType::Array(_, n) = self.infer_expr_type(&args[0]) {
                        self.code.push(0x41);
                        write_sleb(&mut self.code, n as i64);
                        return Ok(());
                    }
                    self.emit_expr_as(&args[0], ValType::I32)?;
                    self.code.push(0x10);
                    write_uleb(&mut self.code, self.module.strlen_idx);
                    return Ok(());
                }
                if name == "str_contains" && args.len() == 2 {
                    self.emit_expr_as(&args[0], ValType::I32)?;
                    self.emit_expr_as(&args[1], ValType::I32)?;
                    self.code.push(0x10);
                    write_uleb(&mut self.code, self.module.strcontains_idx);
                    return Ok(());
                }
                if name == "print" {
                    return self.emit_print(args);
                }
                if self.module.structs.contains_key(name) {
                    return self.emit_struct_init(name, args);
                }
                let fidx = *self
                    .module
                    .func_indices
                    .get(name)
                    .ok_or_else(|| format!("undefined function '{name}' in wasm32"))?;
                let param_tys = self
                    .module
                    .func_sigs
                    .get(name)
                    .map(|(ps, _)| ps.clone())
                    .unwrap_or_default();
                for (i, arg) in args.iter().enumerate() {
                    let pt = param_tys.get(i).map(ValType::from_blaze).unwrap_or(ValType::I32);
                    self.emit_expr_as(arg, pt)?;
                }
                self.code.push(0x10); // call
                write_uleb(&mut self.code, fidx);
                Ok(())
            }
            Expr::PropertyAccess { obj, property } => {
                if matches!(&**obj, Expr::Variable(m) if m == "web") {
                    let binding = lookup_web_binding(property).ok_or_else(|| {
                        format!("unknown web binding 'web.{property}'")
                    })?;
                    let fidx = self.module.web_imports_used[property];
                    for (i, arg) in args.iter().enumerate() {
                        let vt = binding.params.get(i).copied().unwrap_or(ValType::I32);
                        self.emit_expr_as(arg, vt)?;
                    }
                    self.code.push(0x10);
                    write_uleb(&mut self.code, fidx);
                    return Ok(());
                }
                if let BlazeType::Custom(sname) = self.infer_expr_type(obj) {
                    let mangled = format!("{sname}__{property}");
                    if let Some(&fidx) = self.module.func_indices.get(&mangled) {
                        let param_tys = self
                            .module
                            .func_sigs
                            .get(&mangled)
                            .map(|(ps, _)| ps.clone())
                            .unwrap_or_default();
                        self.emit_expr_as(obj, ValType::I32)?;
                        for (i, arg) in args.iter().enumerate() {
                            let pt = param_tys
                                .get(i + 1)
                                .map(ValType::from_blaze)
                                .unwrap_or(ValType::I32);
                            self.emit_expr_as(arg, pt)?;
                        }
                        self.code.push(0x10);
                        write_uleb(&mut self.code, fidx);
                        return Ok(());
                    }
                }
                Err(format!("unsupported method call '.{property}' in wasm32"))
            }
            _ => Err("indirect call expressions are not supported in wasm32".to_string()),
        }
    }

    /// Integer `+ - *` with both operands on the stack, raising
    /// `Integer overflow on '+'` (C's message) where the result leaves the
    /// type's range, instead of wrapping. Types narrower than 64 bits are
    /// computed in i64 and range-checked; 64-bit ones test the wrapped result.
    fn emit_checked_arith(&mut self, op: &Operator, ty: &BlazeType) -> Result<(), String> {
        let (lo, hi) = int_range(ty).expect("checked arithmetic on an integer type");
        let unsigned = is_unsigned(ty);
        let narrow = ValType::from_blaze(ty) == ValType::I32;
        let wty = if narrow { BlazeType::I64 } else { ty.clone() };
        let (a, _) = self.alloc_local(None, wty.clone());
        let (b, _) = self.alloc_local(None, wty.clone());
        let (r, _) = self.alloc_local(None, wty);
        let get = |code: &mut Vec<u8>, l: u32| {
            code.push(0x20);
            write_uleb(code, l);
        };
        let set = |code: &mut Vec<u8>, l: u32| {
            code.push(0x21);
            write_uleb(code, l);
        };
        let i64c = |code: &mut Vec<u8>, v: i64| {
            code.push(0x42);
            write_sleb(code, v);
        };
        if narrow {
            let extend = if unsigned { 0xAD } else { 0xAC };
            self.code.push(extend);
            set(&mut self.code, b);
            self.code.push(extend);
        } else {
            set(&mut self.code, b);
        }
        set(&mut self.code, a);
        get(&mut self.code, a);
        get(&mut self.code, b);
        self.code.push(match op {
            Operator::Add => 0x7C,
            Operator::Sub => 0x7D,
            _ => 0x7E,
        });
        set(&mut self.code, r);

        // Leave an i32 "overflowed" flag.
        if narrow {
            // r < lo || r > hi, exact in i64 for every type below 64 bits
            get(&mut self.code, r);
            i64c(&mut self.code, lo as i64);
            self.code.push(0x53); // i64.lt_s
            get(&mut self.code, r);
            i64c(&mut self.code, hi as i64);
            self.code.push(0x55); // i64.gt_s
            self.code.push(0x72); // i32.or
        } else if unsigned {
            match op {
                Operator::Add => {
                    get(&mut self.code, r);
                    get(&mut self.code, a);
                    self.code.push(0x54); // r <u a
                }
                Operator::Sub => {
                    get(&mut self.code, a);
                    get(&mut self.code, b);
                    self.code.push(0x54); // a <u b
                }
                _ => {
                    // a != 0 && r /u a != b (divisor 1 when a == 0)
                    get(&mut self.code, a);
                    self.code.push(0x50);
                    self.code.push(0x45); // a != 0
                    get(&mut self.code, r);
                    i64c(&mut self.code, 1);
                    get(&mut self.code, a);
                    get(&mut self.code, a);
                    self.code.push(0x50); // a == 0
                    self.code.push(0x1B); // select
                    self.code.push(0x80); // i64.div_u
                    get(&mut self.code, b);
                    self.code.push(0x52); // !=
                    self.code.push(0x71); // i32.and
                }
            }
        } else {
            match op {
                Operator::Add | Operator::Sub => {
                    // add: ((a ^ r) & (b ^ r)) < 0;  sub: ((a ^ b) & (a ^ r)) < 0
                    get(&mut self.code, a);
                    if matches!(op, Operator::Add) {
                        get(&mut self.code, r);
                        self.code.push(0x85);
                        get(&mut self.code, b);
                        get(&mut self.code, r);
                    } else {
                        get(&mut self.code, b);
                        self.code.push(0x85);
                        get(&mut self.code, a);
                        get(&mut self.code, r);
                    }
                    self.code.push(0x85); // i64.xor
                    self.code.push(0x83); // i64.and
                    i64c(&mut self.code, 0);
                    self.code.push(0x53); // i64.lt_s
                }
                _ => {
                    // special = a == -1 && b == MIN (the one case r / a traps)
                    // overflow = special || (a != 0 && r / a != b), dividing
                    // by 1 instead wherever a == 0 or special.
                    let (sp, _) = self.alloc_local(None, BlazeType::I32);
                    get(&mut self.code, a);
                    i64c(&mut self.code, -1);
                    self.code.push(0x51);
                    get(&mut self.code, b);
                    i64c(&mut self.code, i64::MIN);
                    self.code.push(0x51);
                    self.code.push(0x71); // i32.and
                    self.code.push(0x22); // local.tee special
                    write_uleb(&mut self.code, sp);
                    get(&mut self.code, a);
                    self.code.push(0x50);
                    self.code.push(0x45); // a != 0
                    get(&mut self.code, r);
                    i64c(&mut self.code, 1);
                    get(&mut self.code, a);
                    get(&mut self.code, a);
                    self.code.push(0x50); // a == 0
                    get(&mut self.code, sp);
                    self.code.push(0x72); // i32.or
                    self.code.push(0x1B); // select
                    self.code.push(0x7F); // i64.div_s
                    get(&mut self.code, b);
                    self.code.push(0x52); // !=
                    self.code.push(0x71); // i32.and
                    self.code.push(0x72); // i32.or special
                }
            }
        }
        let sym = match op {
            Operator::Add => "+",
            Operator::Sub => "-",
            _ => "*",
        };
        self.emit_raise_if(&format!("Integer overflow on '{sym}'"));
        get(&mut self.code, r);
        if narrow {
            self.code.push(0xA7); // i32.wrap_i64: in range, so exact
        }
        Ok(())
    }

    /// `<<` and `>>` with both operands on the stack, by Python's rules
    /// rather than WebAssembly's (which takes the count mod 64): a negative
    /// count raises, `<<` raises where bits would be lost (`0 << n` is 0),
    /// and `>>` by 64 or more gives 0, or -1 for a negative signed value.
    /// Computed in i64; a narrower type is range-checked after a `<<`.
    fn emit_checked_shift(&mut self, op: &Operator, ty: &BlazeType) -> Result<(), String> {
        let (lo, hi) = int_range(ty).expect("shift on an integer type");
        let unsigned = is_unsigned(ty);
        let narrow = ValType::from_blaze(ty) == ValType::I32;
        let (a, _) = self.alloc_local(None, BlazeType::I64);
        let (n, _) = self.alloc_local(None, BlazeType::I64);
        let (r, _) = self.alloc_local(None, BlazeType::I64);
        let get = |code: &mut Vec<u8>, l: u32| {
            code.push(0x20);
            write_uleb(code, l);
        };
        let set = |code: &mut Vec<u8>, l: u32| {
            code.push(0x21);
            write_uleb(code, l);
        };
        let i64c = |code: &mut Vec<u8>, v: i64| {
            code.push(0x42);
            write_sleb(code, v);
        };
        let shr = if unsigned { 0x88 } else { 0x87 };
        if narrow {
            let extend = if unsigned { 0xAD } else { 0xAC };
            self.code.push(extend);
            set(&mut self.code, n);
            self.code.push(extend);
        } else {
            set(&mut self.code, n);
        }
        set(&mut self.code, a);
        if !unsigned {
            get(&mut self.code, n);
            i64c(&mut self.code, 0);
            self.code.push(0x53); // n < 0
            self.emit_raise_if("negative shift count");
        }
        if matches!(op, Operator::Shl) {
            get(&mut self.code, a);
            get(&mut self.code, n);
            self.code.push(0x86); // i64.shl (count mod 64)
            set(&mut self.code, r);
            // a != 0 && (n >=u 64 || (r >> n) != a)
            get(&mut self.code, a);
            self.code.push(0x50);
            self.code.push(0x45); // a != 0
            get(&mut self.code, n);
            i64c(&mut self.code, 64);
            self.code.push(0x5A); // i64.ge_u
            get(&mut self.code, r);
            get(&mut self.code, n);
            self.code.push(shr);
            get(&mut self.code, a);
            self.code.push(0x52); // !=
            self.code.push(0x72); // i32.or
            self.code.push(0x71); // i32.and
            if narrow {
                get(&mut self.code, r);
                i64c(&mut self.code, lo as i64);
                self.code.push(0x53);
                self.code.push(0x72);
                get(&mut self.code, r);
                i64c(&mut self.code, hi as i64);
                self.code.push(0x55);
                self.code.push(0x72);
            }
            self.emit_raise_if("Integer overflow on '<<'");
        } else if unsigned {
            // n >=u 64 ? 0 : a >>u n
            get(&mut self.code, a);
            get(&mut self.code, n);
            self.code.push(0x88);
            i64c(&mut self.code, 0);
            get(&mut self.code, n);
            i64c(&mut self.code, 64);
            self.code.push(0x54); // n <u 64
            self.code.push(0x1B); // select
            set(&mut self.code, r);
        } else {
            // a >>s min(n, 63): every bit past 63 is the sign
            get(&mut self.code, a);
            get(&mut self.code, n);
            i64c(&mut self.code, 63);
            get(&mut self.code, n);
            i64c(&mut self.code, 64);
            self.code.push(0x54); // n <u 64
            self.code.push(0x1B); // select
            self.code.push(0x87); // i64.shr_s
            set(&mut self.code, r);
        }
        get(&mut self.code, r);
        if narrow {
            self.code.push(0xA7); // i32.wrap_i64: in range, so exact
        }
        Ok(())
    }

    /// With an i32 flag on the stack: if it is set, raise `message` -- its
    /// address goes in the error slot and the module traps.
    fn emit_raise_if(&mut self, message: &str) {
        let ptr = self.module.intern_string(message);
        let slot = self.module.error_slot();
        self.code.push(0x04); // if
        self.code.push(0x40);
        self.block_depth += 1;
        self.code.push(0x41);
        write_sleb(&mut self.code, slot as i64);
        self.code.push(0x41);
        write_sleb(&mut self.code, ptr as i64);
        self.code.push(0x36); // i32.store
        self.code.push(0x02);
        write_uleb(&mut self.code, 0);
        self.code.push(0x00); // unreachable: the trap is the raise
        self.block_depth -= 1;
        self.code.push(0x0B);
    }

    /// Signed `//` and `%` with both operands on the stack. WebAssembly's
    /// `div_s`/`rem_s` truncate toward zero; Python floors, so the remainder
    /// takes the divisor's sign. Where the truncated remainder is non-zero
    /// and its sign differs from the divisor's, the quotient is one less and
    /// the remainder is one divisor more. Branch-free: the condition is an
    /// i32 0/1 used as a number. A zero divisor traps, as `div_s` does.
    fn emit_floor_div_mod(&mut self, op: &Operator, vt: ValType, ty: &BlazeType) -> Result<(), String> {
        let wide = matches!(vt, ValType::I64);
        let (div_s, rem_s, ne, xor, lt_s, sub, add, mul, konst) = if wide {
            (0x7F, 0x81, 0x52, 0x85, 0x53, 0x7D, 0x7C, 0x7E, 0x42)
        } else {
            (0x6D, 0x6F, 0x47, 0x73, 0x48, 0x6B, 0x6A, 0x6C, 0x41)
        };
        let (a, _) = self.alloc_local(None, ty.clone());
        let (b, _) = self.alloc_local(None, ty.clone());
        let (r, _) = self.alloc_local(None, ty.clone());
        let get = |code: &mut Vec<u8>, l: u32| {
            code.push(0x20);
            write_uleb(code, l);
        };
        self.code.push(0x21); // local.set b
        write_uleb(&mut self.code, b);
        self.code.push(0x21); // local.set a
        write_uleb(&mut self.code, a);
        let floor = matches!(op, Operator::FloorDiv);
        if floor {
            get(&mut self.code, a);
            get(&mut self.code, b);
            self.code.push(div_s);
        }
        // r = a rem b
        get(&mut self.code, a);
        get(&mut self.code, b);
        self.code.push(rem_s);
        self.code.push(0x22); // local.tee r
        write_uleb(&mut self.code, r);
        // r != 0
        self.code.push(konst);
        write_sleb(&mut self.code, 0);
        self.code.push(ne);
        // (r ^ b) < 0
        get(&mut self.code, r);
        get(&mut self.code, b);
        self.code.push(xor);
        self.code.push(konst);
        write_sleb(&mut self.code, 0);
        self.code.push(lt_s);
        self.code.push(0x71); // i32.and -> fix-up needed (0 or 1)
        if wide {
            self.code.push(0xAD); // i64.extend_i32_u
        }
        if floor {
            self.code.push(sub); // q - fix
        } else {
            get(&mut self.code, b);
            self.code.push(mul); // fix * b
            let (fix, _) = self.alloc_local(None, ty.clone());
            self.code.push(0x21);
            write_uleb(&mut self.code, fix);
            get(&mut self.code, r);
            get(&mut self.code, fix);
            self.code.push(add); // r + fix * b
        }
        Ok(())
    }

    fn emit_binary(&mut self, left: &Expr, op: &Operator, right: &Expr) -> Result<(), String> {
        let lt = self.infer_expr_type(left);
        let rt = self.infer_expr_type(right);

        // Structural string equality (`==` / `!=`).
        if matches!(lt, BlazeType::Str)
            && matches!(rt, BlazeType::Str)
            && matches!(op, Operator::Eq | Operator::NotEq)
        {
            self.emit_expr_as(left, ValType::I32)?;
            self.emit_expr_as(right, ValType::I32)?;
            self.code.push(0x10);
            write_uleb(&mut self.code, self.module.streq_idx);
            if matches!(op, Operator::NotEq) {
                self.code.push(0x45); // i32.eqz
            }
            return Ok(());
        }

        // `and` / `or` as values give back an operand, as in Python. Two
        // bools short-circuit to a bool; two operands of one type give the
        // deciding operand; anything else (`x and nil`) has no wasm32 type.
        if matches!(op, Operator::And | Operator::Or) {
            let Some(ty) = self.and_or_type(left, right) else {
                return Err(format!(
                    "`{}` between a {} and a {} is not supported on wasm32",
                    if matches!(op, Operator::And) { "and" } else { "or" },
                    lt.render(),
                    rt.render()
                ));
            };
            let vt = ValType::from_blaze(&ty);
            let (tmp, _) = self.alloc_local(None, ty.clone());
            self.emit_expr_as(left, vt)?;
            self.code.push(0x22); // local.tee
            write_uleb(&mut self.code, tmp);
            self.emit_truthy_top(&ty);
            self.code.push(0x04); // if (result vt)
            self.code.push(vt.byte());
            self.block_depth += 1;
            if matches!(op, Operator::And) {
                self.emit_expr_as(right, vt)?;
                self.code.push(0x05);
                self.code.push(0x20);
                write_uleb(&mut self.code, tmp);
            } else {
                self.code.push(0x20);
                write_uleb(&mut self.code, tmp);
                self.code.push(0x05);
                self.emit_expr_as(right, vt)?;
            }
            self.block_depth -= 1;
            self.code.push(0x0B);
            return Ok(());
        }

        // A string operand means its address to every operator below.
        if matches!(lt, BlazeType::Str) || matches!(rt, BlazeType::Str) {
            return Err(format!(
                "operator {} on a {} and a {} is not supported on wasm32",
                render_operator(op),
                lt.render(),
                rt.render()
            ));
        }

        let common_blaze = if matches!(op, Operator::Div) {
            BlazeType::F64
        } else {
            self.operand_type(left, right)
        };
        let vt = ValType::from_blaze(&common_blaze);
        let unsigned = is_unsigned(&common_blaze);

        self.emit_expr_as(left, vt)?;
        self.emit_expr_as(right, vt)?;

        if matches!(op, Operator::FloorDiv | Operator::Mod)
            && !unsigned
            && matches!(vt, ValType::I32 | ValType::I64)
        {
            return self.emit_floor_div_mod(op, vt, &common_blaze);
        }
        if matches!(op, Operator::Add | Operator::Sub | Operator::Mul) && int_range(&common_blaze).is_some() {
            return self.emit_checked_arith(op, &common_blaze);
        }
        if matches!(op, Operator::Shl | Operator::Shr) && int_range(&common_blaze).is_some() {
            return self.emit_checked_shift(op, &common_blaze);
        }

        let opcode: u8 = match (vt, op, unsigned) {
            // I32 arithmetic & bitwise
            (ValType::I32, Operator::Add, _) => 0x6A,
            (ValType::I32, Operator::Sub, _) => 0x6B,
            (ValType::I32, Operator::Mul, _) => 0x6C,
            (ValType::I32, Operator::FloorDiv, false) => 0x6D,
            (ValType::I32, Operator::FloorDiv, true) => 0x6E,
            (ValType::I32, Operator::Mod, false) => 0x6F,
            (ValType::I32, Operator::Mod, true) => 0x70,
            (ValType::I32, Operator::BitAnd, _) => 0x71,
            (ValType::I32, Operator::BitOr, _) => 0x72,
            (ValType::I32, Operator::BitXor, _) => 0x73,
            (ValType::I32, Operator::Shl, _) => 0x74,
            (ValType::I32, Operator::Shr, false) => 0x75,
            (ValType::I32, Operator::Shr, true) => 0x76,
            // I32 comparisons
            (ValType::I32, Operator::Eq, _) => 0x46,
            (ValType::I32, Operator::NotEq, _) => 0x47,
            (ValType::I32, Operator::Lt, false) => 0x48,
            (ValType::I32, Operator::Lt, true) => 0x49,
            (ValType::I32, Operator::Gt, false) => 0x4A,
            (ValType::I32, Operator::Gt, true) => 0x4B,
            (ValType::I32, Operator::LessEq, false) => 0x4C,
            (ValType::I32, Operator::LessEq, true) => 0x4D,
            (ValType::I32, Operator::GreaterEq, false) => 0x4E,
            (ValType::I32, Operator::GreaterEq, true) => 0x4F,

            // I64 arithmetic & bitwise
            (ValType::I64, Operator::Add, _) => 0x7C,
            (ValType::I64, Operator::Sub, _) => 0x7D,
            (ValType::I64, Operator::Mul, _) => 0x7E,
            (ValType::I64, Operator::FloorDiv, false) => 0x7F,
            (ValType::I64, Operator::FloorDiv, true) => 0x80,
            (ValType::I64, Operator::Mod, false) => 0x81,
            (ValType::I64, Operator::Mod, true) => 0x82,
            (ValType::I64, Operator::BitAnd, _) => 0x83,
            (ValType::I64, Operator::BitOr, _) => 0x84,
            (ValType::I64, Operator::BitXor, _) => 0x85,
            (ValType::I64, Operator::Shl, _) => 0x86,
            (ValType::I64, Operator::Shr, false) => 0x87,
            (ValType::I64, Operator::Shr, true) => 0x88,
            // I64 comparisons
            (ValType::I64, Operator::Eq, _) => 0x51,
            (ValType::I64, Operator::NotEq, _) => 0x52,
            (ValType::I64, Operator::Lt, false) => 0x53,
            (ValType::I64, Operator::Lt, true) => 0x54,
            (ValType::I64, Operator::Gt, false) => 0x55,
            (ValType::I64, Operator::Gt, true) => 0x56,
            (ValType::I64, Operator::LessEq, false) => 0x57,
            (ValType::I64, Operator::LessEq, true) => 0x58,
            (ValType::I64, Operator::GreaterEq, false) => 0x59,
            (ValType::I64, Operator::GreaterEq, true) => 0x5A,

            // F32
            (ValType::F32, Operator::Add, _) => 0x92,
            (ValType::F32, Operator::Sub, _) => 0x93,
            (ValType::F32, Operator::Mul, _) => 0x94,
            (ValType::F32, Operator::Div, _) => 0x95,
            (ValType::F32, Operator::Eq, _) => 0x5B,
            (ValType::F32, Operator::NotEq, _) => 0x5C,
            (ValType::F32, Operator::Lt, _) => 0x5D,
            (ValType::F32, Operator::Gt, _) => 0x5E,
            (ValType::F32, Operator::LessEq, _) => 0x5F,
            (ValType::F32, Operator::GreaterEq, _) => 0x60,

            // F64
            (ValType::F64, Operator::Add, _) => 0xA0,
            (ValType::F64, Operator::Sub, _) => 0xA1,
            (ValType::F64, Operator::Mul, _) => 0xA2,
            (ValType::F64, Operator::Div, _) => 0xA3,
            (ValType::F64, Operator::Eq, _) => 0x61,
            (ValType::F64, Operator::NotEq, _) => 0x62,
            (ValType::F64, Operator::Lt, _) => 0x63,
            (ValType::F64, Operator::Gt, _) => 0x64,
            (ValType::F64, Operator::LessEq, _) => 0x65,
            (ValType::F64, Operator::GreaterEq, _) => 0x66,

            _ => return Err(format!("unsupported binary operator {:?} on {:?} in wasm32", op, vt)),
        };
        self.code.push(opcode);
        Ok(())
    }
}

fn func_sig_from_ast(params: &[crate::ast::Param], ret: Option<&BlazeType>) -> FuncSig {
    FuncSig {
        params: params.iter().map(|p| ValType::from_blaze(&p.ty)).collect(),
        result: match ret {
            None | Some(BlazeType::Nil) => None,
            Some(t) => Some(ValType::from_blaze(t)),
        },
    }
}

fn promote_arith(a: &BlazeType, b: &BlazeType) -> BlazeType {
    if matches!(a, BlazeType::F64 | BlazeType::Float) || matches!(b, BlazeType::F64 | BlazeType::Float) {
        BlazeType::F64
    } else if matches!(a, BlazeType::F32) || matches!(b, BlazeType::F32) {
        BlazeType::F32
    } else if matches!(a, BlazeType::U64) || matches!(b, BlazeType::U64) {
        BlazeType::U64
    } else if matches!(a, BlazeType::I64) || matches!(b, BlazeType::I64) {
        BlazeType::I64
    } else if matches!(a, BlazeType::Int) || matches!(b, BlazeType::Int) {
        BlazeType::Int
    } else if matches!(a, BlazeType::U32) || matches!(b, BlazeType::U32) {
        BlazeType::U32
    } else {
        BlazeType::I32
    }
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

/// The range of a fixed-width integer type, or `None` for any other type.
fn int_range(ty: &BlazeType) -> Option<(i128, i128)> {
    Some(match ty {
        BlazeType::I8 => (i8::MIN.into(), i8::MAX.into()),
        BlazeType::I16 => (i16::MIN.into(), i16::MAX.into()),
        BlazeType::I32 | BlazeType::Isize => (i32::MIN.into(), i32::MAX.into()),
        BlazeType::I64 | BlazeType::Int => (i64::MIN.into(), i64::MAX.into()),
        BlazeType::U8 => (0, u8::MAX.into()),
        BlazeType::U16 => (0, u16::MAX.into()),
        BlazeType::U32 | BlazeType::Usize => (0, u32::MAX.into()),
        BlazeType::U64 => (0, u64::MAX.into()),
        _ => return None,
    })
}

fn literal_fits(v: i64, ty: &BlazeType) -> bool {
    int_range(ty).is_some_and(|(lo, hi)| (lo..=hi).contains(&i128::from(v)))
}

fn render_operator(op: &Operator) -> String {
    match op {
        Operator::Add => "+",
        Operator::Sub => "-",
        Operator::Mul => "*",
        Operator::Div => "/",
        Operator::FloorDiv => "//",
        Operator::Mod => "%",
        Operator::Lt => "<",
        Operator::Gt => ">",
        Operator::LessEq => "<=",
        Operator::GreaterEq => ">=",
        _ => return format!("{op:?}"),
    }
    .to_string()
}

fn is_unsigned(t: &BlazeType) -> bool {
    matches!(
        t,
        BlazeType::U8 | BlazeType::U16 | BlazeType::U32 | BlazeType::U64 | BlazeType::Usize
    )
}

fn ends_with_return(stmts: &[Statement]) -> bool {
    matches!(stmts.last().map(|s| &s.node), Some(StatementNode::Return(_)))
}

fn parse_range_args(expr: &Expr) -> Option<(Expr, Expr, Expr)> {
    let Expr::Call { callee, arguments, .. } = expr else {
        return None;
    };
    let Expr::Variable(name) = &**callee else {
        return None;
    };
    if name != "range" {
        return None;
    }
    match arguments.len() {
        1 => Some((Expr::Int(0), arguments[0].clone(), Expr::Int(1))),
        2 => Some((arguments[0].clone(), arguments[1].clone(), Expr::Int(1))),
        3 => Some((arguments[0].clone(), arguments[1].clone(), arguments[2].clone())),
        _ => None,
    }
}

fn scan_web_calls_stmts(stmts: &[Statement], out: &mut HashSet<String>) {
    for s in stmts {
        match &s.node {
            StatementNode::Assignment { values, .. } => {
                for v in values {
                    scan_web_calls_expr(v, out);
                }
            }
            StatementNode::SetProperty { obj, value, .. } => {
                scan_web_calls_expr(obj, out);
                scan_web_calls_expr(value, out);
            }
            StatementNode::CompoundAssign { target, value, .. } => {
                scan_web_calls_expr(target, out);
                scan_web_calls_expr(value, out);
            }
            StatementNode::IfBlock { condition, body, else_body } => {
                scan_web_calls_expr(condition, out);
                scan_web_calls_stmts(body, out);
                if let Some(eb) = else_body {
                    scan_web_calls_stmts(eb, out);
                }
            }
            StatementNode::WhileBlock { condition, body } => {
                scan_web_calls_expr(condition, out);
                scan_web_calls_stmts(body, out);
            }
            StatementNode::ForBlock { iterable, body, .. } => {
                scan_web_calls_expr(iterable, out);
                scan_web_calls_stmts(body, out);
            }
            StatementNode::Return(Some(e)) | StatementNode::ExprStatement(e) => {
                scan_web_calls_expr(e, out);
            }
            StatementNode::Unsafe { body } => scan_web_calls_stmts(body, out),
            _ => {}
        }
    }
}

fn scan_web_calls_expr(expr: &Expr, out: &mut HashSet<String>) {
    match expr {
        Expr::Call { callee, arguments, .. } => {
            if let Expr::PropertyAccess { obj, property } = &**callee {
                if matches!(&**obj, Expr::Variable(m) if m == "web") {
                    out.insert(property.clone());
                }
            }
            if let Expr::Variable(n) = &**callee {
                if n == "print" {
                    out.extend(PRINT_IMPORTS.iter().map(|p| p.to_string()));
                }
            }
            scan_web_calls_expr(callee, out);
            for a in arguments {
                scan_web_calls_expr(a, out);
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            scan_web_calls_expr(left, out);
            scan_web_calls_expr(right, out);
        }
        Expr::Compare { first, rest } => {
            scan_web_calls_expr(first, out);
            for (_, r) in rest {
                scan_web_calls_expr(r, out);
            }
        }
        Expr::Conditional { condition, then_val, else_val } => {
            scan_web_calls_expr(condition, out);
            scan_web_calls_expr(then_val, out);
            scan_web_calls_expr(else_val, out);
        }
        Expr::UnaryOp { operand, .. } | Expr::Cast { value: operand, .. } => {
            scan_web_calls_expr(operand, out);
        }
        _ => {}
    }
}

fn emit_zero_const(out: &mut Vec<u8>, vt: ValType) {
    match vt {
        ValType::I32 => {
            out.push(0x41);
            write_sleb(out, 0);
        }
        ValType::I64 => {
            out.push(0x42);
            write_sleb(out, 0);
        }
        ValType::F32 => {
            out.push(0x43);
            out.extend_from_slice(&0.0f32.to_le_bytes());
        }
        ValType::F64 => {
            out.push(0x44);
            out.extend_from_slice(&0.0f64.to_le_bytes());
        }
    }
}

fn emit_convert(out: &mut Vec<u8>, from: ValType, to: ValType) {
    if from == to {
        return;
    }
    match (from, to) {
        (ValType::I32, ValType::I64) => out.push(0xAC), // i64.extend_i32_s
        (ValType::I64, ValType::I32) => out.push(0xA7), // i32.wrap_i64
        (ValType::I32, ValType::F32) => out.push(0xB2), // f32.convert_i32_s
        (ValType::I32, ValType::F64) => out.push(0xB7), // f64.convert_i32_s
        (ValType::I64, ValType::F32) => out.push(0xB4), // f32.convert_i64_s
        (ValType::I64, ValType::F64) => out.push(0xB9), // f64.convert_i64_s
        (ValType::F32, ValType::I32) => out.push(0xA8), // i32.trunc_f32_s
        (ValType::F64, ValType::I32) => out.push(0xAA), // i32.trunc_f64_s
        (ValType::F32, ValType::F64) => out.push(0xBB), // f64.promote_f32
        (ValType::F64, ValType::F32) => out.push(0xB6), // f32.demote_f64
        (ValType::F32, ValType::I64) => out.push(0xAE), // i64.trunc_f32_s
        (ValType::F64, ValType::I64) => out.push(0xB0), // i64.trunc_f64_s
        _ => {}
    }
}

fn blaze_field_size(ty: &BlazeType) -> u32 {
    match ty {
        BlazeType::I8 | BlazeType::U8 | BlazeType::Bool => 1,
        BlazeType::I16 | BlazeType::U16 => 2,
        BlazeType::Int | BlazeType::I64 | BlazeType::U64 | BlazeType::F64 | BlazeType::Float => 8,
        _ => 4,
    }
}

fn blaze_field_align(ty: &BlazeType) -> u32 {
    blaze_field_size(ty)
}

fn emit_blaze_load(out: &mut Vec<u8>, ty: &BlazeType, offset: u32) {
    let op = match ty {
        BlazeType::U8 | BlazeType::Bool => 0x2D, // i32.load8_u
        BlazeType::I8 => 0x2C,                   // i32.load8_s
        BlazeType::U16 => 0x2F,                  // i32.load16_u
        BlazeType::I16 => 0x2E,                  // i32.load16_s
        BlazeType::Int | BlazeType::I64 | BlazeType::U64 => 0x29, // i64.load
        BlazeType::F32 => 0x2A,                  // f32.load
        BlazeType::F64 | BlazeType::Float => 0x2B, // f64.load
        _ => 0x28,                               // i32.load
    };
    out.push(op);
    out.push(0x00); // byte alignment so @packed unaligned offsets work cleanly
    write_uleb(out, offset);
}

fn emit_blaze_store(out: &mut Vec<u8>, ty: &BlazeType, offset: u32) {
    let op = match ty {
        BlazeType::I8 | BlazeType::U8 | BlazeType::Bool => 0x3A, // i32.store8
        BlazeType::I16 | BlazeType::U16 => 0x3B,                 // i32.store16
        BlazeType::Int | BlazeType::I64 | BlazeType::U64 => 0x37, // i64.store
        BlazeType::F32 => 0x38,                                  // f32.store
        BlazeType::F64 | BlazeType::Float => 0x39,               // f64.store
        _ => 0x36,                                               // i32.store
    };
    out.push(op);
    out.push(0x00);
    write_uleb(out, offset);
}

fn emit_heap_mark_helper() -> Vec<u8> {
    vec![0x00, 0x23, 0x00, 0x0B]
}

fn emit_heap_restore_helper() -> Vec<u8> {
    vec![0x00, 0x20, 0x00, 0x24, 0x00, 0x0B]
}

/// Helper 0: `blaze_alloc(size: i32) -> i32`: linear bump allocator using global 0,
/// automatically growing WebAssembly linear memory when `new_end` exceeds active pages.
fn emit_alloc_helper() -> Vec<u8> {
    let mut b = Vec::new();
    // Locals: 1 = ptr, 2 = new_end, 3 = cur_bytes
    write_uleb(&mut b, 1);
    write_uleb(&mut b, 3);
    b.push(ValType::I32.byte());

    // ptr = global.get 0
    b.extend_from_slice(&[0x23, 0x00, 0x21, 0x01]);
    // new_end = ptr + ((size + 7) & -8)
    b.extend_from_slice(&[0x20, 0x01, 0x20, 0x00, 0x41, 0x07, 0x6A, 0x41]);
    write_sleb(&mut b, -8);
    b.extend_from_slice(&[0x71, 0x6A, 0x21, 0x02]);
    // cur_bytes = memory.size 0 << 16
    b.extend_from_slice(&[0x3F, 0x00, 0x41, 0x10, 0x74, 0x21, 0x03]);
    // if (u32)new_end > (u32)cur_bytes: grow by ceil((new_end - cur_bytes) / 65536) pages
    b.extend_from_slice(&[0x20, 0x02, 0x20, 0x03, 0x4B, 0x04, 0x40]);
    b.extend_from_slice(&[0x20, 0x02, 0x20, 0x03, 0x6B, 0x41]);
    write_sleb(&mut b, 65535);
    b.extend_from_slice(&[0x6A, 0x41, 0x10, 0x76, 0x40, 0x00, 0x41, 0x7F, 0x46, 0x04, 0x40, 0x00, 0x0B, 0x0B]);
    // global.set 0 = new_end; return ptr
    b.extend_from_slice(&[0x20, 0x02, 0x24, 0x00, 0x20, 0x01, 0x0B]);
    b
}

/// Helper 1: `__blaze_strlen(ptr: i32) -> i32`.
fn emit_strlen_helper() -> Vec<u8> {
    let mut b = Vec::new();
    // 1 local (len = 0)
    write_uleb(&mut b, 1);
    write_uleb(&mut b, 1);
    b.push(ValType::I32.byte());
    // if ptr == 0 return 0
    b.extend_from_slice(&[0x20, 0x00, 0x45, 0x04, 0x40, 0x41, 0x00, 0x0F, 0x0B]);
    // block { loop { if load8_u(ptr + len) == 0 br 1; len += 1; br 0 } }
    b.extend_from_slice(&[
        0x02, 0x40, // block
        0x03, 0x40, // loop
        0x20, 0x00, 0x20, 0x01, 0x6A, 0x2D, 0x00, 0x00, // i32.load8_u (ptr + len)
        0x45, // eqz
        0x0D, 0x01, // br_if block
        0x20, 0x01, 0x41, 0x01, 0x6A, 0x21, 0x01, // len += 1
        0x0C, 0x00, // br loop
        0x0B, 0x0B, // end loop, end block
        0x20, 0x01, 0x0B, // return len
    ]);
    b
}

/// Helper 2: `__blaze_streq(a: i32, b: i32) -> i32`.
fn emit_streq_helper() -> Vec<u8> {
    let mut b = Vec::new();
    // locals 2,3,4: ca, cb, i
    write_uleb(&mut b, 1);
    write_uleb(&mut b, 3);
    b.push(ValType::I32.byte());
    // if a == b return 1
    b.extend_from_slice(&[0x20, 0x00, 0x20, 0x01, 0x46, 0x04, 0x40, 0x41, 0x01, 0x0F, 0x0B]);
    // if a == 0 || b == 0 return 0
    b.extend_from_slice(&[0x20, 0x00, 0x45, 0x04, 0x40, 0x41, 0x00, 0x0F, 0x0B]);
    b.extend_from_slice(&[0x20, 0x01, 0x45, 0x04, 0x40, 0x41, 0x00, 0x0F, 0x0B]);
    // loop: ca = load8_u(a+i); cb = load8_u(b+i); if ca != cb return 0; if ca == 0 return 1; i += 1
    b.extend_from_slice(&[
        0x03, 0x40,
        0x20, 0x00, 0x20, 0x04, 0x6A, 0x2D, 0x00, 0x00, 0x22, 0x02, // local.tee ca
        0x20, 0x01, 0x20, 0x04, 0x6A, 0x2D, 0x00, 0x00, 0x22, 0x03, // local.tee cb
        0x47, // ca != cb
        0x04, 0x40, 0x41, 0x00, 0x0F, 0x0B, // return 0
        0x20, 0x02, 0x45, // ca == 0
        0x04, 0x40, 0x41, 0x01, 0x0F, 0x0B, // return 1
        0x20, 0x04, 0x41, 0x01, 0x6A, 0x21, 0x04, // i += 1
        0x0C, 0x00, // br loop
        0x0B,
        0x41, 0x00, 0x0B,
    ]);
    b
}

/// Helper 3: `__blaze_str_contains(hay: i32, needle: i32) -> i32`.
fn emit_strcontains_helper() -> Vec<u8> {
    let mut b = Vec::new();
    // locals: i(2), j(3), ch(4), cn(5)
    write_uleb(&mut b, 1);
    write_uleb(&mut b, 4);
    b.push(ValType::I32.byte());
    // if needle[0] == 0 return 1
    b.extend_from_slice(&[0x20, 0x01, 0x2D, 0x00, 0x00, 0x45, 0x04, 0x40, 0x41, 0x01, 0x0F, 0x0B]);
    b.extend_from_slice(&[
        0x02, 0x40, // block $done_false
        0x03, 0x40, // loop $outer
        // ch = hay[i]; if ch == 0 br $done_false
        0x20, 0x00, 0x20, 0x02, 0x6A, 0x2D, 0x00, 0x00, 0x45, 0x0D, 0x01,
        0x41, 0x00, 0x21, 0x03, // j = 0
        0x02, 0x40, // block $inner_fail
        0x03, 0x40, // loop $inner
        // cn = needle[j]; if cn == 0 return 1
        0x20, 0x01, 0x20, 0x03, 0x6A, 0x2D, 0x00, 0x00, 0x22, 0x05,
        0x45, 0x04, 0x40, 0x41, 0x01, 0x0F, 0x0B,
        // ch = hay[i + j]; if ch != cn br $inner_fail
        0x20, 0x00, 0x20, 0x02, 0x6A, 0x20, 0x03, 0x6A, 0x2D, 0x00, 0x00,
        0x20, 0x05, 0x47, 0x0D, 0x01,
        0x20, 0x03, 0x41, 0x01, 0x6A, 0x21, 0x03, // j += 1
        0x0C, 0x00, // br $inner
        0x0B, 0x0B, // end $inner, end $inner_fail
        0x20, 0x02, 0x41, 0x01, 0x6A, 0x21, 0x02, // i += 1
        0x0C, 0x00, // br $outer
        0x0B, 0x0B, // end $outer, end $done_false
        0x41, 0x00, 0x0B,
    ]);
    b
}

fn emit_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    write_uleb(out, payload.len() as u32);
    out.extend_from_slice(payload);
}

fn write_code_body(out: &mut Vec<u8>, body: &[u8]) {
    write_uleb(out, body.len() as u32);
    out.extend_from_slice(body);
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    write_uleb(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn write_uleb(out: &mut Vec<u8>, mut val: u32) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn write_sleb(out: &mut Vec<u8>, mut val: i64) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        let more = !((val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0));
        if more {
            byte |= 0x80;
        }
        out.push(byte);
        if !more {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile_src(src: &str) -> WasmArtifact {
        let prog = crate::parse_program(src, "<wasm_test>").expect("valid blaze source");
        compile_program_to_wasm(&prog).expect("compile wasm")
    }

    #[test]
    fn emits_valid_wasm_header_and_exports() {
        let art = compile_src(
            r#"
@wasm_export("add")
def add(a: i32, b: i32) -> i32 {
    return a + b
}
"#,
        );
        assert_eq!(&art.bytes[0..8], &[0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00]);
        assert_eq!(art.exports.len(), 1);
        assert_eq!(art.exports[0].name, "add");
        assert!(!art.uses_web);
    }

    #[test]
    fn emits_web_imports_when_used() {
        let art = compile_src(
            r##"
import web

@wasm_export("greet")
def greet(name: str) -> nil {
    web.dom_set_text("#status", name)
}
"##,
        );
        assert!(art.uses_web);
        assert_eq!(art.web_imports, vec!["dom_set_text".to_string()]);
    }
}
