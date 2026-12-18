//! Control flow, printing and module assembly for the WASM backend.
//!
//! Every function body is a dispatch loop: one `loop` holding one `block`
//! per MIR basic block, entered through a `br_table` on the `$__bb` local.
//! A jump sets `$__bb` and branches back to the loop, so any MIR CFG is
//! correct, including loops whose header is not block 0. Structured
//! reconstruction is a later optimisation.

use std::collections::{BTreeSet, HashMap};

use super::super::wasm_bin::{self, ModuleSpec};
use super::*;

/// Base address of the data pool in linear memory (0 stays the null pointer).
const POOL_BASE: u32 = 16;

/// Host imports for output: (field, params). No WASI is needed.
const PRINT_IMPORTS: [(&str, &[&str]); 5] = [
    ("print_i64", &["i64"]),
    ("print_u64", &["i64"]),
    ("print_f64", &["f64"]),
    ("print_bool", &["i32"]),
    ("print_str", &["i32", "i32"]),
];

#[derive(Default)]
pub(super) struct FlowState {
    local_decls: Vec<(String, &'static str)>,
    block_pos: HashMap<BlockId, usize>,
    fn_rets: HashMap<String, MirType>,
    pub(super) extern_params: HashMap<String, Vec<&'static str>>,
    extern_imports: Vec<(String, String, Vec<MirType>, MirType)>,
    strings: Vec<String>,
    pool: Vec<u8>,
    str_offsets: Vec<u32>,
    string_locals: HashMap<LocalId, usize>,
    /// Declared type of every module global, for typed reads.
    pub(super) global_tys: HashMap<String, MirType>,
}

fn unsupported<T>(msg: String) -> CodegenResult<T> {
    Err(CodegenError::Unsupported(msg))
}

/// The prelude function (`wasm_detmath.bld`) that implements a math builtin.
pub(super) fn detmath_target(name: &str) -> Option<&'static str> {
    Some(match name {
        "sin" => "bld_u___bl_dm_sin",
        "cos" => "bld_u___bl_dm_cos",
        "tan" => "bld_u___bl_dm_tan",
        "exp" => "bld_u___bl_dm_exp",
        "log" | "ln" => "bld_u___bl_dm_log",
        "pow" | "powf" | "powi" => "bld_u___bl_dm_pow",
        "atan" => "bld_u___bl_dm_atan",
        "atan2" => "bld_u___bl_dm_atan2",
        "asin" => "bld_u___bl_dm_asin",
        "acos" => "bld_u___bl_dm_acos",
        "hypot" => "bld_u___bl_dm_hypot",
        "exp2" => "bld_u___bl_dm_exp2",
        "log2" => "bld_u___bl_dm_log2",
        "log10" => "bld_u___bl_dm_log10",
        "round" => "bld_u___bl_dm_round",
        "fmod" => "bld_u___bl_dm_fmod",
        "build_det_log_base" => "bld_u___bl_dm_log_base",
        _ => return None,
    })
}

/// A math builtin that is one WebAssembly instruction: (instruction, result).
/// `arg` is the type of the first argument; `None` when the name is not one.
fn inline_math(name: &str, arg: &MirType) -> Option<(&'static str, MirType)> {
    let f32_arg = matches!(arg, MirType::Float(FloatSize::F32));
    let float_arg = matches!(arg, MirType::Float(_));
    let pick = |a: &'static str, b: &'static str| if f32_arg { b } else { a };
    let op = match name {
        "build_f64_to_bits" => return Some(("i64.reinterpret_f64", MirType::u64())),
        "build_f64_from_bits" => return Some(("f64.reinterpret_i64", MirType::f64())),
        "build_f32_to_bits" => return Some(("i32.reinterpret_f32", MirType::u32())),
        "build_f32_from_bits" => {
            return Some(("f32.reinterpret_i32", MirType::Float(FloatSize::F32)))
        }
        "build_min_f64" | "fmin" => "f64.min",
        "build_max_f64" | "fmax" => "f64.max",
        "build_min_f32" | "fminf" => "f32.min",
        "build_max_f32" | "fmaxf" => "f32.max",
        _ if !float_arg => return None,
        "sqrt" => pick("f64.sqrt", "f32.sqrt"),
        "fabs" | "abs" => pick("f64.abs", "f32.abs"),
        "floor" => pick("f64.floor", "f32.floor"),
        "ceil" => pick("f64.ceil", "f32.ceil"),
        "trunc" => pick("f64.trunc", "f32.trunc"),
        "copysign" => pick("f64.copysign", "f32.copysign"),
        _ => return None,
    };
    let ret = if op.starts_with("f32") {
        MirType::Float(FloatSize::F32)
    } else {
        MirType::f64()
    };
    Some((op, ret))
}

