// ===============================================================================
// BUILDLANG CODE GENERATOR - HLSL BACKEND
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! HLSL code generation backend.
//!
//! Transpiles MIR to HLSL (High Level Shading Language) for use with:
//! - ReShade shader mods
//! - DirectX 11/12 shaders
//! - Unity/Unreal custom shaders
//!
//! Based on the C backend with HLSL-specific type mappings and shader semantics.

use std::collections::{HashMap, HashSet};

use super::{CodegenError, CodegenResult};
use crate::codegen::analysis::structured_cfg::{self, HeaderKind, StructuredCfg};
use crate::codegen::ir::*;

struct ComputeBindings {
    buffer_vars: HashMap<LocalId, String>,
    scalar_vars: HashMap<LocalId, String>,
    workgroup_vars: HashMap<LocalId, String>,
}

/// Supported DirectX HLSL Shader Model targets (SM 5.0 through SM 6.10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HlslShaderModel {
    Sm5_0,
    Sm5_1,
    Sm6_0,
    Sm6_1,
    Sm6_2,
    Sm6_3,
    Sm6_4,
    Sm6_5,
    Sm6_6,
    Sm6_7,
    Sm6_8,
    Sm6_9,
    Sm6_10,
}

impl Default for HlslShaderModel {
    fn default() -> Self {
        Self::Sm6_6
    }
}

impl HlslShaderModel {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let norm = raw.trim().to_ascii_lowercase().replace('.', "_");
        let norm = norm.strip_prefix("sm_").unwrap_or(&norm);
        let norm = norm.strip_prefix("sm").unwrap_or(norm);
        match norm {
            "5_0" => Ok(Self::Sm5_0),
            "5_1" => Ok(Self::Sm5_1),
            "6_0" => Ok(Self::Sm6_0),
            "6_1" => Ok(Self::Sm6_1),
            "6_2" => Ok(Self::Sm6_2),
            "6_3" => Ok(Self::Sm6_3),
            "6_4" => Ok(Self::Sm6_4),
            "6_5" => Ok(Self::Sm6_5),
            "6_6" => Ok(Self::Sm6_6),
            "6_7" => Ok(Self::Sm6_7),
            "6_8" => Ok(Self::Sm6_8),
            "6_9" => Ok(Self::Sm6_9),
            "6_10" => Ok(Self::Sm6_10),
            other => Err(format!(
                "Unknown HLSL shader model '{}'. Supported: 5.0, 5.1, 6.0, 6.1, 6.2, 6.3, 6.4, 6.5, 6.6, 6.7, 6.8, 6.9, 6.10",
                other
            )),
        }
    }

    pub const fn major_minor(self) -> (u8, u8) {
        match self {
            Self::Sm5_0 => (5, 0),
            Self::Sm5_1 => (5, 1),
            Self::Sm6_0 => (6, 0),
            Self::Sm6_1 => (6, 1),
            Self::Sm6_2 => (6, 2),
            Self::Sm6_3 => (6, 3),
            Self::Sm6_4 => (6, 4),
            Self::Sm6_5 => (6, 5),
            Self::Sm6_6 => (6, 6),
            Self::Sm6_7 => (6, 7),
            Self::Sm6_8 => (6, 8),
            Self::Sm6_9 => (6, 9),
            Self::Sm6_10 => (6, 10),
        }
    }

    pub const fn profile_suffix(self) -> &'static str {
        match self {
            Self::Sm5_0 => "5_0",
            Self::Sm5_1 => "5_1",
            Self::Sm6_0 => "6_0",
            Self::Sm6_1 => "6_1",
            Self::Sm6_2 => "6_2",
            Self::Sm6_3 => "6_3",
            Self::Sm6_4 => "6_4",
            Self::Sm6_5 => "6_5",
            Self::Sm6_6 => "6_6",
            Self::Sm6_7 => "6_7",
            Self::Sm6_8 => "6_8",
            Self::Sm6_9 => "6_9",
            Self::Sm6_10 => "6_10",
        }
    }

    pub const fn hex_id(self) -> u32 {
        let (maj, min) = self.major_minor();
        ((maj as u32) << 4) | (min as u32)
    }

    pub const fn supports_dp4a(self) -> bool {
        matches!(
            self,
            Self::Sm6_4
                | Self::Sm6_5
                | Self::Sm6_6
                | Self::Sm6_7
                | Self::Sm6_8
                | Self::Sm6_9
                | Self::Sm6_10
        )
    }

    pub const fn supports_linalg_matrix(self) -> bool {
        matches!(self, Self::Sm6_10)
    }
}

/// HLSL backend for code generation.
pub struct HlslBackend {
    /// Output buffer.
    output: String,
    /// Indentation level.
    indent: usize,
    /// Inlined expression strings for single-use temps (interior mutability for &self access).
    inlined_exprs: std::cell::RefCell<std::collections::HashMap<u32, String>>,
    /// Locals identified as single-use temps that will be inlined.
    single_use_temps: std::collections::HashSet<u32>,
    /// Locals whose declaration can be folded into their first assignment.
    /// (assigned exactly once, at function body top level)
    fold_decl: std::collections::HashSet<u32>,
    /// Locals that have already been declared (via folded assignment).
    declared: std::collections::HashSet<u32>,
    /// True when emitting a ReShade `.fx` effect (`generate_reshade`).
    reshade_mode: bool,
    /// Target DirectX HLSL Shader Model (5.0 through 6.10).
    shader_model: HlslShaderModel,
    /// Register counters for compute shader SRV (`tN`), UAV (`uN`), and CBV (`bN`) slots.
    next_srv_reg: u32,
    next_uav_reg: u32,
    next_cbv_reg: u32,
}

impl HlslBackend {
    pub fn new() -> Self {
        Self::with_shader_model(HlslShaderModel::default())
    }

    pub fn with_shader_model(shader_model: HlslShaderModel) -> Self {
        Self {
            output: String::new(),
            indent: 0,
            inlined_exprs: std::cell::RefCell::new(std::collections::HashMap::new()),
            single_use_temps: std::collections::HashSet::new(),
            fold_decl: std::collections::HashSet::new(),
            declared: std::collections::HashSet::new(),
            reshade_mode: false,
            shader_model,
            next_srv_reg: 0,
            next_uav_reg: 0,
            next_cbv_reg: 0,
        }
    }

    /// Count how many times each local is used across all blocks.
    fn compute_use_counts(blocks: &[MirBlock]) -> std::collections::HashMap<u32, u32> {
        let mut counts = std::collections::HashMap::new();

        fn count_value(val: &MirValue, counts: &mut std::collections::HashMap<u32, u32>) {
            if let MirValue::Local(id) = val {
                *counts.entry(id.0).or_insert(0) += 1;
            }
        }

        fn count_rvalue(rv: &MirRValue, counts: &mut std::collections::HashMap<u32, u32>) {
            match rv {
                MirRValue::Use(v) => count_value(v, counts),
                MirRValue::BinaryOp { left, right, .. } => {
                    count_value(left, counts);
                    count_value(right, counts);
                }
                MirRValue::UnaryOp { operand, .. } => count_value(operand, counts),
                MirRValue::Aggregate { operands, .. } => {
                    for op in operands {
                        count_value(op, counts);
                    }
                }
                MirRValue::FieldAccess { base, .. } => count_value(base, counts),
                MirRValue::Cast { value, .. } => count_value(value, counts),
                _ => {}
            }
        }

        for block in blocks {
            for stmt in &block.stmts {
                if let MirStmtKind::Assign { value, .. } = &stmt.kind {
                    count_rvalue(value, &mut counts);
                }
            }
            if let Some(term) = &block.terminator {
                match term {
                    MirTerminator::Return(Some(v)) => count_value(v, &mut counts),
                    MirTerminator::If { cond, .. } => count_value(cond, &mut counts),
                    MirTerminator::Call { args, .. } => {
                        for a in args {
                            count_value(a, &mut counts);
                        }
                    }
                    _ => {}
                }
            }
        }
        counts
    }