/// The program without prelude functions it never reaches, or `None` when
/// nothing is removed. Reachability follows calls (with math builtins mapped
/// to their prelude names) and float `%` and `**`, which lower to prelude
/// calls.
fn strip_dead_prelude(mir: &MirModule) -> Option<MirModule> {
    let prefix = super::DETMATH_PREFIX;
    if !mir.functions.iter().any(|f| f.name.starts_with(prefix)) {
        return None;
    }
    let by_name: HashMap<&str, &MirFunction> =
        mir.functions.iter().map(|f| (f.name.as_ref(), f)).collect();
    let mut live: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<&MirFunction> = mir
        .functions
        .iter()
        .filter(|f| !f.name.starts_with(prefix))
        .collect();
    while let Some(f) = stack.pop() {
        let mut reached: Vec<String> = Vec::new();
        for block in f.blocks.iter().flatten() {
            if let Some(MirTerminator::Call {
                func: MirValue::Function(n) | MirValue::Global(n),
                ..
            }) = &block.terminator
            {
                reached.push(
                    detmath_target(n)
                        .map(str::to_string)
                        .unwrap_or_else(|| n.to_string()),
                );
            }
            for stmt in &block.stmts {
                if let MirStmtKind::Assign {
                    value: MirRValue::BinaryOp { op, .. },
                    ..
                } = &stmt.kind
                {
                    match op {
                        BinOp::Rem => reached.push("bld_u___bl_dm_fmod".to_string()),
                        BinOp::Pow => reached.push("bld_u___bl_dm_pow".to_string()),
                        _ => {}
                    }
                }
            }
        }
        for name in reached {
            if name.starts_with(prefix) && live.insert(name.clone()) {
                if let Some(callee) = by_name.get(name.as_str()) {
                    stack.push(callee);
                }
            }
        }
    }
    let mut out = mir.clone();
    out.functions
        .retain(|f| !f.name.starts_with(prefix) || live.contains(f.name.as_ref()));
    if live.is_empty() {
        out.globals.retain(|g| !g.name.starts_with("__BL_DM_"));
    }
    Some(out)
}

impl WasmBackend {
    fn prepare_module(&mut self, mir: &MirModule) {
        self.fl = FlowState::default();
        for g in &mir.globals {
            self.fl.global_tys.insert(g.name.to_string(), g.ty.clone());
        }
        for (n, r) in self.plan_runtime(mir) {
            self.fl.fn_rets.insert(n, r);
        }
        self.plan_structs(mir);
        let mut called = BTreeSet::new();
        let mut defined_names = BTreeSet::new();
        for f in &mir.functions {
            if !f.is_declaration() {
                defined_names.insert(f.name.to_string());
                self.fl
                    .fn_rets
                    .insert(f.name.to_string(), f.sig.ret.clone());
                for block in f.blocks.iter().flatten() {
                    if let Some(MirTerminator::Call {
                        func: MirValue::Function(n) | MirValue::Global(n),
                        ..
                    }) = &block.terminator
                    {
                        called.insert(n.to_string());
                    }
                }
            }
        }
        let mut seen_externs = BTreeSet::new();
        for f in &mir.functions {
            if !f.is_declaration() || f.sig.calling_conv != CallingConv::Wasm {
                continue;
            }
            let name = f.name.as_ref();
            if defined_names.contains(name)
                || !called.contains(name)
                || PRINT_IMPORTS.iter().any(|(p, _)| *p == name)
                || super::rt::runtime_target(name).is_some()
                || matches!(
                    name,
                    "build_string_new" | "build_sprintf" | "println" | "print"
                )
                || !seen_externs.insert(name.to_string())
            {
                continue;
            }
            let mod_name = f.link_lib.as_deref().unwrap_or("env").to_string();
            let param_wasm: Vec<&'static str> =
                f.sig.params.iter().map(|t| self.emit_type(t)).collect();
            self.fl.fn_rets.insert(name.to_string(), f.sig.ret.clone());
            self.fl.extern_params.insert(name.to_string(), param_wasm);
            self.fl.extern_imports.push((
                mod_name,
                name.to_string(),
                f.sig.params.clone(),
                f.sig.ret.clone(),
            ));
        }
        for s in &mir.strings {
            self.fl.strings.push(s.to_string());
            let mut bytes = s.as_bytes().to_vec();
            bytes.push(0);
            let off = self.intern(&bytes);
            self.fl.str_offsets.push(off);
        }
    }

    fn intern(&mut self, bytes: &[u8]) -> u32 {
        let off = POOL_BASE + self.fl.pool.len() as u32;
        self.fl.pool.extend_from_slice(bytes);
        off
    }

    /// (value type, initial bits) of a module global: the integer for i32 and
    /// i64 globals, the IEEE 754 bit pattern for f32 and f64 globals, a string
    /// header handle for a `&str` literal, and 0 for a `Vec` (set by the start
    /// function). Other types and non-constant initializers are refused by name.
    pub(super) fn global_init_value(
        &mut self,
        g: &MirGlobal,
    ) -> CodegenResult<(&'static str, i64)> {
        let vt = self.emit_type(&g.ty);
        let refuse = |what: &str| -> CodegenResult<(&'static str, i64)> {
            unsupported(format!(
                "module global `{}` ({}) with {} initializer is not supported in WASM",
                g.name, g.ty, what
            ))
        };
        match &g.ty {
            MirType::Vec(_) => return Ok(("i32", 0)),
            MirType::Struct(n) if n.as_ref() == "BuildString" => {
                return match &g.init {
                    None | Some(MirConst::Zeroed(_)) => Ok(("i32", 0)),
                    Some(MirConst::Str(i)) => {
                        let bytes = self
                            .fl
                            .strings
                            .get(*i as usize)
                            .cloned()
                            .unwrap_or_default()
                            .into_bytes();
                        Ok(("i32", self.lit_string(&bytes) as i64))
                    }
                    _ => refuse("a non-literal"),
                };
            }
            MirType::Int(..) | MirType::Bool | MirType::Float(_) => {}
            _ => {
                return unsupported(format!(
                    "module global `{}` of type {} is not supported in WASM yet",
                    g.name, g.ty
                ))
            }
        }
        let init = g.init.clone().unwrap_or(MirConst::Zeroed(g.ty.clone()));
        let as_f64 = |c: &MirConst| -> Option<f64> {
            match c {
                MirConst::Float(v, _) => Some(*v),
                MirConst::Int(v, _) => Some(*v as f64),
                MirConst::Uint(v, _) => Some(*v as f64),
                MirConst::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                MirConst::Zeroed(_) | MirConst::Undef(_) => Some(0.0),
                _ => None,
            }
        };
        let as_int = |c: &MirConst| -> Option<i128> {
            match c {
                MirConst::Int(v, _) => Some(*v),
                MirConst::Uint(v, _) => Some(*v as i128),
                MirConst::Bool(b) => Some(*b as i128),
                MirConst::Zeroed(_) | MirConst::Undef(_) => Some(0),
                _ => None,
            }
        };
        let bits = match vt {
            "f64" => as_f64(&init).map(|v| v.to_bits() as i64),
            "f32" => as_f64(&init).map(|v| (v as f32).to_bits() as i64),
            "i64" => as_int(&init).map(|v| v as i64),
            _ => as_int(&init).map(|v| v as i32 as i64),
        };
        match bits {
            Some(b) => Ok((vt, b)),
            None => refuse("a non-constant"),
        }
    }

    /// (stack limit, initial stack pointer and heap base, memory pages).
    /// The shadow stack is 64 KiB above the data pool; the heap starts at its top.
    fn layout(&self) -> (u32, u32, u32) {
        let limit = (POOL_BASE + self.fl.pool.len() as u32 + 7) & !7;
        let sp = limit + 65536;
        (limit, sp, (sp / 65536 + 1).max(self.memory_pages))
    }

    /// A literal string value: bytes in the pool plus an aligned {ptr, len} header.
    pub(super) fn lit_string(&mut self, bytes: &[u8]) -> u32 {
        let off = self.intern(bytes);
        while self.fl.pool.len() % 4 != 0 {
            self.fl.pool.push(0);
        }
        let mut hdr = off.to_le_bytes().to_vec();
        hdr.extend((bytes.len() as u32).to_le_bytes());
        self.intern(&hdr)
    }

    /// The string-literal index assigned to `local`, if any.
    fn const_str_of(func: &MirFunction, local: LocalId) -> Option<usize> {
        func.blocks
            .iter()
            .flatten()
            .flat_map(|b| b.stmts.iter())
            .find_map(|s| match &s.kind {
                MirStmtKind::Assign {
                    dest,
                    value: MirRValue::Use(MirValue::Const(MirConst::Str(i))),
                } if *dest == local => Some(*i as usize),
                _ => None,
            })
    }

    pub(super) fn str_offset(&self, idx: usize) -> u32 {
        self.fl.str_offsets.get(idx).copied().unwrap_or(0)
    }