    /// Identify single-use temporaries that can be inlined.
    /// A local is inlineable iff: assigned exactly once, used exactly once, is a temp, and is pure.
    fn compute_inlineable_temps(
        blocks: &[MirBlock],
        locals: &[MirLocal],
        use_counts: &std::collections::HashMap<u32, u32>,
    ) -> std::collections::HashSet<u32> {
        // Count how many times each local is ASSIGNED (must be exactly 1 for safe inlining)
        let mut assign_counts: std::collections::HashMap<u32, u32> =
            std::collections::HashMap::new();
        for block in blocks {
            for stmt in &block.stmts {
                if let MirStmtKind::Assign { dest, .. } = &stmt.kind {
                    *assign_counts.entry(dest.0).or_insert(0) += 1;
                }
            }
            if let Some(MirTerminator::Call {
                dest: Some(dest_id),
                ..
            }) = &block.terminator
            {
                *assign_counts.entry(dest_id.0).or_insert(0) += 1;
            }
        }

        let mut inlineable = std::collections::HashSet::new();
        for block in blocks {
            for stmt in &block.stmts {
                if let MirStmtKind::Assign { dest, value } = &stmt.kind {
                    let use_count = use_counts.get(&dest.0).copied().unwrap_or(0);
                    let def_count = assign_counts.get(&dest.0).copied().unwrap_or(0);
                    if use_count == 1 && def_count == 1 {
                        // Check it's a compiler temp (name starts with _)
                        let name = locals
                            .iter()
                            .find(|l| l.id == *dest)
                            .and_then(|l| l.name.as_ref());
                        let is_temp = match name {
                            Some(n) => {
                                n.starts_with('_')
                                    || n.as_ref().chars().next().map_or(true, |c| c == '_')
                            }
                            None => true, // unnamed locals are temps
                        };
                        // Only inline pure expressions (not used for control flow side effects)
                        let is_pure = matches!(
                            value,
                            MirRValue::Use(_)
                                | MirRValue::BinaryOp { .. }
                                | MirRValue::UnaryOp { .. }
                                | MirRValue::FieldAccess { .. }
                                | MirRValue::Cast { .. }
                                | MirRValue::Aggregate { .. }
                        );
                        if is_temp && is_pure {
                            inlineable.insert(dest.0);
                        }
                    }
                }
            }
            // Also check Call terminator destinations (single-use call results)
            if let Some(MirTerminator::Call {
                dest: Some(dest_id),
                ..
            }) = &block.terminator
            {
                let use_count = use_counts.get(&dest_id.0).copied().unwrap_or(0);
                let def_count = assign_counts.get(&dest_id.0).copied().unwrap_or(0);
                if use_count == 1 && def_count == 1 {
                    let name = locals
                        .iter()
                        .find(|l| l.id == *dest_id)
                        .and_then(|l| l.name.as_ref());
                    let is_temp = match name {
                        Some(n) => n.starts_with('_') || n.as_ref().starts_with('_'),
                        None => true,
                    };
                    if is_temp {
                        inlineable.insert(dest_id.0);
                    }
                }
            }
        }
        inlineable
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.output.push_str("    ");
        }
    }

    fn writeln(&mut self, s: &str) {
        self.write_indent();
        self.output.push_str(s);
        self.output.push('\n');
    }

    /// Generate HLSL from a MIR module.
    pub fn generate(&mut self, module: &MirModule) -> CodegenResult<String> {
        self.output.clear();
        self.reshade_mode = false;
        self.next_srv_reg = 0;
        self.next_uav_reg = 0;
        self.next_cbv_reg = 0;

        // Header
        let (sm_maj, sm_min) = self.shader_model.major_minor();
        let sm_suffix = self.shader_model.profile_suffix();
        let sm_hex = self.shader_model.hex_id();
        self.output.push_str("// Generated by BuildLang Compiler\n");
        self.output.push_str(&format!(
            "// Target: HLSL Shader Model {}.{} (profile: cs_{}, ps_{}, vs_{}, hex: 0x{:02X})\n",
            sm_maj, sm_min, sm_suffix, sm_suffix, sm_suffix, sm_hex
        ));
        self.output.push_str("// Do not edit manually\n");
        self.output.push_str(&format!(
            "#define BLD_HLSL_SM_MAJOR {}\n#define BLD_HLSL_SM_MINOR {}\n#define BLD_HLSL_SHADER_MODEL_HEX 0x{:02X}u\n",
            sm_maj, sm_min, sm_hex
        ));
        if self.shader_model.supports_dp4a() {
            self.output.push_str("#define BLD_HLSL_HAS_DP4A 1\n");
        }
        if self.shader_model >= HlslShaderModel::Sm6_6 {
            self.output
                .push_str("#define BLD_HLSL_HAS_DYNAMIC_RESOURCES 1\n");
        }
        if self.shader_model >= HlslShaderModel::Sm6_8 {
            self.output.push_str("#define BLD_HLSL_HAS_WORK_GRAPHS 1\n");
        }
        if self.shader_model >= HlslShaderModel::Sm6_9 {
            self.output
                .push_str("#define BLD_HLSL_HAS_SER_LONG_VECTORS 1\n");
        }
        if self.shader_model.supports_linalg_matrix() {
            self.output.push_str(
                "#define BLD_HLSL_HAS_LINALG_MATRIX 1\n\
                 #define BLD_HLSL_HAS_UAV_DEPTH 1\n\
                 #define BLD_HLSL_HAS_FLEXIBLE_GROUPSHARED 1\n\
                 #define BLD_HLSL_HAS_SHADER_BREAKPOINTS 1\n",
            );
        }
        self.output.push('\n');

        // Uniform declarations
        self.generate_uniforms(&module.uniforms);

        // Struct definitions
        for ty in &module.types {
            self.generate_struct(ty)?;
        }

        let compute_count = module
            .functions
            .iter()
            .filter(|f| !f.is_declaration() && matches!(f.shader_stage, Some(ShaderStage::Compute)))
            .count();

        // Function definitions
        for func in &module.functions {
            if !func.is_declaration() {
                if matches!(func.shader_stage, Some(ShaderStage::Compute)) {
                    self.generate_compute_function(func, compute_count > 1)?;
                } else {
                    self.generate_function(func)?;
                }
            }
        }

        Ok(self.output.clone())
    }

    /// Generate a complete ReShade .fx effect file.
    /// Includes ReShade.fxh, generates all shader functions, and adds
    /// a technique/pass block. If a #[fragment] function exists, it's
    /// wired as the pixel shader; otherwise a template is generated.
    pub fn generate_reshade(&mut self, module: &MirModule) -> CodegenResult<String> {
        self.output.clear();
        self.reshade_mode = true;

        // ReShade header
        self.output.push_str("// Generated by BuildLang Compiler\n");
        self.output.push_str("// Target: ReShade Effect (.fx)\n");
        self.output
            .push_str("// Do not edit generated functions - regenerate from .bld source\n\n");
        self.output.push_str("#include \"ReShade.fxh\"\n\n");

        // Uniform declarations with ReShade UI annotations
        self.generate_reshade_uniforms(&module.uniforms);

        // Struct definitions
        for ty in &module.types {
            self.generate_struct(ty)?;
        }

        // Function definitions
        for func in &module.functions {
            if !func.is_declaration() {
                self.generate_function(func)?;
            }
        }

        // Check for explicit fragment shader
        let fragment_fn = module
            .functions
            .iter()
            .find(|f| matches!(f.shader_stage, Some(ShaderStage::Fragment)));

        if let Some(frag) = fragment_fn {
            // Wire the fragment function as the pixel shader
            self.writeln(&format!("technique Build_{} {{", frag.name));
            self.indent += 1;
            self.writeln("pass {");
            self.indent += 1;
            self.writeln("VertexShader = PostProcessVS;");
            self.writeln(&format!("PixelShader = {};", frag.name));
            self.indent -= 1;
            self.writeln("}");
            self.indent -= 1;
            self.writeln("}\n");
        } else {
            // Generate pixel shader template + technique
            self.output
                .push_str("// =============================================================\n");
            self.output
                .push_str("// ReShade Integration - customize the pixel shader below\n");
            self.output
                .push_str("// =============================================================\n\n");
            self.output.push_str("float4 PS_Main(float4 pos : SV_Position, float2 texcoord : TEXCOORD) : SV_Target {\n");
            self.output
                .push_str("    float3 color = tex2D(ReShade::BackBuffer, texcoord).rgb;\n");
            self.output
                .push_str("    // TODO: Apply your BuildLang functions to 'color' here\n");
            self.output.push_str("    return float4(color, 1.0);\n");
            self.output.push_str("}\n\n");
            self.output.push_str("technique BuildShader {\n");
            self.output.push_str("    pass {\n");
            self.output
                .push_str("        VertexShader = PostProcessVS;\n");
            self.output.push_str("        PixelShader = PS_Main;\n");
            self.output.push_str("    }\n");
            self.output.push_str("}\n");
        }

        Ok(self.output.clone())
    }

    /// Check if a block (or its descendants) contains a back-edge to the target block.
    /// Used to detect while loop patterns in the MIR control flow graph.
    /// Strip redundant outer parentheses from an expression string.
    fn strip_outer_parens(s: &str) -> &str {
        let t = s.trim();
        if t.len() < 2 || !t.starts_with('(') || !t.ends_with(')') {
            return t;
        }
        let mut depth = 0i32;
        for (i, c) in t.chars().enumerate() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i < t.len() - 1 {
                        return t; // closing paren isn't the last - not a simple wrapper
                    }
                }
                _ => {}
            }
        }
        if depth == 0 {
            &t[1..t.len() - 1]
        } else {
            t
        }
    }

    /// Check if a block (or its descendants) contains a back-edge to the target block.
    /// Only follows FORWARD edges (block ID > target ID) to avoid false positives
    /// from outer loop iterations reaching inner blocks through the outer back-edge.
    fn has_back_edge(from: BlockId, target: BlockId, all_blocks: &[MirBlock]) -> bool {
        let mut visited = std::collections::HashSet::new();
        let mut stack = vec![from];
        while let Some(id) = stack.pop() {
            if visited.contains(&id.0) {
                continue;
            }
            visited.insert(id.0);
            if let Some(block) = all_blocks.iter().find(|b| b.id == id) {
                let follow = |t: &BlockId, stack: &mut Vec<BlockId>| {
                    if *t == target {
                        return true;
                    }
                    // Only follow forward edges to avoid tracing through outer loops
                    if t.0 > target.0 {
                        stack.push(*t);
                    }
                    false
                };
                match &block.terminator {
                    Some(MirTerminator::Goto(t)) => {
                        if follow(t, &mut stack) {
                            return true;
                        }
                    }
                    Some(MirTerminator::Call {
                        target: Some(t), ..
                    }) => {
                        if follow(t, &mut stack) {
                            return true;
                        }
                    }
                    Some(MirTerminator::If {
                        then_block,
                        else_block,
                        ..
                    }) => {
                        if follow(then_block, &mut stack) {
                            return true;
                        }
                        if follow(else_block, &mut stack) {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
        }
        false
    }

    /// Emit plain HLSL uniform declarations.
    fn generate_uniforms(&mut self, uniforms: &[MirUniform]) {
        for u in uniforms {
            let ty_str = self.type_to_hlsl(&u.ty);
            if let Some(ref default) = u.default {
                self.writeln(&format!(
                    "uniform {} {} = {};",
                    ty_str,
                    u.name,
                    self.const_to_hlsl(default)
                ));
            } else {
                self.writeln(&format!("uniform {} {};", ty_str, u.name));
            }
        }
        if !uniforms.is_empty() {
            self.output.push('\n');
        }
    }

    /// Emit ReShade-annotated uniform declarations with UI slider metadata.
    fn generate_reshade_uniforms(&mut self, uniforms: &[MirUniform]) {
        for u in uniforms {
            let ty_str = self.type_to_hlsl(&u.ty);
            let default_str = u
                .default
                .as_ref()
                .map(|d| self.const_to_hlsl(d))
                .unwrap_or_else(|| "0".to_string());

            // Infer smart slider ranges from default value
            let (ui_min, ui_max, ui_step) = if let Some(MirConst::Float(v, _)) = &u.default {
                let abs_v = v.abs();
                if abs_v < 0.01 {
                    ("0.0", "0.1", "0.001")
                } else if abs_v < 0.1 {
                    ("0.0", "1.0", "0.005")
                } else if abs_v <= 1.0 {
                    ("0.0", "2.0", "0.01")
                } else if abs_v <= 10.0 {
                    ("0.0", "20.0", "0.1")
                } else {
                    ("0.0", "100.0", "1.0")
                }
            } else if let Some(MirConst::Int(_, _)) = &u.default {
                ("0", "100", "1")
            } else {
                ("0.0", "1.0", "0.01")
            };

            self.writeln(&format!("uniform {} {} <", ty_str, u.name));
            self.indent += 1;
            self.writeln("ui_type = \"slider\";");
            self.writeln(&format!(
                "ui_min = {}; ui_max = {}; ui_step = {};",
                ui_min, ui_max, ui_step
            ));
            self.writeln(&format!("ui_label = \"{}\";", u.name));
            self.indent -= 1;
            self.writeln(&format!("> = {};", default_str));
            self.output.push('\n');
        }
    }

    fn generate_struct(&mut self, ty: &MirTypeDef) -> CodegenResult<()> {
        // Skip built-in vector types - HLSL has native float2/3/4
        match ty.name.as_ref() {
            "build_vec2" | "build_vec3" | "build_vec4" | "build_mat4" => return Ok(()),
            _ => {}
        }
        match &ty.kind {
            TypeDefKind::Struct { fields, .. } => {
                self.writeln(&format!("struct {} {{", ty.name));
                self.indent += 1;
                for (i, (name, field_ty)) in fields.iter().enumerate() {
                    let fname = name
                        .as_ref()
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| format!("field_{}", i));
                    self.writeln(&format!("{} {};", self.type_to_hlsl(field_ty), fname));
                }
                self.indent -= 1;
                self.writeln("};\n");
            }
            TypeDefKind::Enum {
                variants,
                discriminant_ty,
            } => {
                // Enums as tagged unions (same as C backend)
                let disc_ty = self.type_to_hlsl(discriminant_ty);
                self.writeln(&format!("struct {} {{", ty.name));
                self.indent += 1;
                self.writeln(&format!("{} tag;", disc_ty));
                // Union of variant data
                if variants.iter().any(|v| !v.fields.is_empty()) {
                    self.writeln("// variant data");
                }
                self.indent -= 1;
                self.writeln("};\n");
            }
            _ => {} // Union types not supported in HLSL
        }
        Ok(())
    }

    fn generate_function(&mut self, func: &MirFunction) -> CodegenResult<()> {
        // Skip non-shader main (test harness with printf/println)
        if func.name.as_ref() == "main" && func.shader_stage.is_none() {
            return Ok(());
        }

        // Emit type annotations as comments if any parameter has them
        let has_annotations = func
            .locals
            .iter()
            .any(|l| l.is_param && !l.annotations.is_empty());
        if has_annotations {
            let mut ann_parts = Vec::new();
            for local in func
                .locals
                .iter()
                .filter(|l| l.is_param && !l.annotations.is_empty())
            {
                let name = local
                    .name
                    .as_ref()
                    .map(|n| n.to_string())
                    .unwrap_or_default();
                let anns: Vec<&str> = local.annotations.iter().map(|a| a.as_ref()).collect();
                ann_parts.push(format!("{}: {}", name, anns.join(", ")));
            }
            self.writeln(&format!("// @annotations {}", ann_parts.join("; ")));
        }

        let ret_ty = self.type_to_hlsl(&func.sig.ret);
        let is_fragment = matches!(func.shader_stage, Some(ShaderStage::Fragment));
        let is_vertex = matches!(func.shader_stage, Some(ShaderStage::Vertex));
        let mut bound_sv_position = false;
        let mut bound_texcoord = false;
        let mut next_texcoord: u32 = 0;
        let params: Vec<String> = func
            .sig
            .params
            .iter()
            .enumerate()
            .map(|(i, ty)| {
                let param_name = func
                    .locals
                    .iter()
                    .find(|l| l.is_param && l.id.0 == i as u32)
                    .and_then(|l| l.name.as_ref())
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| format!("p{}", i));

                // Add shader semantics for entry points (DXC requires semantics on every VS/PS param)
                let semantic: String = if func.shader_stage.is_some() || func.name.as_ref() == "main" {
                    match param_name.as_str() {
                        "vertex_id" | "gl_VertexIndex" => " : SV_VertexID".to_string(),
                        "instance_id" => " : SV_InstanceID".to_string(),
                        // Fragment shader: bind screen-space UV / position by type or name
                        "uv" | "texcoord" | "tex_coord" | "coord" if is_fragment => {
                            bound_texcoord = true;
                            let idx = next_texcoord;
                            next_texcoord += 1;
                            if idx == 0 { " : TEXCOORD0".to_string() } else { format!(" : TEXCOORD{}", idx) }
                        }
                        "pos" | "vpos" | "sv_position" if is_fragment => {
                            bound_sv_position = true;
                            " : SV_Position".to_string()
                        }
                        _ if is_fragment
                            && !bound_texcoord
                            && matches!(ty, MirType::Struct(n) if n.as_ref() == "build_vec2") =>
                        {
                            bound_texcoord = true;
                            let idx = next_texcoord;
                            next_texcoord += 1;
                            format!(" : TEXCOORD{}", idx)
                        }
                        _ if is_fragment
                            && !bound_sv_position
                            && matches!(ty, MirType::Struct(n) if n.as_ref() == "build_vec4") =>
                        {
                            bound_sv_position = true;
                            " : SV_Position".to_string()
                        }
                        _ if is_fragment || is_vertex => {
                            let idx = next_texcoord;
                            next_texcoord += 1;
                            if idx == 0 {
                                bound_texcoord = true;
                            }
                            format!(" : TEXCOORD{}", idx)
                        }
                        _ => String::new(),
                    }
                } else {
                    String::new()
                };

                format!("{} {}{}", self.type_to_hlsl(ty), param_name, semantic)
            })
            .collect();

        // Return semantic for shader entry points
        let ret_semantic = if func.shader_stage.is_some() || func.name.as_ref() == "main" {
            match func.shader_stage {
                Some(ShaderStage::Vertex) => " : SV_Position",
                Some(ShaderStage::Fragment) => " : SV_Target0",
                _ => "",
            }
        } else {
            ""
        };

        // Fragment shaders: ensure ReShade PostProcessVS inputs (SV_Position, TEXCOORD) exist
        let mut final_params = params.clone();
        if is_fragment {
            if !bound_sv_position {
                final_params.insert(0, "float4 pos : SV_Position".to_string());
            }
            if self.reshade_mode && !bound_texcoord {
                final_params.insert(1, "float2 texcoord : TEXCOORD".to_string());
            }
        }

        self.writeln(&format!(
            "{} {}({}){} {{",
            ret_ty,
            func.name,
            final_params.join(", "),
            ret_semantic
        ));
        self.indent += 1;

        // Deep expression inlining: identify single-use temps and inline them
        self.inlined_exprs.borrow_mut().clear();
        self.single_use_temps.clear();
        self.fold_decl.clear();
        self.declared.clear();
        if let Some(blocks) = &func.blocks {
            let use_counts = Self::compute_use_counts(blocks);
            self.single_use_temps =
                Self::compute_inlineable_temps(blocks, &func.locals, &use_counts);

            // Identify locals that can have declaration folded into first assignment.
            // Compute the "entry chain" - blocks reachable from block 0 via linear
            // Call/Goto continuations (no branches). Assignments in this chain are top-level.
            let mut entry_chain: std::collections::HashSet<usize> =
                std::collections::HashSet::new();
            entry_chain.insert(0);
            let mut chain_idx = 0usize;
            loop {
                if chain_idx >= blocks.len() {
                    break;
                }
                match &blocks[chain_idx].terminator {
                    Some(MirTerminator::Call {
                        target: Some(t), ..
                    }) => {
                        if let Some(idx) = blocks.iter().position(|b| b.id == *t) {
                            entry_chain.insert(idx);
                            chain_idx = idx;
                            continue;
                        }
                    }
                    Some(MirTerminator::Goto(t)) => {
                        if let Some(idx) = blocks.iter().position(|b| b.id == *t) {
                            if idx > chain_idx {
                                entry_chain.insert(idx);
                                chain_idx = idx;
                                continue;
                            }
                        }
                    }
                    _ => {}
                }
                break;
            }

            let mut assign_counts: std::collections::HashMap<u32, u32> =
                std::collections::HashMap::new();
            let mut entry_assigned: std::collections::HashSet<u32> =
                std::collections::HashSet::new();
            for (bi, block) in blocks.iter().enumerate() {
                let in_entry = entry_chain.contains(&bi);
                for stmt in &block.stmts {
                    if let MirStmtKind::Assign { dest, .. } = &stmt.kind {
                        *assign_counts.entry(dest.0).or_insert(0) += 1;
                        if in_entry {
                            entry_assigned.insert(dest.0);
                        }
                    }
                }
                if let Some(MirTerminator::Call {
                    dest: Some(dest_id),
                    ..
                }) = &block.terminator
                {
                    *assign_counts.entry(dest_id.0).or_insert(0) += 1;
                    if in_entry {
                        entry_assigned.insert(dest_id.0);
                    }
                }
            }
            for local in &func.locals {
                if local.is_param {
                    continue;
                }
                if matches!(local.ty, MirType::Void) {
                    continue;
                }
                if self.single_use_temps.contains(&local.id.0) {
                    continue;
                }
                let name = self.local_name(local.id, &func.locals);
                if name == "_ret" {
                    continue;
                }
                let count = assign_counts.get(&local.id.0).copied().unwrap_or(0);
                // Fold declaration for ANY single-assignment variable
                // (HLSL allows declarations at any point in any scope)
                if count == 1 {
                    self.fold_decl.insert(local.id.0);
                }
            }
        }

        // Local variable declarations - only for locals that can't be folded
        for local in &func.locals {
            if !local.is_param {
                if matches!(local.ty, MirType::Void) {
                    continue;
                }
                let name = self.local_name(local.id, &func.locals);
                if name == "_ret" {
                    continue;
                }
                if self.single_use_temps.contains(&local.id.0) {
                    continue;
                }
                if self.fold_decl.contains(&local.id.0) {
                    continue;
                }
                let ty_str = self.type_to_hlsl(&local.ty);
                self.writeln(&format!("{} {};", ty_str, name));
            }
        }

        // Generate function body from basic blocks
        if let Some(blocks) = &func.blocks {
            // Emit blocks with structured control flow reconstruction
            let mut emitted: std::collections::HashSet<u32> = std::collections::HashSet::new();
            for block in blocks {
                if !emitted.contains(&block.id.0) {
                    self.generate_block_structured(block, blocks, func, &mut emitted)?;
                }
            }

            // Safety return for non-void functions where else-path falls through
            // (e.g., if/else where then returns early but else assigns and drops out)
            if !matches!(func.sig.ret, MirType::Void) {
                let last_is_return = self
                    .output
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .map_or(false, |l| l.trim().starts_with("return"));
                if !last_is_return {
                    if let Some(ret_val) = self.find_return_value(blocks, &func.locals) {
                        self.writeln(&format!("return {};", ret_val));
                    }
                }
            }
        }

        self.indent -= 1;
        self.writeln("}\n");
        Ok(())
    }

    fn generate_block_structured(
        &mut self,
        block: &MirBlock,
        all_blocks: &[MirBlock],
        func: &MirFunction,
        emitted: &mut std::collections::HashSet<u32>,
    ) -> CodegenResult<()> {
        if emitted.contains(&block.id.0) {
            return Ok(());
        }
        emitted.insert(block.id.0);

        // Emit statements with deep expression inlining
        for stmt in &block.stmts {
            if let MirStmtKind::Assign { dest, value } = &stmt.kind {
                if self.single_use_temps.contains(&dest.0) {
                    // Don't emit - store the expression for inlining at use site
                    let expr_str = self.rvalue_to_hlsl(value, func)?;
                    self.inlined_exprs.borrow_mut().insert(dest.0, expr_str);
                    continue;
                }
            }
            self.generate_statement(stmt, func)?;
        }

        // Handle terminator with structured control flow
        if let Some(term) = &block.terminator {
            match term {
                MirTerminator::If {
                    cond,
                    then_block,
                    else_block,
                } => {
                    // Detect while loop pattern: then-branch loops back to current block
                    let is_while = Self::has_back_edge(*then_block, block.id, all_blocks);
                    let cond_raw = self.value_to_hlsl(cond, &func.locals);
                    let cond_str = Self::strip_outer_parens(&cond_raw);

                    if is_while {
                        self.writeln(&format!("while ({}) {{", cond_str));
                        self.indent += 1;
                        if let Some(tb) = all_blocks.iter().find(|b| b.id == *then_block) {
                            self.generate_block_structured(tb, all_blocks, func, emitted)?;
                        }
                        self.indent -= 1;
                        self.writeln("}");
                        if let Some(eb) = all_blocks.iter().find(|b| b.id == *else_block) {
                            self.generate_block_structured(eb, all_blocks, func, emitted)?;
                        }
                    } else {
                        self.writeln(&format!("if ({}) {{", cond_str));
                        self.indent += 1;
                        if let Some(tb) = all_blocks.iter().find(|b| b.id == *then_block) {
                            self.generate_block_structured(tb, all_blocks, func, emitted)?;
                        }
                        self.indent -= 1;
                        self.writeln("} else {");
                        self.indent += 1;
                        if let Some(eb) = all_blocks.iter().find(|b| b.id == *else_block) {
                            self.generate_block_structured(eb, all_blocks, func, emitted)?;
                        }
                        self.indent -= 1;
                        self.writeln("}");
                    }
                }
                MirTerminator::Goto(target) => {
                    // Follow the goto by emitting the target block inline
                    if let Some(tb) = all_blocks.iter().find(|b| b.id == *target) {
                        self.generate_block_structured(tb, all_blocks, func, emitted)?;
                    }
                }
                MirTerminator::Call {
                    func: callee,
                    args,
                    dest,
                    target,
                    ..
                } => {
                    let call_expr = self.generate_call_expr(callee, args, &func.locals);
                    if let Some(dest_id) = dest {
                        if self.single_use_temps.contains(&dest_id.0) {
                            // Inline: store call expression for later substitution
                            self.inlined_exprs.borrow_mut().insert(dest_id.0, call_expr);
                        } else {
                            let dest_name = self.local_name(*dest_id, &func.locals);
                            // Fold declaration with Call result assignment
                            if self.fold_decl.contains(&dest_id.0)
                                && !self.declared.contains(&dest_id.0)
                            {
                                let dest_ty =
                                    func.locals.iter().find(|l| l.id == *dest_id).map(|l| &l.ty);
                                if let Some(ty) = dest_ty {
                                    let ty_str = self.type_to_hlsl(ty);
                                    self.writeln(&format!(
                                        "{} {} = {};",
                                        ty_str, dest_name, call_expr
                                    ));
                                    self.declared.insert(dest_id.0);
                                } else {
                                    self.writeln(&format!("{} = {};", dest_name, call_expr));
                                }
                            } else {
                                self.writeln(&format!("{} = {};", dest_name, call_expr));
                            }
                        }
                    } else {
                        self.writeln(&format!("{};", call_expr));
                    }
                    if let Some(target_id) = target {
                        if let Some(tb) = all_blocks.iter().find(|b| b.id == *target_id) {
                            self.generate_block_structured(tb, all_blocks, func, emitted)?;
                        }
                    }
                }
                MirTerminator::Return(Some(val)) => {
                    // Peephole: "temp = expr; return temp;" → "return expr;"
                    let val_str = self.value_to_hlsl(val, &func.locals);
                    // Find the last non-empty line and check if it assigns to the return value
                    let mut folded = false;
                    let search_pat = format!("{} = ", val_str);
                    // Trim trailing whitespace to find actual last content
                    let trimmed_len = self.output.trim_end().len();
                    if trimmed_len > 0 {
                        // Find start of last line
                        let last_nl = self.output[..trimmed_len].rfind('\n').unwrap_or(0);
                        let line_start = if last_nl == 0 { 0 } else { last_nl + 1 };
                        let last_line = self.output[line_start..trimmed_len].trim();
                        if last_line.contains(&search_pat) && last_line.ends_with(';') {
                            if let Some(eq_pos) = last_line.find(" = ") {
                                let rhs = &last_line[eq_pos + 3..last_line.len() - 1];
                                let rhs_owned = rhs.to_string();
                                self.output.truncate(line_start);
                                self.writeln(&format!("return {};", rhs_owned));
                                folded = true;
                            }
                        }
                    }
                    if !folded {
                        self.writeln(&format!("return {};", val_str));
                    }
                }
                _ => {
                    self.generate_terminator(term, func)?;
                }
            }
        }
        Ok(())
    }

    fn generate_statement(&mut self, stmt: &MirStmt, func: &MirFunction) -> CodegenResult<()> {
        match &stmt.kind {
            MirStmtKind::Assign { dest, value } => {
                // Skip void-typed assignments (unit values, no-ops)
                let dest_ty = func.locals.iter().find(|l| l.id == *dest).map(|l| &l.ty);
                if matches!(dest_ty, Some(MirType::Void)) {
                    return Ok(());
                }
                let dest_name = self.local_name(*dest, &func.locals);
                let val_str = self.rvalue_to_hlsl(value, func)?;
                // Fold declaration with first assignment if eligible
                if self.fold_decl.contains(&dest.0) && !self.declared.contains(&dest.0) {
                    let ty_str = self.type_to_hlsl(dest_ty.unwrap());
                    self.writeln(&format!("{} {} = {};", ty_str, dest_name, val_str));
                    self.declared.insert(dest.0);
                } else {
                    self.writeln(&format!("{} = {};", dest_name, val_str));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn generate_terminator(
        &mut self,
        term: &MirTerminator,
        func: &MirFunction,
    ) -> CodegenResult<()> {
        match term {
            MirTerminator::Return(Some(val)) => {
                let val_str = self.value_to_hlsl(val, &func.locals);
                self.writeln(&format!("return {};", val_str));
            }
            MirTerminator::Return(None) => {
                self.writeln("return;");
            }
            MirTerminator::Goto(_) | MirTerminator::If { .. } => {
                // Handled by generate_block_structured
            }
            MirTerminator::Call {
                func: callee,
                args,
                dest,
                ..
            } => {
                let call_expr = self.generate_call_expr(callee, args, &func.locals);
                if let Some(dest_id) = dest {
                    let dest_name = self.local_name(*dest_id, &func.locals);
                    self.writeln(&format!("{} = {};", dest_name, call_expr));
                } else {
                    self.writeln(&format!("{};", call_expr));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn infer_hlsl_value_type(value: &MirValue, locals: &[MirLocal]) -> Option<MirType> {
        match value {
            MirValue::Local(id) => locals.iter().find(|l| l.id == *id).map(|l| l.ty.clone()),
            MirValue::Const(c) => match c {
                MirConst::Bool(_) => Some(MirType::Bool),
                MirConst::Int(_, ty) | MirConst::Uint(_, ty) | MirConst::Float(_, ty) => {
                    Some(ty.clone())
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn hlsl_shift_mask(ty: Option<&MirType>) -> u32 {
        match ty {
            Some(MirType::Int(IntSize::I8, _)) => 7,
            Some(MirType::Int(IntSize::I16, _)) => 15,
            Some(MirType::Int(IntSize::I64 | IntSize::ISize, _)) => 63,
            _ => 31,
        }
    }

    fn emit_binop_hlsl(
        &self,
        op: BinOp,
        left: &MirValue,
        right: &MirValue,
        l: String,
        r: String,
        locals: &[MirLocal],
    ) -> CodegenResult<String> {
        let left_ty = Self::infer_hlsl_value_type(left, locals);
        let right_ty = Self::infer_hlsl_value_type(right, locals);
        let op_ty = left_ty.as_ref().or(right_ty.as_ref());
        let is_float = op_ty.is_some_and(MirType::is_float);
        let is_int = op_ty.is_some_and(MirType::is_integer);
        match op {
            BinOp::AddChecked
            | BinOp::SubChecked
            | BinOp::MulChecked
            | BinOp::AddSaturating
            | BinOp::SubSaturating
            | BinOp::MulSaturating => Err(CodegenError::Unsupported(format!(
                "MIR operator `{op:?}` is not supported in HLSL shaders"
            ))),
            BinOp::AddWrapping | BinOp::SubWrapping | BinOp::MulWrapping => {
                if !is_int {
                    return Err(CodegenError::Unsupported(format!(
                        "wrapping operator `{op:?}` requires integer operands in HLSL"
                    )));
                }
                let sym = match op {
                    BinOp::AddWrapping => "+",
                    BinOp::SubWrapping => "-",
                    BinOp::MulWrapping => "*",
                    _ => unreachable!(),
                };
                if op_ty.is_some_and(MirType::is_signed) {
                    Ok(format!("asint((asuint({l}) {sym} asuint({r})))"))
                } else {
                    Ok(format!("({l} {sym} {r})"))
                }
            }
            BinOp::Rem if is_float => Ok(format!("fmod({l}, {r})")),
            BinOp::Pow => {
                if is_int {
                    return Err(CodegenError::Unsupported(
                        "integer `Pow` is not supported in HLSL shaders".to_string(),
                    ));
                }
                Ok(format!("pow({l}, {r})"))
            }
            BinOp::Shl | BinOp::Shr => {
                let mask = Self::hlsl_shift_mask(left_ty.as_ref());
                let sym = if matches!(op, BinOp::Shl) { "<<" } else { ">>" };
                Ok(format!("({l} {sym} ((uint)({r}) & {mask}u))"))
            }
            BinOp::Add => Ok(format!("({l} + {r})")),
            BinOp::Sub => Ok(format!("({l} - {r})")),
            BinOp::Mul => Ok(format!("({l} * {r})")),
            BinOp::Div => Ok(format!("({l} / {r})")),
            BinOp::Rem => Ok(format!("({l} % {r})")),
            BinOp::Eq => Ok(format!("({l} == {r})")),
            BinOp::Ne => Ok(format!("({l} != {r})")),
            BinOp::Lt => Ok(format!("({l} < {r})")),
            BinOp::Le => Ok(format!("({l} <= {r})")),
            BinOp::Gt => Ok(format!("({l} > {r})")),
            BinOp::Ge => Ok(format!("({l} >= {r})")),
            BinOp::BitAnd => Ok(format!("({l} & {r})")),
            BinOp::BitOr => Ok(format!("({l} | {r})")),
            BinOp::BitXor => Ok(format!("({l} ^ {r})")),
        }
    }

    fn emit_cast_hlsl(
        &self,
        kind: CastKind,
        value: &MirValue,
        v: String,
        ty: &MirType,
        locals: &[MirLocal],
    ) -> String {
        if matches!(kind, CastKind::Transmute) {
            let from_ty = Self::infer_hlsl_value_type(value, locals);
            match (from_ty.as_ref(), ty) {
                (Some(MirType::Float(FloatSize::F32)), MirType::Int(IntSize::I32, false)) => {
                    return format!("asuint({v})");
                }
                (Some(MirType::Float(FloatSize::F32)), MirType::Int(IntSize::I32, true)) => {
                    return format!("asint({v})");
                }
                (Some(MirType::Int(IntSize::I32, _)), MirType::Float(FloatSize::F32)) => {
                    return format!("asfloat({v})");
                }
                _ => {}
            }
        }
        let t = self.type_to_hlsl(ty);
        format!("({t})({v})")
    }

    fn rvalue_to_hlsl(&self, rvalue: &MirRValue, func: &MirFunction) -> CodegenResult<String> {
        match rvalue {
            MirRValue::Use(val) => Ok(self.value_to_hlsl(val, &func.locals)),
            MirRValue::BinaryOp { op, left, right } => {
                let l = self.value_to_hlsl(left, &func.locals);
                let r = self.value_to_hlsl(right, &func.locals);
                self.emit_binop_hlsl(*op, left, right, l, r, &func.locals)
            }
            MirRValue::UnaryOp { op, operand } => {
                let v = self.value_to_hlsl(operand, &func.locals);
                Ok(match op {
                    UnaryOp::Neg => format!("(-{})", v),
                    UnaryOp::Not => format!("(!{})", v),
                    UnaryOp::BitNot => format!("(~{})", v),
                })
            }
            MirRValue::Aggregate { kind, operands } => match kind {
                AggregateKind::Struct(name) => {
                    // HLSL struct initialization
                    let fields: Vec<String> = operands
                        .iter()
                        .map(|o| self.value_to_hlsl(o, &func.locals))
                        .collect();

                    // Map build_vec types to HLSL constructors
                    Ok(match name.as_ref() {
                        "build_vec2" => format!("float2({})", fields.join(", ")),
                        "build_vec3" => format!("float3({})", fields.join(", ")),
                        "build_vec4" => format!("float4({})", fields.join(", ")),
                        _ => format!("{{ {} }}", fields.join(", ")),
                    })
                }
                other => Err(CodegenError::Unsupported(format!(
                    "aggregate kind `{other:?}` is not supported in HLSL"
                ))),
            },
            MirRValue::FieldAccess {
                base, field_name, ..
            } => {
                let b = self.value_to_hlsl(base, &func.locals);
                Ok(format!("{}.{}", b, field_name))
            }
            MirRValue::Cast { kind, value, ty } => {
                let v = self.value_to_hlsl(value, &func.locals);
                Ok(self.emit_cast_hlsl(*kind, value, v, ty, &func.locals))
            }
            other => Err(CodegenError::Unsupported(format!(
                "rvalue `{other:?}` is not supported in HLSL"
            ))),
        }
    }

    fn value_to_hlsl(&self, value: &MirValue, locals: &[MirLocal]) -> String {
        match value {
            MirValue::Local(id) => {
                // Check for inlined expression (single-use temp)
                if let Some(expr) = self.inlined_exprs.borrow().get(&id.0) {
                    return expr.clone();
                }
                self.local_name(*id, locals)
            }
            MirValue::Const(c) => self.const_to_hlsl(c),
            MirValue::Global(name) | MirValue::Function(name) => {
                // Map C runtime functions to HLSL equivalents
                match name.as_ref() {
                    // Math
                    "fabs" | "fabsf" => "abs".to_string(),
                    "sqrtf" => "sqrt".to_string(),
                    "sinf" => "sin".to_string(),
                    "cosf" => "cos".to_string(),
                    "tanf" => "tan".to_string(),
                    "expf" => "exp".to_string(),
                    "exp2f" => "exp2".to_string(),
                    "logf" => "log".to_string(),
                    "log2f" => "log2".to_string(),
                    "powf" => "pow".to_string(),
                    "floorf" => "floor".to_string(),
                    "ceilf" => "ceil".to_string(),
                    "roundf" => "round".to_string(),
                    "truncf" => "trunc".to_string(),
                    "fma" | "fmaf" => "mad".to_string(),
                    // Bitcasts
                    "build_f32_to_bits" => "asuint".to_string(),
                    "build_f32_from_bits" => "asfloat".to_string(),
                    // Vector math
                    "build_dot2" | "build_dot3" | "build_dot4" => "dot".to_string(),
                    "build_normalize2" | "build_normalize3" | "build_normalize4" => {
                        "normalize".to_string()
                    }
                    "build_length2" | "build_length3" | "build_length4" => "length".to_string(),
                    "build_cross" => "cross".to_string(),
                    "build_reflect3" => "reflect".to_string(),
                    // Interpolation
                    "build_mix" | "build_lerp2" | "build_lerp3" | "build_lerp4" => {
                        "lerp".to_string()
                    }
                    // Shader math
                    "build_clampf" | "build_clamp3" | "build_clamp_i32" | "build_clamp_u32" => {
                        "clamp".to_string()
                    }
                    "build_smoothstep" => "smoothstep".to_string(),
                    "build_fract" => "frac".to_string(),
                    "build_step" => "step".to_string(),
                    // Min/max
                    "fmin" | "fminf" | "build_min_f64" | "build_min_f32" | "build_min_i32"
                    | "build_min_i64" | "build_min_u32" => "min".to_string(),
                    "fmax" | "fmaxf" | "build_max_f64" | "build_max_f32" | "build_max_i32"
                    | "build_max_i64" | "build_max_u32" => "max".to_string(),
                    // Texture sampling
                    "texture_sample" | "build_texture_sample" => "tex2D".to_string(),
                    // Vector constructors (mapped by aggregate, but handle if called as function)
                    "build_vec2_new" => "float2".to_string(),
                    "build_vec3_new" => "float3".to_string(),
                    "build_vec4_new" => "float4".to_string(),
                    // Matrix
                    "build_mat4_mul" | "build_mat4_mul_vec4" => "mul".to_string(),
                    // Strip build_ prefix for functions that map directly
                    _ => name.to_string(),
                }
            }
        }
    }

    fn const_to_hlsl(&self, c: &MirConst) -> String {
        match c {
            MirConst::Bool(true) => "true".to_string(),
            MirConst::Bool(false) => "false".to_string(),
            MirConst::Int(v, _) => format!("{}", v),
            MirConst::Uint(v, _) => format!("{}u", v),
            MirConst::Float(v, ty) => {
                let suffix = if matches!(ty, MirType::Float(FloatSize::F32)) {
                    "f"
                } else {
                    ""
                };
                if v.fract() == 0.0 {
                    format!("{}.0{}", v, suffix)
                } else {
                    format!("{}{}", v, suffix)
                }
            }
            MirConst::Unit => "0".to_string(),
            _ => "0".to_string(),
        }
    }

    /// Convert MIR type to HLSL type name.
    fn type_to_hlsl(&self, ty: &MirType) -> String {
        match ty {
            MirType::Void => "void".to_string(),
            MirType::Bool => "bool".to_string(),
            MirType::Int(size, signed) => {
                match (size, signed) {
                    (IntSize::I32, true) => "int".to_string(),
                    (IntSize::I32, false) => "uint".to_string(),
                    _ => "int".to_string(), // HLSL primarily uses int/uint
                }
            }
            MirType::Float(FloatSize::F32) => "float".to_string(),
            MirType::Float(FloatSize::F64) => "float".to_string(), // HLSL uses float (no double in SM5)
            MirType::Struct(name) => {
                // Map BuildLang built-in types to HLSL types
                match name.as_ref() {
                    "build_vec2" => "float2".to_string(),
                    "build_vec3" => "float3".to_string(),
                    "build_vec4" => "float4".to_string(),
                    "build_mat4" => "float4x4".to_string(),
                    "BuildString" => "string".to_string(), // Not really valid in HLSL
                    _ => name.to_string(),
                }
            }
            MirType::Ptr(_) => "int".to_string(), // No pointers in HLSL
            MirType::Array(elem, len) => {
                format!("{}[{}]", self.type_to_hlsl(elem), len)
            }
            MirType::Texture2D(_) => "Texture2D".to_string(),
            MirType::Sampler => "SamplerState".to_string(),
            _ => "float".to_string(),
        }
    }

    /// Generate a function call expression, with special handling for intrinsics.
    fn generate_call_expr(
        &self,
        callee: &MirValue,
        args: &[MirValue],
        locals: &[MirLocal],
    ) -> String {
        // Check for tex2d - insert backbuffer as first argument
        let callee_name = match callee {
            MirValue::Function(name) | MirValue::Global(name) => Some(name.as_ref()),
            _ => None,
        };
        let callee_str = self.value_to_hlsl(callee, locals);
        let arg_strs: Vec<String> = args.iter().map(|a| self.value_to_hlsl(a, locals)).collect();

        match callee_name {
            Some("tex2d") => {
                // tex2d(uv) → tex2D(ReShade::BackBuffer, uv)
                format!("tex2D(ReShade::BackBuffer, {})", arg_strs.join(", "))
            }
            Some("tex2d_depth") => {
                // tex2d_depth(uv) → ReShade::GetLinearizedDepth(uv)
                format!("ReShade::GetLinearizedDepth({})", arg_strs.join(", "))
            }
            _ => {
                format!("{}({})", callee_str, arg_strs.join(", "))
            }
        }
    }

    /// Find the return value expression from any Return terminator in the function.
    fn find_return_value(&self, blocks: &[MirBlock], locals: &[MirLocal]) -> Option<String> {
        for block in blocks {
            if let Some(MirTerminator::Return(Some(val))) = &block.terminator {
                return Some(self.value_to_hlsl(val, locals));
            }
        }
        None
    }

    fn local_name(&self, id: LocalId, locals: &[MirLocal]) -> String {
        locals
            .iter()
            .find(|l| l.id == id)
            .and_then(|l| l.name.as_ref())
            .map(|n| {
                // Escape HLSL reserved words (including `in`/`out`/`inout` parameter modifiers)
                match n.as_ref() {
                    "in" | "out" | "inout" | "input" | "output" | "register" | "texture"
                    | "sampler" | "point" | "line" | "triangle" | "sample" | "matrix"
                    | "vector" | "linear" | "precise" | "groupshared" => format!("_{}", n),
                    _ => n.to_string(),
                }
            })
            .unwrap_or_else(|| format!("_{}", id.0))
    }

    // =========================================================================
    // DirectX SM 6.0 Compute Shader Emission (`#[compute]`)
    // =========================================================================

    fn generate_compute_function(
        &mut self,
        func: &MirFunction,
        prefix_bindings: bool,
    ) -> CodegenResult<()> {
        let bindings = self.emit_compute_bindings(func, prefix_bindings)?;

        let wg = Self::resolve_compute_workgroup_size(func);
        self.writeln(&format!("[numthreads({}, {}, {})]", wg[0], wg[1], wg[2]));

        let mut builtins = Vec::new();
        if Self::compute_reads_nullary(func, |op| matches!(op, NullaryOp::ThreadIndex(_))) {
            builtins.push("uint3 _bl_gid : SV_DispatchThreadID".to_string());
        }
        if Self::compute_reads_nullary(func, |op| matches!(op, NullaryOp::LocalInvocationId(_))) {
            builtins.push("uint3 _bl_lid : SV_GroupThreadID".to_string());
        }
        if Self::compute_reads_nullary(func, |op| matches!(op, NullaryOp::WorkgroupId(_))) {
            builtins.push("uint3 _bl_wid : SV_GroupID".to_string());
        }

        self.writeln(&format!("void {}({}) {{", func.name, builtins.join(", ")));
        self.indent += 1;

        for local in &func.locals {
            if local.is_param
                || matches!(local.ty, MirType::Void)
                || bindings.workgroup_vars.contains_key(&local.id)
            {
                continue;
            }
            let name = self.local_name(local.id, &func.locals);
            let ty_str = self.type_to_hlsl(&local.ty);
            self.writeln(&format!("{ty_str} {name};"));
        }

        if let Some(blocks) = &func.blocks {
            let cfg = structured_cfg::analyze(blocks);
            let mut visited = HashSet::new();
            if let Some(entry) = blocks.first() {
                self.emit_compute_region(
                    entry.id,
                    None,
                    blocks,
                    func,
                    &cfg,
                    &bindings,
                    &mut visited,
                )?;
            }
        }

        self.indent -= 1;
        self.writeln("}\n");
        Ok(())
    }

    fn emit_compute_bindings(
        &mut self,
        func: &MirFunction,
        prefix_bindings: bool,
    ) -> CodegenResult<ComputeBindings> {
        let written = Self::find_written_buffer_params(func);
        let param_locals: Vec<&MirLocal> = func.locals.iter().filter(|l| l.is_param).collect();

        let mut buffer_vars = HashMap::new();
        let mut scalar_vars = HashMap::new();
        let mut scalar_decls: Vec<(String, String)> = Vec::new();

        for (idx, param_ty) in func.sig.params.iter().enumerate() {
            let local = param_locals.get(idx).copied();
            let raw_name = local
                .map(|l| self.local_name(l.id, &func.locals))
                .unwrap_or_else(|| format!("p{idx}"));
            let var_name = if prefix_bindings {
                format!("{}_{raw_name}", func.name)
            } else {
                raw_name.clone()
            };

            if let Some(elem_ty) = Self::compute_buffer_elem_type(param_ty) {
                let elem_hlsl = self.type_to_hlsl(elem_ty);
                let is_writable = local.is_some_and(|l| l.is_mut || written.contains(&l.id));
                if is_writable {
                    let reg = self.next_uav_reg;
                    self.next_uav_reg += 1;
                    self.writeln(&format!(
                        "RWStructuredBuffer<{elem_hlsl}> {var_name} : register(u{reg});"
                    ));
                } else {
                    let reg = self.next_srv_reg;
                    self.next_srv_reg += 1;
                    self.writeln(&format!(
                        "StructuredBuffer<{elem_hlsl}> {var_name} : register(t{reg});"
                    ));
                }
                if let Some(l) = local {
                    buffer_vars.insert(l.id, var_name);
                }
            } else {
                let hty = self.type_to_hlsl(param_ty);
                scalar_decls.push((var_name.clone(), hty));
                if let Some(l) = local {
                    scalar_vars.insert(l.id, var_name);
                }
            }
        }

        if !scalar_decls.is_empty() {
            let reg = self.next_cbv_reg;
            self.next_cbv_reg += 1;
            self.writeln(&format!(
                "cbuffer _Params_{} : register(b{reg}) {{",
                func.name
            ));
            self.indent += 1;
            for (fname, fty) in &scalar_decls {
                self.writeln(&format!("{fty} {fname};"));
            }
            self.indent -= 1;
            self.writeln("};");
        }

        let mut workgroup_vars = HashMap::new();
        for local in &func.locals {
            if let Some(count) = Self::compute_workgroup_array_len(local) {
                let elem_ty = match &local.ty {
                    MirType::Array(inner, _) | MirType::Slice(inner) => inner.as_ref(),
                    MirType::Ptr(inner) => match inner.as_ref() {
                        MirType::Array(e, _) | MirType::Slice(e) => e.as_ref(),
                        other => other,
                    },
                    other => other,
                };
                let elem_hlsl = self.type_to_hlsl(elem_ty);
                let raw = self.local_name(local.id, &func.locals);
                let wg_name = if prefix_bindings {
                    format!("{}_{raw}", func.name)
                } else {
                    raw
                };
                self.writeln(&format!("groupshared {elem_hlsl} {wg_name}[{count}];"));
                workgroup_vars.insert(local.id, wg_name);
            }
        }

        if !buffer_vars.is_empty() || !scalar_decls.is_empty() || !workgroup_vars.is_empty() {
            self.output.push('\n');
        }

        Ok(ComputeBindings {
            buffer_vars,
            scalar_vars,
            workgroup_vars,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_compute_region(
        &mut self,
        start: BlockId,
        stop_at: Option<BlockId>,
        blocks: &[MirBlock],
        func: &MirFunction,
        cfg: &StructuredCfg,
        bindings: &ComputeBindings,
        visited: &mut HashSet<BlockId>,
    ) -> CodegenResult<()> {
        let mut current = Some(start);
        while let Some(bid) = current {
            if stop_at == Some(bid) || !visited.insert(bid) {
                break;
            }
            let Some(block) = blocks.iter().find(|b| b.id == bid) else {
                break;
            };
            match cfg.header(bid) {
                Some(HeaderKind::Loop { merge, .. }) => {
                    let Some(MirTerminator::If {
                        cond,
                        then_block,
                        else_block,
                    }) = &block.terminator
                    else {
                        return Err(CodegenError::InvalidMir(
                            "HLSL compute loop header missing If terminator".to_string(),
                        ));
                    };
                    self.writeln("while (true) {");
                    self.indent += 1;
                    self.emit_compute_stmts(block, func, bindings)?;
                    let cond_s = self.compute_value_to_hlsl(cond, &func.locals, bindings);
                    let (body_block, exit_block, negate) = if *else_block == merge {
                        (*then_block, *else_block, true)
                    } else {
                        (*else_block, *then_block, false)
                    };
                    if negate {
                        self.writeln(&format!("if (!({cond_s})) {{ break; }}"));
                    } else {
                        self.writeln(&format!("if ({cond_s}) {{ break; }}"));
                    }
                    self.emit_compute_region(
                        body_block,
                        Some(bid),
                        blocks,
                        func,
                        cfg,
                        bindings,
                        visited,
                    )?;
                    self.indent -= 1;
                    self.writeln("}");
                    current = Some(exit_block);
                }
                Some(HeaderKind::Selection { merge }) => {
                    self.emit_compute_stmts(block, func, bindings)?;
                    let Some(MirTerminator::If {
                        cond,
                        then_block,
                        else_block,
                    }) = &block.terminator
                    else {
                        return Err(CodegenError::InvalidMir(
                            "HLSL compute selection header missing If terminator".to_string(),
                        ));
                    };
                    let cond_s = self.compute_value_to_hlsl(cond, &func.locals, bindings);
                    self.writeln(&format!("if ({cond_s}) {{"));
                    self.indent += 1;
                    self.emit_compute_region(
                        *then_block,
                        Some(merge),
                        blocks,
                        func,
                        cfg,
                        bindings,
                        visited,
                    )?;
                    self.indent -= 1;
                    if *else_block != merge {
                        self.writeln("} else {");
                        self.indent += 1;
                        self.emit_compute_region(
                            *else_block,
                            Some(merge),
                            blocks,
                            func,
                            cfg,
                            bindings,
                            visited,
                        )?;
                        self.indent -= 1;
                    }
                    self.writeln("}");
                    current = Some(merge);
                }
                None => {
                    self.emit_compute_stmts(block, func, bindings)?;
                    current = self.emit_compute_plain_terminator(
                        &block.terminator,
                        func,
                        bindings,
                        stop_at,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn emit_compute_stmts(
        &mut self,
        block: &MirBlock,
        func: &MirFunction,
        bindings: &ComputeBindings,
    ) -> CodegenResult<()> {
        for stmt in &block.stmts {
            match &stmt.kind {
                MirStmtKind::Assign { dest, value } => {
                    if bindings.workgroup_vars.contains_key(dest) {
                        continue;
                    }
                    let dest_ty = func.locals.iter().find(|l| l.id == *dest).map(|l| &l.ty);
                    if matches!(dest_ty, Some(MirType::Void)) {
                        continue;
                    }
                    let lhs = self.local_name(*dest, &func.locals);
                    let rhs = self.compute_rvalue_to_hlsl(value, func, bindings)?;
                    self.writeln(&format!("{lhs} = {rhs};"));
                }
                MirStmtKind::IndexStore {
                    base, index, value, ..
                } => {
                    let b = self.compute_value_to_hlsl(base, &func.locals, bindings);
                    let idx = self.compute_value_to_hlsl(index, &func.locals, bindings);
                    let val = self.compute_rvalue_to_hlsl(value, func, bindings)?;
                    self.writeln(&format!("{b}[{idx}] = {val};"));
                }
                MirStmtKind::FieldAssign {
                    base,
                    field_name,
                    value,
                } => {
                    let b = self.local_name(*base, &func.locals);
                    let val = self.compute_rvalue_to_hlsl(value, func, bindings)?;
                    self.writeln(&format!("{b}.{field_name} = {val};"));
                }
                MirStmtKind::WorkgroupBarrier => {
                    self.writeln("GroupMemoryBarrierWithGroupSync();");
                }
                MirStmtKind::StorageLive(_) | MirStmtKind::StorageDead(_) | MirStmtKind::Nop => {}
                _ => {}
            }
        }
        Ok(())
    }

    fn emit_compute_plain_terminator(
        &mut self,
        term: &Option<MirTerminator>,
        func: &MirFunction,
        bindings: &ComputeBindings,
        stop_at: Option<BlockId>,
    ) -> CodegenResult<Option<BlockId>> {
        match term {
            None => Ok(None),
            Some(MirTerminator::Goto(target)) => {
                if stop_at == Some(*target) {
                    Ok(None)
                } else {
                    Ok(Some(*target))
                }
            }
            Some(MirTerminator::Return(_)) | Some(MirTerminator::Unreachable) => {
                self.writeln("return;");
                Ok(None)
            }
            Some(MirTerminator::Call {
                func: callee,
                args,
                dest,
                target,
                ..
            }) => {
                let callee_str = self.compute_value_to_hlsl(callee, &func.locals, bindings);
                let arg_strs: Vec<String> = args
                    .iter()
                    .map(|a| self.compute_value_to_hlsl(a, &func.locals, bindings))
                    .collect();
                let call_expr = format!("{callee_str}({})", arg_strs.join(", "));
                if let Some(d) = dest {
                    let lhs = self.local_name(*d, &func.locals);
                    self.writeln(&format!("{lhs} = {call_expr};"));
                } else {
                    self.writeln(&format!("{call_expr};"));
                }
                Ok(target.filter(|t| stop_at != Some(*t)))
            }
            Some(MirTerminator::Drop { target, .. })
            | Some(MirTerminator::Assert { target, .. }) => Ok(Some(*target)),
            Some(MirTerminator::If { .. }) => Err(CodegenError::Unsupported(
                "unstructured control flow is not supported in HLSL compute shaders".to_string(),
            )),
            Some(MirTerminator::Switch { .. }) => Err(CodegenError::Unsupported(
                "switch terminator is not yet supported in HLSL compute shaders".to_string(),
            )),
            Some(MirTerminator::Resume | MirTerminator::Abort) => Err(CodegenError::Unsupported(
                "abort/unwind is not supported in HLSL compute shaders".to_string(),
            )),
        }
    }

    fn compute_rvalue_to_hlsl(
        &self,
        rv: &MirRValue,
        func: &MirFunction,
        bindings: &ComputeBindings,
    ) -> CodegenResult<String> {
        match rv {
            MirRValue::Use(v) => Ok(self.compute_value_to_hlsl(v, &func.locals, bindings)),
            MirRValue::BinaryOp { op, left, right } => {
                let l = self.compute_value_to_hlsl(left, &func.locals, bindings);
                let r = self.compute_value_to_hlsl(right, &func.locals, bindings);
                self.emit_binop_hlsl(*op, left, right, l, r, &func.locals)
            }
            MirRValue::UnaryOp { op, operand } => {
                let v = self.compute_value_to_hlsl(operand, &func.locals, bindings);
                Ok(match op {
                    UnaryOp::Neg => format!("(-{v})"),
                    UnaryOp::Not => format!("(!{v})"),
                    UnaryOp::BitNot => format!("(~{v})"),
                })
            }
            MirRValue::Cast { kind, value, ty } => {
                let v = self.compute_value_to_hlsl(value, &func.locals, bindings);
                Ok(self.emit_cast_hlsl(*kind, value, v, ty, &func.locals))
            }
            MirRValue::FieldAccess {
                base, field_name, ..
            } => {
                let b = self.compute_value_to_hlsl(base, &func.locals, bindings);
                Ok(format!("{b}.{field_name}"))
            }
            MirRValue::IndexAccess { base, index, .. } => {
                let b = self.compute_value_to_hlsl(base, &func.locals, bindings);
                let i = self.compute_value_to_hlsl(index, &func.locals, bindings);
                Ok(format!("{b}[{i}]"))
            }
            MirRValue::NullaryOp(op, _) => match op {
                NullaryOp::ThreadIndex(0) => Ok("_bl_gid.x".to_string()),
                NullaryOp::ThreadIndex(1) => Ok("_bl_gid.y".to_string()),
                NullaryOp::ThreadIndex(2) => Ok("_bl_gid.z".to_string()),
                NullaryOp::LocalInvocationId(0) => Ok("_bl_lid.x".to_string()),
                NullaryOp::LocalInvocationId(1) => Ok("_bl_lid.y".to_string()),
                NullaryOp::LocalInvocationId(2) => Ok("_bl_lid.z".to_string()),
                NullaryOp::WorkgroupId(0) => Ok("_bl_wid.x".to_string()),
                NullaryOp::WorkgroupId(1) => Ok("_bl_wid.y".to_string()),
                NullaryOp::WorkgroupId(2) => Ok("_bl_wid.z".to_string()),
                other => Err(CodegenError::Unsupported(format!(
                    "nullary op `{other:?}` is not supported in HLSL compute shaders"
                ))),
            },
            MirRValue::Aggregate { kind, operands } => {
                let ops: Vec<String> = operands
                    .iter()
                    .map(|o| self.compute_value_to_hlsl(o, &func.locals, bindings))
                    .collect();
                match kind {
                    AggregateKind::Struct(name) => match name.as_ref() {
                        "build_vec2" => Ok(format!("float2({})", ops.join(", "))),
                        "build_vec3" => Ok(format!("float3({})", ops.join(", "))),
                        "build_vec4" => Ok(format!("float4({})", ops.join(", "))),
                        _ => Ok(format!("{{ {} }}", ops.join(", "))),
                    },
                    other => Err(CodegenError::Unsupported(format!(
                        "aggregate kind `{other:?}` is not supported in HLSL compute shaders"
                    ))),
                }
            }
            other => Err(CodegenError::Unsupported(format!(
                "rvalue `{other:?}` is not supported in HLSL compute shaders"
            ))),
        }
    }

    fn compute_value_to_hlsl(
        &self,
        value: &MirValue,
        locals: &[MirLocal],
        bindings: &ComputeBindings,
    ) -> String {
        match value {
            MirValue::Local(id) => {
                if let Some(buf) = bindings.buffer_vars.get(id) {
                    return buf.clone();
                }
                if let Some(wg) = bindings.workgroup_vars.get(id) {
                    return wg.clone();
                }
                if let Some(sc) = bindings.scalar_vars.get(id) {
                    return sc.clone();
                }
                self.local_name(*id, locals)
            }
            MirValue::Const(c) => self.const_to_hlsl(c),
            MirValue::Global(name) | MirValue::Function(name) => {
                self.value_to_hlsl(&MirValue::Function(name.clone()), locals)
            }
        }
    }

    fn compute_buffer_elem_type(ty: &MirType) -> Option<&MirType> {
        match ty {
            MirType::Slice(elem) => Some(elem.as_ref()),
            MirType::Ptr(inner) => match inner.as_ref() {
                MirType::Slice(elem) | MirType::Array(elem, _) => Some(elem.as_ref()),
                _ => None,
            },
            _ => None,
        }
    }

    fn compute_workgroup_array_len(local: &MirLocal) -> Option<u32> {
        local
            .annotations
            .iter()
            .find_map(|a| a.strip_prefix("Workgroup:")?.parse::<u32>().ok())
    }

    fn find_written_buffer_params(func: &MirFunction) -> HashSet<LocalId> {
        let mut out = HashSet::new();
        if let Some(blocks) = &func.blocks {
            for b in blocks {
                for s in &b.stmts {
                    if let MirStmtKind::IndexStore {
                        base: MirValue::Local(id),
                        ..
                    } = &s.kind
                    {
                        out.insert(*id);
                    }
                }
            }
        }
        out
    }

    fn compute_reads_nullary(func: &MirFunction, pred: impl Fn(&NullaryOp) -> bool) -> bool {
        func.blocks.as_ref().is_some_and(|blocks| {
            blocks.iter().any(|b| {
                b.stmts.iter().any(|s| match &s.kind {
                    MirStmtKind::Assign {
                        value: MirRValue::NullaryOp(op, _),
                        ..
                    } => pred(op),
                    _ => false,
                })
            })
        })
    }

    fn resolve_compute_workgroup_size(func: &MirFunction) -> [u32; 3] {
        if let Some(sz) = func.workgroup_size {
            return sz;
        }
        if Self::compute_reads_nullary(
            func,
            |op| matches!(op, NullaryOp::ThreadIndex(c) if *c >= 1),
        ) {
            [16, 16, 1]
        } else {
            [64, 1, 1]
        }
    }
}

#[cfg(test)]
mod shader_model_tests {
    use super::*;

    #[test]
    fn parses_sm_5_0_through_6_10_and_rejects_invalid() {
        let cases = [
            ("5.0", HlslShaderModel::Sm5_0, 0x50u32, "5_0", false, false),
            ("5_1", HlslShaderModel::Sm5_1, 0x51u32, "5_1", false, false),
            ("6.4", HlslShaderModel::Sm6_4, 0x64u32, "6_4", true, false),
            ("6.6", HlslShaderModel::Sm6_6, 0x66u32, "6_6", true, false),
            ("6.9", HlslShaderModel::Sm6_9, 0x69u32, "6_9", true, false),
            ("6.10", HlslShaderModel::Sm6_10, 0x6Au32, "6_10", true, true),
            ("sm_6_10", HlslShaderModel::Sm6_10, 0x6Au32, "6_10", true, true),
        ];
        for (raw, expected, hex, suffix, dp4a, linalg) in cases {
            let parsed = HlslShaderModel::parse(raw).expect("valid SM must parse");
            assert_eq!(parsed, expected);
            assert_eq!(parsed.hex_id(), hex);
            assert_eq!(parsed.profile_suffix(), suffix);
            assert_eq!(parsed.supports_dp4a(), dp4a);
            assert_eq!(parsed.supports_linalg_matrix(), linalg);
        }
        // Planted-failure non-vacuity checks:
        assert!(HlslShaderModel::parse("4.0").is_err());
        assert!(HlslShaderModel::parse("6.11").is_err());
        assert!(HlslShaderModel::parse("invalid").is_err());
    }
}