    /// Declare locals: params are `$argN`, others get id-unique names.
    pub(super) fn gen_locals(&mut self, func: &MirFunction) -> CodegenResult<()> {
        self.fl.local_decls.clear();
        let mut param_no = 0;
        for local in &func.locals {
            if local.is_param {
                self.local_names
                    .insert(local.id, format!("$arg{}", param_no));
                param_no += 1;
                continue;
            }
            let name = match &local.name {
                Some(n) => format!("$l{}_{}", local.id.0, n),
                None => format!("$l{}", local.id.0),
            };
            self.local_names.insert(local.id, name.clone());
            self.fl.local_decls.push((name, self.emit_type(&local.ty)));
        }
        self.plan_frame(func)?;
        self.fl.local_decls.push(("$__fp".into(), "i32"));
        self.fl.local_decls.push(("$__tmp".into(), "i32"));
        self.fl.local_decls.push(("$__bb".into(), "i32"));
        self.fl.local_decls.push(("$__switch_val".into(), "i64"));
        for (name, ty) in self.fl.local_decls.clone() {
            self.emit_line(&format!("(local {} {})", name, ty));
        }
        Ok(())
    }

    /// Dispatch-loop body: correct for any MIR control-flow graph.
    pub(super) fn gen_function_body(&mut self, func: &MirFunction) -> CodegenResult<()> {
        let blocks = match &func.blocks {
            Some(b) if !b.is_empty() => b,
            _ => {
                if func.sig.ret != MirType::Void {
                    self.gen_default_value(&func.sig.ret);
                }
                return Ok(());
            }
        };
        self.fl.block_pos = blocks.iter().enumerate().map(|(i, b)| (b.id, i)).collect();
        self.fl.string_locals.clear();
        self.emit_prologue()?;
        self.emit_line("loop $dispatch");
        for i in (0..blocks.len()).rev() {
            self.emit_line(&format!("block $bb{}", i));
        }
        self.emit_line("local.get $__bb");
        let targets: Vec<String> = (0..blocks.len()).map(|i| format!("$bb{}", i)).collect();
        self.emit_line(&format!("br_table {} $bb0", targets.join(" ")));
        for block in blocks {
            self.emit_line("end");
            for stmt in &block.stmts {
                self.gen_stmt(stmt, func)?;
            }
            match &block.terminator {
                Some(term) => self.gen_terminator(term, func)?,
                None => self.emit_line("unreachable"),
            }
        }
        self.emit_line("end ;; $dispatch");
        self.emit_line("unreachable");
        Ok(())
    }

    fn emit_br_to(&mut self, target: BlockId) -> CodegenResult<()> {
        let pos = *self.fl.block_pos.get(&target).ok_or_else(|| {
            CodegenError::Internal(format!("branch to unknown block {:?}", target))
        })?;
        self.emit_line(&format!("i32.const {}", pos));
        self.emit_line("local.set $__bb");
        self.emit_line("br $dispatch");
        Ok(())
    }

    /// Binary operation with integer constants coerced to the other operand's type.
    pub(super) fn gen_binop(
        &mut self,
        op: BinOp,
        left: &MirValue,
        right: &MirValue,
        func: &MirFunction,
    ) -> CodegenResult<()> {
        let left_const = matches!(left, MirValue::Const(_));
        let ty = if left_const && !matches!(right, MirValue::Const(_)) {
            self.infer_value_type(right, func)?
        } else {
            self.infer_value_type(left, func)?
        };
        for v in [left, right] {
            match (v, &ty) {
                (MirValue::Const(MirConst::Int(n, _)), MirType::Int(..)) => {
                    self.gen_const(&MirConst::Int(*n, ty.clone()))?
                }
                (MirValue::Const(MirConst::Uint(n, _)), MirType::Int(..)) => {
                    self.gen_const(&MirConst::Uint(*n, ty.clone()))?
                }
                _ => self.gen_value(v, func)?,
            }
        }
        let instr = self.wasm_binop(op, &ty);
        self.emit_line(&instr);
        if !matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            self.narrow_int(&ty);
        }
        Ok(())
    }

    fn local_ty(func: &MirFunction, id: LocalId) -> MirType {
        func.locals
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.ty.clone())
            .unwrap_or(MirType::Void)
    }

    fn set_dest(&mut self, dest: LocalId) -> CodegenResult<()> {
        let name = self
            .local_names
            .get(&dest)
            .cloned()
            .ok_or_else(|| CodegenError::Internal(format!("Unknown local: {:?}", dest)))?;
        self.emit_line(&format!("local.set {}", name));
        Ok(())
    }

    /// `println`/`print` with a literal format: pieces and `{}` holes.
    fn emit_print(
        &mut self,
        newline: bool,
        args: &[MirValue],
        func: &MirFunction,
    ) -> CodegenResult<()> {
        let fmt = match args.first() {
            None => String::new(),
            Some(MirValue::Local(id)) if self.fl.string_locals.contains_key(id) => {
                self.fl.strings[self.fl.string_locals[id]].clone()
            }
            Some(MirValue::Const(MirConst::Str(i))) => self.fl.strings[*i as usize].clone(),
            Some(_) => return unsupported("print needs a literal format string".into()),
        };
        let mut pieces: Vec<&str> = fmt.split("{}").collect();
        if pieces.iter().any(|p| p.contains('{') || p.contains('}')) {
            return unsupported(format!(
                "format `{fmt}`: only plain `{{}}` holes are supported"
            ));
        }
        if pieces.len() != args.len() {
            return unsupported(format!("format `{fmt}` does not match its argument count"));
        }
        let last = if newline {
            format!("{}\n", pieces.pop().unwrap_or(""))
        } else {
            pieces.pop().unwrap_or("").to_string()
        };
        for (i, piece) in pieces.iter().enumerate() {
            self.emit_print_str(piece.as_bytes());
            let arg = &args[i + 1];
            let ty = self.infer_value_type(arg, func)?;
            self.gen_value(arg, func)?;
            let call = match &ty {
                MirType::Bool => "print_bool",
                MirType::Int(_, signed) => {
                    if self.emit_type(&ty) == "i32" {
                        self.emit_line(if *signed {
                            "i64.extend_i32_s"
                        } else {
                            "i64.extend_i32_u"
                        });
                    }
                    if *signed {
                        "print_i64"
                    } else {
                        "print_u64"
                    }
                }
                MirType::Struct(n) if n.as_ref() == "BuildString" => {
                    self.emit_line("i32.load");
                    self.gen_value(arg, func)?;
                    self.emit_line("i32.const 4");
                    self.emit_line("i32.add");
                    self.emit_line("i32.load");
                    "print_str"
                }

                MirType::Float(FloatSize::F64) => "print_f64",
                other => return unsupported(format!("printing a {:?} value in WASM", other)),
            };
            self.emit_line(&format!("call $__env_{}", call));
        }
        self.emit_print_str(last.as_bytes());
        Ok(())
    }

    fn emit_print_str(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let off = self.intern(bytes);
        self.emit_line(&format!("i32.const {}", off));
        self.emit_line(&format!("i32.const {}", bytes.len()));
        self.emit_line("call $__env_print_str");
    }

    fn gen_call(
        &mut self,
        callee: &MirValue,
        args: &[MirValue],
        dest: Option<LocalId>,
        func: &MirFunction,
    ) -> CodegenResult<()> {
        let name = match callee {
            MirValue::Function(n) | MirValue::Global(n) => n.to_string(),
            _ => return unsupported("indirect calls in the WASM backend".into()),
        };
        let name = super::rt::runtime_target(&name)
            .or_else(|| detmath_target(&name).map(str::to_string))
            .unwrap_or(name);
        if let Some(first) = args.first() {
            let arg_ty = self.infer_value_type(first, func)?;
            if let Some((op, ret)) = inline_math(&name, &arg_ty) {
                for arg in args {
                    self.gen_value(arg, func)?;
                }
                self.emit_line(op);
                match dest {
                    Some(d) => self.set_dest(d)?,
                    None => self.emit_line("drop"),
                }
                let _ = ret;
                return Ok(());
            }
        }
        let ret = match name.as_str() {
            "build_string_new" => {
                let idx = match args.first() {
                    Some(MirValue::Const(MirConst::Str(i))) => Some(*i as usize),
                    Some(MirValue::Local(l)) => Self::const_str_of(func, *l),
                    _ => None,
                };
                let Some(i) = idx else {
                    return unsupported("build_string_new without a literal".into());
                };
                if let Some(d) = dest {
                    self.fl.string_locals.insert(d, i);
                }
                let bytes = self.fl.strings[i].clone().into_bytes();
                let h = self.lit_string(&bytes);
                self.emit_line(&format!("i32.const {}", h));
                MirType::Struct(std::sync::Arc::from("BuildString"))
            }
            "build_sprintf" => {
                let idx = match args.first() {
                    Some(MirValue::Const(MirConst::Str(i))) => Some(*i as usize),
                    Some(MirValue::Local(l)) => Self::const_str_of(func, *l),
                    _ => None,
                };
                let Some(i) = idx else {
                    return unsupported("format! without a literal format".into());
                };
                let fmt = self.fl.strings[i].clone();
                self.gen_sprintf(&fmt, &args[1..], func)?;
                MirType::Struct(std::sync::Arc::from("BuildString"))
            }

            "println" | "print" => {
                self.emit_print(name == "println", args, func)?;
                MirType::Void
            }
            _ => {
                let ret = match self.fl.fn_rets.get(&name) {
                    Some(r) => r.clone(),
                    None if name.starts_with(super::DETMATH_PREFIX) => {
                        return unsupported(format!(
                            "math function `{}` needs the WebAssembly math prelude; compile with `buildc --target wasm`, which appends it",
                            name.trim_start_matches(super::DETMATH_PREFIX)
                        ))
                    }
                    None => return unsupported(format!("no WASM runtime for `{}`", name)),
                };
                self.gen_call_args(&name, args, func)?;
                self.emit_line(&format!("call ${}", name));
                ret
            }
        };
        match (dest, ret == MirType::Void) {
            (Some(d), true) => {
                self.gen_default_value(&Self::local_ty(func, d));
                self.set_dest(d)?;
            }
            (Some(d), false) => self.set_dest(d)?,
            (None, false) => self.emit_line("drop"),
            (None, true) => {}
        }
        Ok(())
    }

    pub(super) fn gen_terminator(
        &mut self,
        term: &MirTerminator,
        func: &MirFunction,
    ) -> CodegenResult<()> {
        match term {
            MirTerminator::Goto(t) | MirTerminator::Drop { target: t, .. } => {
                self.emit_br_to(*t)?
            }
            MirTerminator::If {
                cond,
                then_block,
                else_block,
            } => {
                self.gen_value(cond, func)?;
                self.emit_line("if");
                self.emit_br_to(*then_block)?;
                self.emit_line("else");
                self.emit_br_to(*else_block)?;
                self.emit_line("end");
                self.emit_line("unreachable");
            }
            MirTerminator::Switch {
                value,
                targets,
                default,
            } => {
                let ty = self.infer_value_type(value, func)?;
                self.gen_value(value, func)?;
                if self.emit_type(&ty) == "i32" {
                    self.emit_line("i64.extend_i32_s");
                }
                self.emit_line("local.set $__switch_val");
                for (c, target) in targets {
                    let v = match c {
                        MirConst::Int(v, _) => *v as i128,
                        MirConst::Uint(v, _) => *v as i128,
                        MirConst::Bool(b) => *b as i128,
                        other => return unsupported(format!("switch on {:?}", other)),
                    };
                    self.emit_line("local.get $__switch_val");
                    self.emit_line(&format!("i64.const {}", v));
                    self.emit_line("i64.eq");
                    self.emit_line("if");
                    self.emit_br_to(*target)?;
                    self.emit_line("end");
                }
                self.emit_br_to(*default)?;
            }
            MirTerminator::Call {
                func: callee,
                args,
                dest,
                target,
                ..
            } => {
                self.gen_call(callee, args, *dest, func)?;
                match target {
                    Some(t) => self.emit_br_to(*t)?,
                    None => self.emit_line("unreachable"),
                }
            }
            MirTerminator::Return(value) => {
                if let Some(v) = value {
                    if func.sig.ret != MirType::Void {
                        self.gen_value(v, func)?;
                    }
                } else if func.sig.ret != MirType::Void {
                    self.gen_default_value(&func.sig.ret);
                }
                self.emit_epilogue();
                self.emit_line("return");
            }
            MirTerminator::Assert {
                cond,
                expected,
                target,
                ..
            } => {
                self.gen_value(cond, func)?;
                if *expected {
                    self.emit_line("i32.eqz");
                }
                self.emit_line("if");
                self.emit_line("unreachable");
                self.emit_line("end");
                self.emit_br_to(*target)?;
            }
            MirTerminator::Unreachable | MirTerminator::Resume => self.emit_line("unreachable"),
            MirTerminator::Abort => {
                if self.wasi {
                    self.emit_line("i32.const 1");
                    self.emit_line("call $__wasi_proc_exit");
                }
                self.emit_line("unreachable");
            }
        }
        Ok(())
    }

    /// Memory-shaped MIR has no sound lowering yet; refuse it in binary output.
    fn check_binary_subset(func: &MirFunction) -> CodegenResult<()> {
        for block in func.blocks.iter().flatten() {
            for stmt in &block.stmts {
                let bad = !Self::stmt_supported(stmt);
                if bad {
                    return unsupported(format!(
                        "`{}`: memory operations (structs, arrays, references, stores) are not yet lowered to binary WASM: {:?}",
                        func.name, stmt.kind
                    ));
                }
            }
        }
        Ok(())
    }

    fn gen_print_imports_wat(&mut self) {
        for (field, params) in PRINT_IMPORTS {
            let p: Vec<String> = params.iter().map(|t| format!("(param {})", t)).collect();
            self.emit_line(&format!(
                "(import \"env\" \"{0}\" (func $__env_{0} {1}))",
                field,
                p.join(" ")
            ));
        }
        for (mod_name, fn_name, params, ret) in self.fl.extern_imports.clone() {
            let mut sig = String::new();
            for p in &params {
                sig.push_str(&format!(" (param {})", self.emit_type(p)));
            }
            if ret != MirType::Void {
                sig.push_str(&format!(" (result {})", self.emit_type(&ret)));
            }
            self.emit_line(&format!(
                "(import \"{}\" \"{}\" (func ${}{}))",
                mod_name, fn_name, fn_name, sig
            ));
        }
    }

    fn gen_data_section(&mut self) {
        if self.fl.pool.is_empty() {
            return;
        }
        let escaped: String = self
            .fl
            .pool
            .iter()
            .map(|b| format!("\\{:02x}", b))
            .collect();
        self.emit_line(&format!("(data (i32.const {}) \"{}\")", POOL_BASE, escaped));
    }

    /// WebAssembly text, from the same instruction selection as the binary.
    pub fn generate_wat(&mut self, mir: &MirModule) -> CodegenResult<GeneratedCode> {
        let stripped = strip_dead_prelude(mir);
        let mir = stripped.as_ref().unwrap_or(mir);
        self.output.clear();
        self.indent = 0;
        self.prepare_module(mir);
        self.gen_module_header(mir);
        self.gen_print_imports_wat();
        if self.wasi {
            self.gen_wasi_imports();
        }
        self.gen_memory();
        self.gen_types(mir);
        self.gen_globals(mir)?;
        self.gen_table(mir);
        if self.wasi {
            self.gen_wasi_helpers();
        }
        for func in &mir.functions {
            self.gen_function(func)?;
        }
        self.gen_data_section();
        self.runtime_wat();
        let (limit, sp, _) = self.layout();
        self.emit_line(&format!("(global $__sp (mut i32) (i32.const {}))", sp));
        self.emit_line(&format!("(global $__heap (mut i32) (i32.const {}))", sp));
        self.emit_line(&format!(
            "(global $__stack_limit i32 (i32.const {}))",
            limit
        ));
        if self.wasi {
            self.gen_wasi_start(mir);
        }
        self.indent -= 1;
        self.emit_line(")");
        Ok(GeneratedCode::new(
            OutputFormat::Wat,
            self.output.as_bytes().to_vec(),
        ))
    }

    fn valtypes(&self, tys: &[MirType]) -> CodegenResult<Vec<u8>> {
        tys.iter()
            .map(|t| wasm_bin::valtype(self.emit_type(t)).map_err(CodegenError::Unsupported))
            .collect()
    }

    /// Binary WebAssembly module (imports `env.print_*` for output).
    pub fn generate_binary(&mut self, mir: &MirModule) -> CodegenResult<Vec<u8>> {
        let stripped = strip_dead_prelude(mir);
        let mir = stripped.as_ref().unwrap_or(mir);
        self.prepare_module(mir);
        let mut spec = ModuleSpec {
            memory_pages: self.memory_pages.max(1),
            ..Default::default()
        };
        let mut global_index: HashMap<String, u32> =
            [("$__sp", 0), ("$__heap", 1), ("$__stack_limit", 2)]
                .iter()
                .map(|(n, i)| (n.to_string(), *i))
                .collect();
        // Module globals follow the three runtime globals, in declaration order.
        let mut user_globals: Vec<(u8, bool, i64)> = Vec::new();
        let mut vec_globals: Vec<String> = Vec::new();
        for g in mir.globals.iter().filter(|g| !g.is_extern_decl) {
            let (vt, bits) = self.global_init_value(g)?;
            let is_vec = matches!(g.ty, MirType::Vec(_));
            global_index.insert(format!("${}", g.name), 3 + user_globals.len() as u32);
            user_globals.push((
                wasm_bin::valtype(vt).map_err(CodegenError::Internal)?,
                g.is_mut || is_vec,
                bits,
            ));
            if is_vec {
                vec_globals.push(g.name.to_string());
            }
        }
        let mut func_index: HashMap<String, u32> = HashMap::new();
        for (field, params) in PRINT_IMPORTS {
            let p = params
                .iter()
                .map(|t| wasm_bin::valtype(t))
                .collect::<Result<Vec<_>, _>>();
            spec.types
                .push((p.map_err(CodegenError::Internal)?, vec![]));
            let ty = spec.types.len() as u32 - 1;
            func_index.insert(format!("__env_{}", field), spec.imports.len() as u32);
            spec.imports.push(("env".into(), field.into(), ty));
        }
        for (mod_name, fn_name, params, ret) in self.fl.extern_imports.clone() {
            let p = self.valtypes(&params)?;
            let r = if ret == MirType::Void {
                vec![]
            } else {
                self.valtypes(&[ret])?
            };
            spec.types.push((p, r));
            let ty = spec.types.len() as u32 - 1;
            func_index.insert(fn_name.clone(), spec.imports.len() as u32);
            spec.imports.push((mod_name, fn_name, ty));
        }
        let defined: Vec<&MirFunction> = mir
            .functions
            .iter()
            .filter(|f| !f.is_declaration())
            .collect();
        for (i, f) in defined.iter().enumerate() {
            func_index.insert(f.name.to_string(), (spec.imports.len() + i) as u32);
        }
        let base = spec.imports.len() + defined.len();
        for (k, rf) in self.rt.funcs.iter().enumerate() {
            func_index.insert(rf.name.clone(), (base + k) as u32);
        }
        for f in defined {
            Self::check_binary_subset(f)?;
            let params = self.valtypes(&f.sig.params)?;
            let results = if f.sig.ret == MirType::Void {
                vec![]
            } else {
                self.valtypes(&[f.sig.ret.clone()])?
            };
            spec.types.push((params, results));
            spec.funcs.push(spec.types.len() as u32 - 1);
            if !f.name.starts_with("__") {
                spec.exports
                    .push((f.name.to_string(), func_index[&*f.name]));
            }
            self.reset_function_state();
            let saved = std::mem::take(&mut self.output);
            self.indent = 0;
            self.gen_locals(f)?;
            self.output.clear();
            self.gen_function_body(f)?;
            let text = std::mem::replace(&mut self.output, saved);
            let mut local_index: HashMap<String, u32> = HashMap::new();
            for i in 0..f.sig.params.len() {
                local_index.insert(format!("$arg{}", i), i as u32);
            }
            let mut locals = Vec::new();
            for (k, (name, ty)) in self.fl.local_decls.iter().enumerate() {
                local_index.insert(name.clone(), (f.sig.params.len() + k) as u32);
                locals.push(wasm_bin::valtype(ty).map_err(CodegenError::Unsupported)?);
            }
            let body =
                wasm_bin::assemble_body(&text, &locals, &local_index, &func_index, &global_index)
                    .map_err(|e| CodegenError::Unsupported(format!("`{}`: {}", f.name, e)))?;
            spec.bodies.push(body);
        }
        for (ty, body) in self.runtime_binary(&func_index, &global_index)? {
            spec.types.push(ty);
            spec.funcs.push(spec.types.len() as u32 - 1);
            spec.bodies.push(body);
        }
        // A `Vec` global starts as an empty vector: a start function sets each
        // one before any export runs (a zero handle would alias address 0).
        if !vec_globals.is_empty() {
            let mut text = String::new();
            for name in &vec_globals {
                text.push_str(&format!("call $__vec_new\nglobal.set ${}\n", name));
            }
            let body =
                wasm_bin::assemble_body(&text, &[], &HashMap::new(), &func_index, &global_index)
                    .map_err(|e| CodegenError::Internal(format!("global initializer: {}", e)))?;
            spec.types.push((vec![], vec![]));
            spec.funcs.push(spec.types.len() as u32 - 1);
            spec.start = Some((spec.imports.len() + spec.bodies.len()) as u32);
            spec.bodies.push(body);
        }
        for n in ["__alloc", "__str_new"] {
            if let Some(i) = func_index.get(n) {
                spec.exports.push((n.to_string(), *i));
            }
        }
        let (limit, sp, pages) = self.layout();
        spec.memory_pages = pages;
        spec.globals.push((0x7f, true, sp as i64));
        spec.globals.push((0x7f, true, sp as i64));
        spec.globals.push((0x7f, false, limit as i64));
        spec.globals.extend(user_globals);
        if !self.fl.pool.is_empty() {
            spec.data.push((POOL_BASE, self.fl.pool.clone()));
        }
        Ok(wasm_bin::encode_module(&spec))
    }
}

impl Backend for WasmBackend {
    fn generate(&mut self, mir: &MirModule) -> CodegenResult<GeneratedCode> {
        let bytes = self.generate_binary(mir)?;
        Ok(GeneratedCode::new(OutputFormat::Wasm, bytes))
    }

    fn target(&self) -> Target {
        Target::Wasm
    }
}
