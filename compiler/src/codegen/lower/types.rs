// ===============================================================================
// BUILDLANG CODE GENERATOR - TYPE LOWERING
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! Type lowering, const evaluation, and generic monomorphization for MIR.

use std::collections::HashMap;
use std::sync::Arc;

use crate::ast::{self, ExprKind, Literal};

use crate::codegen::backend::{CodegenError, CodegenResult};
use crate::codegen::builder::values;
use crate::codegen::ir::*;

use super::MirLowerer;

impl<'ctx> MirLowerer<'ctx> {
    // =========================================================================
    // TYPE LOWERING
    // =========================================================================

    pub(crate) fn lower_type_from_ast(&self, ty: &ast::Type) -> MirType {
        let result = self.lower_type_from_ast_inner(ty);
        // Post-hoc: resolve any leftover Self to the current impl type.
        // This catches cases where Self leaks through nested type paths.
        if let MirType::Struct(ref name) = result {
            if name.as_ref() == "Self" {
                if let Some(ref impl_ty) = self.current_impl_type {
                    return MirType::Struct(impl_ty.clone());
                }
            }
        }
        if let MirType::Ptr(ref inner) = result {
            if let MirType::Struct(ref name) = **inner {
                if name.as_ref() == "Self" {
                    if let Some(ref impl_ty) = self.current_impl_type {
                        return MirType::Ptr(Box::new(MirType::Struct(impl_ty.clone())));
                    }
                }
            }
        }
        result
    }

    fn lower_type_from_ast_inner(&self, ty: &ast::Type) -> MirType {
        // Inside a monomorphized generic body, a type parameter named in a
        // local annotation (`let out: Vec<T> = ...`) is its concrete type.
        if let ast::TypeKind::Path(path) = &ty.kind {
            if path.is_simple() {
                if let Some(concrete) = path
                    .last_ident()
                    .and_then(|i| self.type_param_subst.get(&i.name))
                {
                    return concrete.clone();
                }
            }
        }
        match &ty.kind {
            ast::TypeKind::Never => MirType::Never,
            ast::TypeKind::Infer => MirType::i32(), // Inference placeholder: i32 is a safe default
            ast::TypeKind::Tuple(elems) => {
                if elems.is_empty() {
                    MirType::Void
                } else {
                    let elem_tys: Vec<MirType> =
                        elems.iter().map(|t| self.lower_type_from_ast(t)).collect();
                    MirType::Tuple(elem_tys)
                }
            }
            ast::TypeKind::Array { elem, len } => {
                let elem_ty = self.lower_type_from_ast(elem);
                // Try to evaluate the length as a literal integer; default to
                // 0 when the expression is too complex for const evaluation.
                let length = self
                    .try_const_eval(len)
                    .and_then(|c| match c {
                        MirConst::Int(v, _) => Some(v as u64),
                        MirConst::Uint(v, _) => Some(v as u64),
                        _ => None,
                    })
                    .unwrap_or(0);
                MirType::Array(Box::new(elem_ty), length)
            }
            ast::TypeKind::Slice(elem) => MirType::Slice(Box::new(self.lower_type_from_ast(elem))),
            ast::TypeKind::Ptr { ty: inner, .. } => {
                MirType::Ptr(Box::new(self.lower_type_from_ast(inner)))
            }
            ast::TypeKind::Ref { ty: inner, .. } => {
                MirType::Ptr(Box::new(self.lower_type_from_ast(inner)))
            }
            ast::TypeKind::Path(path) => self.lower_type_path(path),
            ast::TypeKind::BareFn {
                params, return_ty, ..
            } => {
                let mir_params: Vec<MirType> = params
                    .iter()
                    .map(|p| self.lower_type_from_ast(&p.ty))
                    .collect();
                let mir_ret = return_ty
                    .as_ref()
                    .map(|t| self.lower_type_from_ast(t))
                    .unwrap_or(MirType::Void);
                MirType::FnPtr(Box::new(MirFnSig::new(mir_params, mir_ret)))
            }
            ast::TypeKind::FnTrait {
                params, return_ty, ..
            } => {
                let mir_params: Vec<MirType> =
                    params.iter().map(|p| self.lower_type_from_ast(p)).collect();
                let mir_ret = return_ty
                    .as_ref()
                    .map(|t| self.lower_type_from_ast(t))
                    .unwrap_or(MirType::Void);
                MirType::FnPtr(Box::new(MirFnSig::new(mir_params, mir_ret)))
            }
            ast::TypeKind::TraitObject { bounds, .. } => {
                // dyn Trait → MirType::TraitObject("TraitName")
                if let Some(first_bound) = bounds.first() {
                    let name = first_bound
                        .path
                        .last_ident()
                        .map(|i| i.name.clone())
                        .unwrap_or(Arc::from("Unknown"));
                    MirType::TraitObject(name)
                } else {
                    MirType::TraitObject(Arc::from("Unknown"))
                }
            }
            ast::TypeKind::WithEffect {
                ty: inner,
                effects: _,
            } => {
                // `with` annotations are compile-time metadata - the runtime
                // type is the base type. Lower through to the inner type.
                // Effects are preserved via extract_type_annotations() for shader output.
                self.lower_type_from_ast(inner)
            }
            // A unit annotation (`f64<m/s>`, experimental) is compile-time
            // metadata only: MirType::Float has no unit slot, so the runtime
            // type is the base type. WITHOUT this arm the wildcard below
            // would silently lower an annotated local to `MirType::i32()` --
            // a miscompile pinned by a mutation check (Task 7).
            ast::TypeKind::ImplTrait { bounds } => {
                // `impl Iterator<Item = T>` materializes as `Vec<T>` in the C backend.
                for bound in bounds {
                    if let Some(seg) = bound.path.segments.last() {
                        if seg.ident.name.as_ref() == "Iterator" {
                            for arg in &seg.generics {
                                if let ast::GenericArg::AssocType { name, ty } = arg {
                                    if name.name.as_ref() == "Item" {
                                        let normalize_item = |t: MirType| -> MirType {
                                            let mut p = &t;
                                            while let MirType::Ptr(inner) = p {
                                                p = inner.as_ref();
                                            }
                                            if matches!(p, MirType::Struct(n) if n.as_ref() == "BuildString")
                                            {
                                                MirType::Struct(Arc::from("BuildString"))
                                            } else {
                                                t
                                            }
                                        };
                                        let item_ty = match self.lower_type_from_ast(ty) {
                                            MirType::Tuple(elems) => {
                                                let normed: Vec<MirType> =
                                                    elems.into_iter().map(normalize_item).collect();
                                                MirType::Tuple(normed)
                                            }
                                            other => normalize_item(other),
                                        };
                                        return MirType::Vec(Box::new(item_ty));
                                    }
                                }
                            }
                            return MirType::Vec(Box::new(MirType::i32()));
                        }
                    }
                }
                MirType::i32()
            }
            ast::TypeKind::WithUnit { base, .. } => self.lower_type_from_ast(base),
            _ => MirType::i32(),
        }
    }

    /// True for `char`, looking through `&`, `&mut` and raw pointers.
    pub(crate) fn ast_type_is_char(ty: &ast::Type) -> bool {
        match &ty.kind {
            ast::TypeKind::Ref { ty, .. } | ast::TypeKind::Ptr { ty, .. } => {
                Self::ast_type_is_char(ty)
            }
            ast::TypeKind::Path(p) => {
                p.segments.len() == 1 && p.last_ident().is_some_and(|i| i.name.as_ref() == "char")
            }
            _ => false,
        }
    }

    /// True for `&str`, `&String` and their `&mut` forms.
    pub(crate) fn ast_type_is_str_ref(ty: &ast::Type) -> bool {
        match &ty.kind {
            ast::TypeKind::Ref { ty: inner, .. } => matches!(&inner.kind, ast::TypeKind::Path(p)
                if p.segments.len() == 1
                    && p.last_ident().is_some_and(|i| matches!(i.name.as_ref(), "str" | "String"))),
            _ => false,
        }
    }

    /// True for `Vec<char>`, looking through `&`, `&mut` and raw pointers.
    pub(crate) fn ast_type_is_char_vec(ty: &ast::Type) -> bool {
        match &ty.kind {
            ast::TypeKind::Ref { ty, .. } | ast::TypeKind::Ptr { ty, .. } => {
                Self::ast_type_is_char_vec(ty)
            }
            ast::TypeKind::Path(p) => p.segments.last().is_some_and(|seg| {
                seg.ident.name.as_ref() == "Vec"
                    && matches!(seg.generics.as_slice(),
                        [ast::GenericArg::Type(elem)] if Self::ast_type_is_char(elem))
            }),
            _ => false,
        }
    }

    /// Extract type annotations from an AST type (e.g., `f64 with ColorSpace<Linear>`).
    /// Returns a list of annotation strings like `["ColorSpace:Linear"]`.
    pub(crate) fn extract_type_annotations(ty: &ast::Type) -> Vec<Arc<str>> {
        match &ty.kind {
            ast::TypeKind::WithEffect { effects, .. } => {
                effects
                    .iter()
                    .map(|path| {
                        // Format effect path as "Category:Value" (e.g., "ColorSpace:Linear")
                        let segments: Vec<&str> = path
                            .segments
                            .iter()
                            .map(|seg| seg.ident.name.as_ref())
                            .collect();
                        Arc::from(segments.join(":"))
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn lower_type_path(&self, path: &ast::Path) -> MirType {
        // `type Meters = f64;`: the name stands for the type it names.
        if path.segments.len() == 1 && path.last_generics().is_none_or(|g| g.is_empty()) {
            if let Some(aliased) = path
                .last_ident()
                .and_then(|i| self.type_aliases.get(&i.name))
            {
                return self.lower_type_from_ast(aliased);
            }
        }
        if let Some(ident) = path.last_ident() {
            // Check for generic type arguments: Option<i32>, Result<i32, str>, Pair<f64>
            if let Some(generic_args) = path.last_generics() {
                if !generic_args.is_empty() {
                    let type_name = ident.name.as_ref();

                    // Special-case Option<T>: keep the payload type in MIR.
                    // This is the canonical shape for checked arithmetic and
                    // runtime Option matching; legacy monomorphized enum names
                    // are still accepted by older fallback paths.
                    if type_name == "Option" {
                        if let Some(ast::GenericArg::Type(arg_ty)) = generic_args.first() {
                            let inner_ty = self.lower_type_from_ast(arg_ty);
                            return MirType::Option(Box::new(inner_ty));
                        }
                        return MirType::Option(Box::new(MirType::i32()));
                    }

                    // Special-case `IntoIter<T>` (vec) and `IntoIter<K, V>` (map):
                    // lower to `Vec<T>` / `Vec<(K, V)>` so `.next()` / `.size_hint()` work.
                    if type_name == "IntoIter" {
                        let type_args: Vec<MirType> = generic_args
                            .iter()
                            .filter_map(|g| match g {
                                ast::GenericArg::Type(t) => Some(match self.lower_type_from_ast(t) {
                                    MirType::Ptr(inner)
                                        if matches!(inner.as_ref(), MirType::Struct(n) if n.as_ref() == "BuildString") =>
                                    {
                                        MirType::Struct(Arc::from("BuildString"))
                                    }
                                    other => other,
                                }),
                                _ => None,
                            })
                            .collect();
                        if type_args.len() == 2 {
                            return MirType::Vec(Box::new(MirType::Tuple(type_args)));
                        }
                        if let Some(elem_ty) = type_args.into_iter().next() {
                            return MirType::Vec(Box::new(elem_ty));
                        }
                    }

                    // Special-case Vec<T>, Array<T>, VecDeque<T>, Queue<T>, Buffer<T> (when not user-defined),
                    // and HashSet<T>/BTreeSet<T>: resolve to MirType::Vec(element_type)
                    if matches!(
                        type_name,
                        "Vec" | "Array" | "VecDeque" | "Queue" | "HashSet" | "BTreeSet"
                    ) || (type_name == "Buffer"
                        && self.module.find_type("Buffer").is_none()
                        && !self.generic_structs.contains_key("Buffer"))
                    {
                        if let Some(ast::GenericArg::Type(arg_ty)) = generic_args.first() {
                            let mut elem_ty = self.lower_type_from_ast(arg_ty);
                            // Peel `&str` / `&&str` / `&String` pointer wrappers around `BuildString`
                            // because `BuildString` is already a value handle in the C runtime.
                            let mut probe = &elem_ty;
                            while let MirType::Ptr(inner) = probe {
                                probe = inner.as_ref();
                            }
                            if matches!(probe, MirType::Struct(n) if n.as_ref() == "BuildString") {
                                elem_ty = MirType::Struct(Arc::from("BuildString"));
                            }
                            return MirType::Vec(Box::new(elem_ty));
                        }
                        if matches!(type_name, "Vec" | "Array" | "VecDeque" | "Queue") {
                            return MirType::Vec(Box::new(MirType::i32()));
                        }
                        if type_name == "Buffer" {
                            return MirType::Vec(Box::new(MirType::u8()));
                        }
                        return MirType::Vec(Box::new(MirType::Struct(Arc::from("BuildString"))));
                    }

                    // Special-case HashMap<K, V>: resolve to MirType::Map(key, value)
                    if type_name == "HashMap" || type_name == "BTreeMap" {
                        let key_ty =
                            if let Some(ast::GenericArg::Type(arg_ty)) = generic_args.first() {
                                self.lower_type_from_ast(arg_ty)
                            } else {
                                MirType::Struct(Arc::from("BuildString"))
                            };
                        let val_ty =
                            if let Some(ast::GenericArg::Type(arg_ty)) = generic_args.get(1) {
                                self.lower_type_from_ast(arg_ty)
                            } else {
                                MirType::f64()
                            };
                        return MirType::Map(Box::new(key_ty), Box::new(val_ty));
                    }

                    // Special-case Box<T>/Rc<T>/Arc<T>: a smart pointer lowers to a
                    // thin C pointer. Enough to emit valid C; trait-object dispatch
                    // through Box<dyn Trait> (fat pointer) remains a separate gap.
                    if matches!(type_name, "Box" | "Rc" | "Arc") {
                        if let Some(ast::GenericArg::Type(arg_ty)) = generic_args.first() {
                            let inner = self.lower_type_from_ast(arg_ty);
                            return MirType::Ptr(Box::new(inner));
                        }
                    }

                    // Special-case RwLock<T>/Mutex<T>: in single-threaded C lowering
                    // the lock container carries its inner value directly so
                    // `.read().unwrap()` / `.write().unwrap()` / `.lock().unwrap()`
                    // recover the exact inner type `T`.
                    if matches!(type_name, "RwLock" | "Mutex") {
                        if let Some(ast::GenericArg::Type(arg_ty)) = generic_args.first() {
                            return self.lower_type_from_ast(arg_ty);
                        }
                    }

                    // Check if this is a known generic enum or struct
                    let is_generic_enum = self.generic_enums.contains_key(type_name);
                    let is_generic_struct = self.generic_structs.contains_key(type_name);

                    if is_generic_enum || is_generic_struct {
                        // Resolve the generic args to concrete types
                        let empty_subst = HashMap::new();
                        let subst = self.resolve_generic_args_with_subst(
                            type_name,
                            generic_args,
                            &empty_subst,
                        );
                        if !subst.is_empty() {
                            let mangled = Self::mangle_generic_name(type_name, &subst);
                            self.note_generic_shape(&mangled, type_name, &subst);
                            return MirType::Struct(mangled);
                        }
                    }
                }
            }

            match ident.name.as_ref() {
                "i8" => MirType::i8(),
                "i16" => MirType::i16(),
                "i32" => MirType::i32(),
                "i64" => MirType::i64(),
                "i128" => MirType::Int(IntSize::I128, true),
                "isize" => MirType::isize(),
                "u8" => MirType::u8(),
                "u16" => MirType::u16(),
                "u32" => MirType::u32(),
                "u64" => MirType::u64(),
                "u128" => MirType::Int(IntSize::I128, false),
                "usize" => MirType::usize(),
                "f32" => MirType::f32(),
                "f64" => MirType::f64(),
                "bool" => MirType::Bool,
                "char" => MirType::u32(),
                "str" | "String" => MirType::Struct(Arc::from("BuildString")),
                "Path" | "PathBuf" if self.module.find_type(ident.name.as_ref()).is_none() => {
                    MirType::Struct(Arc::from("BuildString"))
                }
                "Error"
                    if path.segments.len() >= 2
                        && path.segments[path.segments.len() - 2].ident.name.as_ref() == "io"
                        && self.module.find_type("Error").is_none() =>
                {
                    MirType::Struct(Arc::from("BuildString"))
                }
                "Buffer"
                    if self.module.find_type("Buffer").is_none()
                        && !self.generic_structs.contains_key("Buffer") =>
                {
                    MirType::Vec(Box::new(MirType::u8()))
                }
                "Range" | "RangeInclusive" => MirType::Struct(Arc::from("BuildRange")),
                "Formatter" if self.module.find_type("Formatter").is_none() => {
                    MirType::Struct(Arc::from("BuildFormatter"))
                }
                "AtomicUsize"
                    if self.module.find_type("AtomicUsize").is_none()
                        && !self.defined_type_names.contains("AtomicUsize") =>
                {
                    MirType::usize()
                }
                "AtomicIsize"
                    if self.module.find_type("AtomicIsize").is_none()
                        && !self.defined_type_names.contains("AtomicIsize") =>
                {
                    MirType::isize()
                }
                "AtomicU64"
                    if self.module.find_type("AtomicU64").is_none()
                        && !self.defined_type_names.contains("AtomicU64") =>
                {
                    MirType::u64()
                }
                "AtomicI64"
                    if self.module.find_type("AtomicI64").is_none()
                        && !self.defined_type_names.contains("AtomicI64") =>
                {
                    MirType::i64()
                }
                "AtomicU32"
                    if self.module.find_type("AtomicU32").is_none()
                        && !self.defined_type_names.contains("AtomicU32") =>
                {
                    MirType::u32()
                }
                "AtomicI32"
                    if self.module.find_type("AtomicI32").is_none()
                        && !self.defined_type_names.contains("AtomicI32") =>
                {
                    MirType::i32()
                }
                "AtomicBool"
                    if self.module.find_type("AtomicBool").is_none()
                        && !self.defined_type_names.contains("AtomicBool") =>
                {
                    MirType::Bool
                }
                "ByteReader" if self.module.find_type("ByteReader").is_none() => {
                    MirType::Struct(Arc::from("BuildByteReader"))
                }
                "ByteWriter" if self.module.find_type("ByteWriter").is_none() => {
                    MirType::Struct(Arc::from("BuildByteWriter"))
                }
                "Result"
                    if path.segments.len() >= 2
                        && path.segments[path.segments.len() - 2].ident.name.as_ref() == "fmt" =>
                {
                    MirType::i32()
                }
                "vec2" => MirType::Struct(Arc::from("build_vec2")),
                "vec3" => MirType::Struct(Arc::from("build_vec3")),
                "vec4" => MirType::Struct(Arc::from("build_vec4")),
                "Vec2"
                    if self.module.find_type("Vec2").is_none()
                        && !self.defined_type_names.contains("Vec2")
                        && !self.type_module_map.contains_key("Vec2")
                        && !self.generic_structs.contains_key("Vec2") =>
                {
                    MirType::Struct(Arc::from("build_vec2"))
                }
                "Vec3"
                    if self.module.find_type("Vec3").is_none()
                        && !self.defined_type_names.contains("Vec3")
                        && !self.type_module_map.contains_key("Vec3")
                        && !self.generic_structs.contains_key("Vec3") =>
                {
                    MirType::Struct(Arc::from("build_vec3"))
                }
                "Vec4"
                    if self.module.find_type("Vec4").is_none()
                        && !self.defined_type_names.contains("Vec4")
                        && !self.type_module_map.contains_key("Vec4")
                        && !self.generic_structs.contains_key("Vec4") =>
                {
                    MirType::Struct(Arc::from("build_vec4"))
                }
                "mat4" => MirType::Struct(Arc::from("build_mat4")),
                // Resolve Self to the current impl's concrete type name
                "Self" => {
                    if let Some(ref impl_ty) = self.current_impl_type {
                        MirType::Struct(impl_ty.clone())
                    } else {
                        MirType::Struct(Arc::from("Self"))
                    }
                }
                name => {
                    // Inside inline modules, use the prefixed struct name
                    // for types defined in the current module scope.
                    // This ensures consistent naming: if the struct typedef
                    // is emitted as `std_Vec3`, function return types must
                    // also use `std_Vec3`, not bare `Vec3`.
                    if !self.module_prefix.is_empty() {
                        let prefixed = self.prefixed_name(&Arc::from(name));
                        if self.module.find_type(prefixed.as_ref()).is_some() {
                            return MirType::Struct(prefixed);
                        }
                    }
                    // Check the type_module_map for cross-module references
                    // (e.g., bare "Operator" → "tonemap_Operator")
                    if let Some(qualified) = self.type_module_map.get(name) {
                        return MirType::Struct(qualified.clone());
                    }
                    // Check if the type exists as-is in the module
                    if self.module.find_type(name).is_some() {
                        return MirType::Struct(Arc::from(name));
                    }
                    MirType::Struct(Arc::from(name))
                }
            }
        } else {
            MirType::i32()
        }
    }

    // =========================================================================
    // CONST EVALUATION
    // =========================================================================

    pub(crate) fn try_const_eval(&self, expr: &ast::Expr) -> Option<MirConst> {
        match &expr.kind {
            ExprKind::Literal(lit) => match lit {
                Literal::Int { value, .. } => Some(MirConst::Int(*value as i128, MirType::i32())),
                Literal::Float { value, .. } => Some(MirConst::Float(*value, MirType::f64())),
                Literal::Bool(b) => Some(MirConst::Bool(*b)),
                Literal::Char(c) => Some(MirConst::Uint(*c as u128, MirType::u32())),
                Literal::Byte(b) => Some(MirConst::Uint(*b as u128, MirType::u8())),
                _ => None,
            },
            ExprKind::Struct { path, fields, .. } => {
                let struct_name = path
                    .last_ident()
                    .map(|i| i.name.clone())
                    .unwrap_or(Arc::from(""));
                let mut field_consts = Vec::new();
                for f in fields {
                    let val_expr = f.value.as_ref()?;
                    let c = self.try_const_eval(val_expr)?;
                    field_consts.push(c);
                }
                Some(MirConst::Struct(struct_name, field_consts))
            }
            ExprKind::Unary {
                op: ast::UnaryOp::Neg,
                expr: inner,
            } => {
                // Support negative literals in const context: -0.5, -1
                match self.try_const_eval(inner)? {
                    MirConst::Int(v, ty) => Some(MirConst::Int(-v, ty)),
                    MirConst::Float(v, ty) => Some(MirConst::Float(-v, ty)),
                    _ => None,
                }
            }
            ExprKind::Ident(id) => self
                .const_param_values
                .get(&id.name)
                .or_else(|| self.const_values.get(&id.name))
                .cloned(),
            ExprKind::Path(p) => {
                if p.is_simple() {
                    if let Some(c) = p
                        .last_ident()
                        .and_then(|i| self.const_param_values.get(&i.name))
                    {
                        return Some(c.clone());
                    }
                }
                if p.segments.len() == 2 {
                    let ty_name = p.segments[0].ident.name.as_ref();
                    let assoc = p.segments[1].ident.name.as_ref();
                    if let Some(c) = Self::primitive_assoc_const(ty_name, assoc) {
                        return Some(c);
                    }
                    let resolved_ty = if ty_name == "Self" {
                        self.current_impl_type.as_deref()
                    } else {
                        Some(ty_name)
                    };
                    if let Some(tname) = resolved_ty {
                        let key: Arc<str> = Arc::from(format!("{tname}_{assoc}"));
                        if let Some(c) = self.const_values.get(&key) {
                            return Some(c.clone());
                        }
                    }
                }
                p.last_ident()
                    .and_then(|i| self.const_values.get(&i.name).cloned())
            }
            ExprKind::Call { func, args } if args.len() == 1 => {
                if let ExprKind::Path(p) = &func.kind {
                    let segs: Vec<&str> =
                        p.segments.iter().map(|s| s.ident.name.as_ref()).collect();
                    if segs.len() >= 2 && segs.last().copied() == Some("new") {
                        let atomic_ty = match segs[segs.len() - 2] {
                            "AtomicUsize" => Some(MirType::usize()),
                            "AtomicIsize" => Some(MirType::isize()),
                            "AtomicU64" => Some(MirType::u64()),
                            "AtomicI64" => Some(MirType::i64()),
                            "AtomicU32" => Some(MirType::u32()),
                            "AtomicI32" => Some(MirType::i32()),
                            "AtomicBool" => Some(MirType::Bool),
                            _ => None,
                        };
                        if let Some(target_ty) = atomic_ty {
                            let val = self.try_const_eval(&args[0])?;
                            return Self::const_cast(val.clone(), &target_ty).or(Some(val));
                        }
                    }
                }
                None
            }
            ExprKind::Paren(inner) => self.try_const_eval(inner),
            ExprKind::Unary {
                op: ast::UnaryOp::Not,
                expr: inner,
            } => match self.try_const_eval(inner)? {
                MirConst::Bool(b) => Some(MirConst::Bool(!b)),
                _ => None,
            },
            ExprKind::Cast { expr: inner, ty } => {
                let value = self.try_const_eval(inner)?;
                Self::const_cast(value, &self.lower_type_from_ast(ty))
            }
            ExprKind::Binary { op, left, right } => {
                let l = self.try_const_eval(left)?;
                let r = self.try_const_eval(right)?;
                Self::const_binary(*op, l, r)
            }
            _ => None,
        }
    }

    /// Built-in associated constants on primitive numeric types (`f64::INFINITY`,
    /// `i32::MAX`, etc.) usable in `const` and `static` initializers.
    fn primitive_assoc_const(ty_name: &str, assoc: &str) -> Option<MirConst> {
        match (ty_name, assoc) {
            ("f64", "INFINITY") => Some(MirConst::Float(f64::INFINITY, MirType::f64())),
            ("f64", "NEG_INFINITY") => Some(MirConst::Float(f64::NEG_INFINITY, MirType::f64())),
            ("f64", "NAN") => Some(MirConst::Float(f64::NAN, MirType::f64())),
            ("f64", "EPSILON") => Some(MirConst::Float(f64::EPSILON, MirType::f64())),
            ("f64", "MIN_POSITIVE") => Some(MirConst::Float(f64::MIN_POSITIVE, MirType::f64())),
            ("f64", "MAX") => Some(MirConst::Float(f64::MAX, MirType::f64())),
            ("f64", "MIN") => Some(MirConst::Float(f64::MIN, MirType::f64())),
            ("f32", "INFINITY") => Some(MirConst::Float(f64::INFINITY, MirType::f32())),
            ("f32", "NEG_INFINITY") => Some(MirConst::Float(f64::NEG_INFINITY, MirType::f32())),
            ("f32", "NAN") => Some(MirConst::Float(f64::NAN, MirType::f32())),
            ("f32", "EPSILON") => Some(MirConst::Float(f32::EPSILON as f64, MirType::f32())),
            ("f32", "MIN_POSITIVE") => {
                Some(MirConst::Float(f32::MIN_POSITIVE as f64, MirType::f32()))
            }
            ("f32", "MAX") => Some(MirConst::Float(f32::MAX as f64, MirType::f32())),
            ("f32", "MIN") => Some(MirConst::Float(f32::MIN as f64, MirType::f32())),
            ("i8", "MIN") => Some(MirConst::Int(i8::MIN as i128, MirType::i8())),
            ("i8", "MAX") => Some(MirConst::Int(i8::MAX as i128, MirType::i8())),
            ("i16", "MIN") => Some(MirConst::Int(i16::MIN as i128, MirType::i16())),
            ("i16", "MAX") => Some(MirConst::Int(i16::MAX as i128, MirType::i16())),
            ("i32", "MIN") => Some(MirConst::Int(i32::MIN as i128, MirType::i32())),
            ("i32", "MAX") => Some(MirConst::Int(i32::MAX as i128, MirType::i32())),
            ("i64", "MIN") => Some(MirConst::Int(i64::MIN as i128, MirType::i64())),
            ("i64", "MAX") => Some(MirConst::Int(i64::MAX as i128, MirType::i64())),
            ("isize", "MIN") => Some(MirConst::Int(i64::MIN as i128, MirType::isize())),
            ("isize", "MAX") => Some(MirConst::Int(i64::MAX as i128, MirType::isize())),
            ("u8", "MIN") => Some(MirConst::Uint(0, MirType::u8())),
            ("u8", "MAX") => Some(MirConst::Uint(u8::MAX as u128, MirType::u8())),
            ("u16", "MIN") => Some(MirConst::Uint(0, MirType::u16())),
            ("u16", "MAX") => Some(MirConst::Uint(u16::MAX as u128, MirType::u16())),
            ("u32", "MIN") => Some(MirConst::Uint(0, MirType::u32())),
            ("u32", "MAX") => Some(MirConst::Uint(u32::MAX as u128, MirType::u32())),
            ("u64", "MIN") => Some(MirConst::Uint(0, MirType::u64())),
            ("u64", "MAX") => Some(MirConst::Uint(u64::MAX as u128, MirType::u64())),
            ("usize", "MIN") => Some(MirConst::Uint(0, MirType::usize())),
            ("usize", "MAX") => Some(MirConst::Uint(u64::MAX as u128, MirType::usize())),
            _ => None,
        }
    }

    /// The integer held by a constant, with its type.
    fn const_int(c: &MirConst) -> Option<(i128, MirType)> {
        match c {
            MirConst::Int(v, t) => Some((*v, t.clone())),
            MirConst::Uint(v, t) => Some((i128::try_from(*v).ok()?, t.clone())),
            _ => None,
        }
    }

    /// `value as ty` at compile time, for number types. An integer is wrapped
    /// to the width of `ty`, as the cast does at run time.
    fn const_cast(value: MirConst, ty: &MirType) -> Option<MirConst> {
        match ty {
            MirType::Float(_) => match &value {
                MirConst::Float(v, _) => Some(MirConst::Float(*v, ty.clone())),
                _ => {
                    let (v, _) = Self::const_int(&value)?;
                    Some(MirConst::Float(v as f64, ty.clone()))
                }
            },
            MirType::Int(size, signed) => {
                let v = match &value {
                    MirConst::Float(f, _) => *f as i128,
                    MirConst::Bool(b) => i128::from(*b),
                    other => Self::const_int(other)?.0,
                };
                let bits: u32 = match size {
                    IntSize::I8 => 8,
                    IntSize::I16 => 16,
                    IntSize::I32 => 32,
                    IntSize::I64 | IntSize::ISize => 64,
                    IntSize::I128 => return Some(MirConst::Int(v, ty.clone())),
                };
                let low = v & ((1i128 << bits) - 1);
                let wrapped = if *signed && low >= (1i128 << (bits - 1)) {
                    low - (1i128 << bits)
                } else {
                    low
                };
                Some(MirConst::Int(wrapped, ty.clone()))
            }
            _ => None,
        }
    }

    /// `l op r` at compile time. Two integers, two floats or two booleans; an
    /// overflow, a division by zero or a mixed pair gives `None`, and the
    /// caller reports the initializer.
    fn const_binary(op: ast::BinOp, l: MirConst, r: MirConst) -> Option<MirConst> {
        use ast::BinOp as B;
        if let (MirConst::Bool(a), MirConst::Bool(b)) = (&l, &r) {
            return match op {
                B::And => Some(MirConst::Bool(*a && *b)),
                B::Or => Some(MirConst::Bool(*a || *b)),
                B::Eq => Some(MirConst::Bool(a == b)),
                B::Ne => Some(MirConst::Bool(a != b)),
                _ => None,
            };
        }
        if let (MirConst::Float(a, ty), MirConst::Float(b, _)) = (&l, &r) {
            let (a, b) = (*a, *b);
            return match op {
                B::Add => Some(MirConst::Float(a + b, ty.clone())),
                B::Sub => Some(MirConst::Float(a - b, ty.clone())),
                B::Mul => Some(MirConst::Float(a * b, ty.clone())),
                B::Div => Some(MirConst::Float(a / b, ty.clone())),
                B::Eq => Some(MirConst::Bool(a == b)),
                B::Ne => Some(MirConst::Bool(a != b)),
                B::Lt => Some(MirConst::Bool(a < b)),
                B::Le => Some(MirConst::Bool(a <= b)),
                B::Gt => Some(MirConst::Bool(a > b)),
                B::Ge => Some(MirConst::Bool(a >= b)),
                _ => None,
            };
        }
        let (a, ta) = Self::const_int(&l)?;
        let (b, tb) = Self::const_int(&r)?;
        // A literal has no type of its own yet (`i32` stands for that); the
        // other side's type is the result's.
        let ty = if ta == MirType::i32() { tb } else { ta };
        let int = |v: Option<i128>| v.map(|v| MirConst::Int(v, ty.clone()));
        match op {
            B::Add => int(a.checked_add(b)),
            B::Sub => int(a.checked_sub(b)),
            B::Mul => int(a.checked_mul(b)),
            B::Div => int(a.checked_div(b)),
            B::Rem => int(a.checked_rem(b)),
            B::BitAnd => int(Some(a & b)),
            B::BitOr => int(Some(a | b)),
            B::BitXor => int(Some(a ^ b)),
            B::Shl => int(u32::try_from(b)
                .ok()
                .filter(|s| *s < 127)
                .and_then(|s| a.checked_shl(s))),
            B::Shr => int(u32::try_from(b)
                .ok()
                .filter(|s| *s < 127)
                .and_then(|s| a.checked_shr(s))),
            B::Eq => Some(MirConst::Bool(a == b)),
            B::Ne => Some(MirConst::Bool(a != b)),
            B::Lt => Some(MirConst::Bool(a < b)),
            B::Le => Some(MirConst::Bool(a <= b)),
            B::Gt => Some(MirConst::Bool(a > b)),
            B::Ge => Some(MirConst::Bool(a >= b)),
            _ => None,
        }
    }

    // =========================================================================
    // GENERICS MONOMORPHIZATION
    // =========================================================================

    /// Check whether a function definition has type-level or const generic parameters
    /// (ignoring lifetime-only generics).
    pub(crate) fn fn_has_type_generics(&self, f: &ast::FnDef) -> bool {
        f.generics.params.iter().any(|p| {
            matches!(
                p.kind,
                ast::GenericParamKind::Type { .. } | ast::GenericParamKind::Const { .. }
            )
        })
    }

    /// Coerce a constant literal to match a const generic parameter's declared MirType.
    fn coerce_const_to_type(c: MirConst, target_ty: &MirType) -> MirConst {
        match (c, target_ty) {
            (MirConst::Int(v, _), MirType::Int(sz, false)) => {
                MirConst::Uint(v.max(0) as u128, MirType::Int(*sz, false))
            }
            (MirConst::Int(v, _), MirType::Int(sz, true)) => {
                MirConst::Int(v, MirType::Int(*sz, true))
            }
            (MirConst::Uint(v, _), MirType::Int(sz, true)) => {
                MirConst::Int(v as i128, MirType::Int(*sz, true))
            }
            (MirConst::Uint(v, _), MirType::Int(sz, false)) => {
                MirConst::Uint(v, MirType::Int(*sz, false))
            }
            (other, _) => other,
        }
    }

    /// Infer const generic parameter values by matching an AST parameter type
    /// against the concrete MirType of the call argument (e.g. `[i32; N]` vs `[i32; 4]`).
    fn infer_const_params_from_type(
        ast_ty: &ast::Type,
        mir_ty: &MirType,
        const_params: &[(Arc<str>, MirType, Option<ast::Expr>)],
        out: &mut HashMap<Arc<str>, MirConst>,
    ) {
        match (&ast_ty.kind, mir_ty) {
            (ast::TypeKind::Array { elem, len }, MirType::Array(mir_elem, actual_len)) => {
                let const_name = match &len.kind {
                    ExprKind::Ident(id) => Some(id.name.as_ref()),
                    ExprKind::Path(p) if p.is_simple() => p.last_ident().map(|id| id.name.as_ref()),
                    _ => None,
                };
                if let Some(name) = const_name {
                    if let Some((cname, cty, _)) =
                        const_params.iter().find(|(n, _, _)| n.as_ref() == name)
                    {
                        let val = match cty {
                            MirType::Int(_, true) => MirConst::Int(*actual_len as i128, cty.clone()),
                            _ => MirConst::Uint(*actual_len as u128, cty.clone()),
                        };
                        out.entry(cname.clone()).or_insert(val);
                    }
                }
                Self::infer_const_params_from_type(elem, mir_elem, const_params, out);
            }
            (
                ast::TypeKind::Ref { ty: inner, .. } | ast::TypeKind::Ptr { ty: inner, .. },
                MirType::Ptr(mir_inner),
            ) => {
                Self::infer_const_params_from_type(inner, mir_inner, const_params, out);
            }
            (ast::TypeKind::Tuple(ts), MirType::Tuple(ms)) => {
                for (t, m) in ts.iter().zip(ms.iter()) {
                    Self::infer_const_params_from_type(t, m, const_params, out);
                }
            }
            _ => {}
        }
    }

    /// Extract the simple function name from a call expression, if it is
    /// a plain identifier or single-segment path.
    pub(crate) fn extract_call_name<'a>(&self, func: &'a ast::Expr) -> Option<&'a str> {
        match &func.kind {
            ExprKind::Ident(ident) => Some(ident.name.as_ref()),
            ExprKind::Path(path) => {
                if path.segments.len() == 1 {
                    Some(path.segments[0].ident.name.as_ref())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Generate a mangling suffix for a MirType, used to form monomorphized
    /// function names like `identity_i32` or `max_f64`.
    pub(crate) fn mangle_type(ty: &MirType) -> String {
        match ty {
            MirType::Bool => "bool".to_string(),
            MirType::Void => "void".to_string(),
            MirType::Never => "never".to_string(),
            MirType::Int(size, signed) => {
                let prefix = if *signed { "i" } else { "u" };
                let bits = match size {
                    IntSize::I8 => "8",
                    IntSize::I16 => "16",
                    IntSize::I32 => "32",
                    IntSize::I64 => "64",
                    IntSize::I128 => "128",
                    IntSize::ISize => "size",
                };
                format!("{}{}", prefix, bits)
            }
            MirType::Float(size) => match size {
                FloatSize::F32 => "f32".to_string(),
                FloatSize::F64 => "f64".to_string(),
            },
            MirType::Ptr(inner) => format!("ptr_{}", Self::mangle_type(inner)),
            MirType::Array(inner, len) => format!("arr_{}_{}", Self::mangle_type(inner), len),
            MirType::Slice(inner) => format!("slice_{}", Self::mangle_type(inner)),
            MirType::Struct(name) => name.to_string(),
            MirType::FnPtr(_) => "fnptr".to_string(),
            MirType::Vector(inner, lanes) => format!("vec_{}x{}", Self::mangle_type(inner), lanes),
            MirType::Texture2D(inner) => format!("tex2d_{}", Self::mangle_type(inner)),
            MirType::Sampler => "sampler".to_string(),
            MirType::SampledImage(inner) => format!("sampledimg_{}", Self::mangle_type(inner)),
            MirType::TraitObject(name) => format!("dyn_{}", name),
            MirType::Vec(inner) => format!("Vec_{}", Self::mangle_type(inner)),
            MirType::Option(inner) => format!("Option_{}", Self::mangle_type(inner)),
            MirType::Tuple(elems) => {
                let parts: Vec<String> = elems.iter().map(|e| Self::mangle_type(e)).collect();
                format!("tuple_{}", parts.join("_"))
            }
            MirType::Map(key, val) => {
                format!("Map_{}_{}", Self::mangle_type(key), Self::mangle_type(val))
            }
        }
    }

    /// Infer the concrete MirType for the first type parameter by examining the
    /// first argument at the call site.  Returns the MirType inferred from the
    /// first argument's literal or local variable type.
    fn infer_type_from_args(&self, args: &[ast::Expr]) -> MirType {
        if let Some(first_arg) = args.first() {
            match &first_arg.kind {
                ExprKind::Literal(lit) => match lit {
                    Literal::Int { suffix, .. } => suffix
                        .as_ref()
                        .map(|s| match s {
                            ast::IntSuffix::I8 => MirType::i8(),
                            ast::IntSuffix::I16 => MirType::i16(),
                            ast::IntSuffix::I32 => MirType::i32(),
                            ast::IntSuffix::I64 => MirType::i64(),
                            ast::IntSuffix::I128 => MirType::Int(IntSize::I128, true),
                            ast::IntSuffix::Isize => MirType::isize(),
                            ast::IntSuffix::U8 => MirType::u8(),
                            ast::IntSuffix::U16 => MirType::u16(),
                            ast::IntSuffix::U32 => MirType::u32(),
                            ast::IntSuffix::U64 => MirType::u64(),
                            ast::IntSuffix::U128 => MirType::Int(IntSize::I128, false),
                            ast::IntSuffix::Usize => MirType::usize(),
                        })
                        .unwrap_or(MirType::i32()),
                    Literal::Float { suffix, .. } => suffix
                        .as_ref()
                        .map(|s| match s {
                            ast::FloatSuffix::F16 | ast::FloatSuffix::F32 => MirType::f32(),
                            ast::FloatSuffix::F64 => MirType::f64(),
                        })
                        .unwrap_or(MirType::f64()),
                    Literal::Bool(_) => MirType::Bool,
                    Literal::Char(_) => MirType::u32(),
                    Literal::Str { .. } => MirType::Ptr(Box::new(MirType::i8())),
                    _ => MirType::i32(),
                },
                ExprKind::Ident(ident) => {
                    // Look up the variable's type from the var_map
                    if let Some(&local_id) = self.var_map.get(&ident.name) {
                        if let Some(ref builder) = self.current_fn {
                            if let Some(ty) = builder.local_type(local_id) {
                                return ty;
                            }
                        }
                    }
                    MirType::i32()
                }
                _ => {
                    // For complex expressions, lower the argument and infer
                    // from the result - but since we can't lower here without
                    // side effects, fall back to i32.
                    MirType::i32()
                }
            }
        } else {
            MirType::i32()
        }
    }

    /// Substitute all occurrences of the generic type parameter in an AST Type
    /// node with a concrete type path.  Returns a new cloned Type with
    /// substitutions applied.
    fn substitute_type_in_ast_type(
        ty: &ast::Type,
        param_name: &str,
        concrete_name: &str,
    ) -> ast::Type {
        let new_kind = match &ty.kind {
            ast::TypeKind::Path(path) => {
                if path.is_simple() {
                    if let Some(ident) = path.last_ident() {
                        if ident.name.as_ref() == param_name {
                            // Replace T with the concrete type
                            let new_ident = ast::Ident {
                                name: Arc::from(concrete_name),
                                span: ident.span,
                            };
                            let seg = ast::PathSegment::from_ident(new_ident);
                            ast::TypeKind::Path(ast::Path::new(vec![seg], path.span))
                        } else {
                            ty.kind.clone()
                        }
                    } else {
                        ty.kind.clone()
                    }
                } else {
                    ty.kind.clone()
                }
            }
            ast::TypeKind::Ref {
                lifetime,
                mutability,
                ty: inner,
            } => ast::TypeKind::Ref {
                lifetime: lifetime.clone(),
                mutability: *mutability,
                ty: Box::new(Self::substitute_type_in_ast_type(
                    inner,
                    param_name,
                    concrete_name,
                )),
            },
            ast::TypeKind::Ptr {
                mutability,
                ty: inner,
            } => ast::TypeKind::Ptr {
                mutability: *mutability,
                ty: Box::new(Self::substitute_type_in_ast_type(
                    inner,
                    param_name,
                    concrete_name,
                )),
            },
            ast::TypeKind::Slice(inner) => ast::TypeKind::Slice(Box::new(
                Self::substitute_type_in_ast_type(inner, param_name, concrete_name),
            )),
            ast::TypeKind::Array { elem, len } => ast::TypeKind::Array {
                elem: Box::new(Self::substitute_type_in_ast_type(
                    elem,
                    param_name,
                    concrete_name,
                )),
                len: len.clone(),
            },
            ast::TypeKind::Tuple(elems) => ast::TypeKind::Tuple(
                elems
                    .iter()
                    .map(|e| Self::substitute_type_in_ast_type(e, param_name, concrete_name))
                    .collect(),
            ),
            _ => ty.kind.clone(),
        };

        ast::Type {
            kind: new_kind,
            span: ty.span,
            id: ty.id,
        }
    }

    /// Create a monomorphized (specialized) copy of a generic FnDef by
    /// replacing its single type parameter with a concrete type.
    fn monomorphize_fndef(
        f: &ast::FnDef,
        param_name: &str,
        concrete_name: &str,
        mangled_fn_name: Arc<str>,
    ) -> ast::FnDef {
        // Build new params with substituted types
        let new_params: Vec<ast::Param> = f
            .sig
            .params
            .iter()
            .map(|p| ast::Param {
                attrs: p.attrs.clone(),
                pattern: p.pattern.clone(),
                ty: Box::new(Self::substitute_type_in_ast_type(
                    &p.ty,
                    param_name,
                    concrete_name,
                )),
                default: p.default.clone(),
                span: p.span,
            })
            .collect();

        // Build new return type
        let new_return_ty = f.sig.return_ty.as_ref().map(|rt| {
            Box::new(Self::substitute_type_in_ast_type(
                rt,
                param_name,
                concrete_name,
            ))
        });

        ast::FnDef {
            name: ast::Ident {
                name: mangled_fn_name,
                span: f.name.span,
            },
            generics: ast::Generics::empty(), // No longer generic
            sig: ast::FnSig {
                is_unsafe: f.sig.is_unsafe,
                is_async: f.sig.is_async,
                is_const: f.sig.is_const,
                abi: f.sig.abi.clone(),
                params: new_params,
                is_variadic: f.sig.is_variadic,
                return_ty: new_return_ty,
                effects: f.sig.effects.clone(),
            },
            body: f.body.clone(),
        }
    }

    /// Map a MirType to the BuildLang source-level type name used for AST
    /// substitution (e.g. MirType::i32() -> "i32", MirType::f64() -> "f64").
    ///
    /// Struct types must map back to a source name that `lower_type_path`
    /// re-lowers to the SAME MirType, so a monomorphized generic parameter keeps
    /// its real type. In particular `Struct("BuildString")` maps to `str` (the
    /// source spelling `lower_type_path` turns back into `BuildString`); without
    /// this, a generic instantiated with a string arg (`fn h<T>(a: T)` called as
    /// `h("x")`) collapsed to the `i32` fallback and emitted an `int32_t`
    /// parameter under a `_BuildString` mangled name -> invalid C.
    pub(super) fn mir_type_to_build_name(ty: &MirType) -> String {
        match ty {
            MirType::Bool => "bool".to_string(),
            MirType::Int(IntSize::I8, true) => "i8".to_string(),
            MirType::Int(IntSize::I16, true) => "i16".to_string(),
            MirType::Int(IntSize::I32, true) => "i32".to_string(),
            MirType::Int(IntSize::I64, true) => "i64".to_string(),
            MirType::Int(IntSize::I128, true) => "i128".to_string(),
            MirType::Int(IntSize::ISize, true) => "isize".to_string(),
            MirType::Int(IntSize::I8, false) => "u8".to_string(),
            MirType::Int(IntSize::I16, false) => "u16".to_string(),
            MirType::Int(IntSize::I32, false) => "u32".to_string(),
            MirType::Int(IntSize::I64, false) => "u64".to_string(),
            MirType::Int(IntSize::I128, false) => "u128".to_string(),
            MirType::Int(IntSize::ISize, false) => "usize".to_string(),
            MirType::Float(FloatSize::F32) => "f32".to_string(),
            MirType::Float(FloatSize::F64) => "f64".to_string(),
            // A struct type substitutes back to a source name that re-lowers to
            // the same struct. `BuildString` is spelled `str` in source; every
            // other struct keeps its own name (already the emitted C type name).
            MirType::Struct(name) => {
                if name.as_ref() == "BuildString" {
                    "str".to_string()
                } else {
                    name.to_string()
                }
            }
            _ => "i32".to_string(), // Fallback for complex types (ptr/slice/vec/...)
        }
    }

    /// Lower a call to a generic function.  This infers the concrete type from
    /// the call-site arguments, monomorphizes the function if it has not been
    /// generated yet, and emits the call to the mangled specialization.
    pub(crate) fn lower_generic_call(
        &mut self,
        func: &ast::Expr,
        args: &[ast::Expr],
    ) -> CodegenResult<MirValue> {
        let fn_name: Arc<str> = if let Some(simple) = self.extract_call_name(func) {
            if self.generic_functions.contains_key(simple) {
                Arc::from(simple)
            } else {
                let resolved = self.resolve_fn_name(simple);
                if self.generic_functions.contains_key(resolved.as_ref()) {
                    resolved
                } else {
                    Arc::from(simple)
                }
            }
        } else if let ExprKind::Path(path) = &func.kind {
            Arc::from(self.qualified_fn_name(path))
        } else {
            return Err(CodegenError::Internal(
                "generic call without name".to_string(),
            ));
        };

        // Retrieve the generic FnDef to build the substitution map.
        let generic_fndef = self
            .generic_functions
            .get(&fn_name)
            .ok_or_else(|| {
                CodegenError::Internal(format!("generic function {} not found", fn_name))
            })?
            .clone();

        // Collect all type parameter names in declaration order.
        let type_param_names: Vec<Arc<str>> = generic_fndef
            .generics
            .params
            .iter()
            .filter_map(|p| match &p.kind {
                ast::GenericParamKind::Type { .. } => Some(p.ident.name.clone()),
                _ => None,
            })
            .collect();

        // Collect all const generic parameters in declaration order.
        let const_params: Vec<(Arc<str>, MirType, Option<ast::Expr>)> = generic_fndef
            .generics
            .params
            .iter()
            .filter_map(|p| match &p.kind {
                ast::GenericParamKind::Const { ty, default } => Some((
                    p.ident.name.clone(),
                    self.lower_type_from_ast(ty),
                    default.as_deref().cloned(),
                )),
                _ => None,
            })
            .collect();

        // Lower the arguments first: a closure argument has to exist before
        // the callee can be specialised for it. Propagate Fn/FnMut/FnOnce
        // trait-bound parameter types as `closure_param_hint` so unannotated
        // closure arguments (`|_, args|`) receive their exact parameter types.
        let mut arg_vals = Vec::with_capacity(args.len());
        for (i, a) in args.iter().enumerate() {
            let hint = generic_fndef
                .sig
                .params
                .get(i)
                .and_then(|p| self.fn_bound_param_types(&generic_fndef, &p.ty));
            let prev_hint = hint.map(|h| std::mem::replace(&mut self.closure_param_hint, Some(h)));
            let lowered = self.lower_expr(a);
            if let Some(old) = prev_hint {
                self.closure_param_hint = old;
            }
            arg_vals.push(lowered?);
        }

        // Build multi-param substitution map by inferring types from arguments.
        let subst = self.infer_subst_from_args(&generic_fndef, &type_param_names, args);

        // A parameter typed by a bare type parameter (`f: F`) that receives a
        // function or a closure: `F` is that function's pointer type. It stays
        // out of `subst`, which is written back into the AST by type name, and
        // is resolved through `type_param_subst` while the body is lowered. A
        // closure that captured values gets its own specialisation, and the
        // captured values are passed after the declared arguments.
        let mut subst = subst;
        let mut fn_subst: HashMap<Arc<str>, MirType> = HashMap::new();
        let mut closure_params: Vec<super::ClosureParam> = Vec::new();
        let mut captured_args: Vec<MirValue> = Vec::new();
        let mut fn_suffix = String::new();
        for (i, param) in generic_fndef.sig.params.iter().enumerate() {
            let ast::TypeKind::Path(path) = &param.ty.kind else {
                continue;
            };
            let Some(tp) = path
                .last_ident()
                .filter(|_| path.is_simple())
                .and_then(|id| type_param_names.iter().find(|n| **n == id.name))
                .cloned()
            else {
                continue;
            };
            let fn_ty = match arg_vals.get(i) {
                Some(MirValue::Local(id)) => self
                    .current_fn
                    .as_ref()
                    .and_then(|b| b.local_type(*id))
                    .filter(|t| matches!(t, MirType::FnPtr(_))),
                Some(MirValue::Function(name)) | Some(MirValue::Global(name)) => {
                    self.fn_value_type(name)
                }
                _ => None,
            };
            let Some(fn_ty) = fn_ty else {
                continue;
            };
            if fn_subst.contains_key(&tp) {
                continue;
            }
            fn_suffix.push_str(&format!("_fn{}", Self::type_tag(&fn_ty)));
            subst.remove(&tp);
            fn_subst.insert(tp, fn_ty);
            let Some(MirValue::Local(id)) = arg_vals.get(i) else {
                continue;
            };
            let Some(closure_name) = self.local_closure_name.get(id).cloned() else {
                continue;
            };
            let Some(captures) = self.closure_captures.get(&closure_name).cloned() else {
                continue;
            };
            let typed: Vec<(Arc<str>, MirType)> = captures
                .iter()
                .map(|(name, local)| {
                    let ty = self
                        .current_fn
                        .as_ref()
                        .and_then(|b| b.local_type(*local))
                        .unwrap_or(MirType::i32());
                    (name.clone(), ty)
                })
                .collect();
            captured_args.extend(captures.iter().map(|(_, local)| values::local(*local)));
            fn_suffix.push_str(&format!("_{}", closure_name.trim_start_matches('_')));
            closure_params.push((i, closure_name, typed));
        }
        // Infer const generic values from argument types (e.g. `[i32; 4]` -> `N = 4`),
        // explicit turbofish const args, or declared defaults.
        let mut const_subst: HashMap<Arc<str>, MirConst> = HashMap::new();
        if !const_params.is_empty() {
            if let ExprKind::Path(path) = &func.kind {
                if let Some(last) = path.segments.last() {
                    let mut c_idx = 0;
                    for garg in &last.generics {
                        if let ast::GenericArg::Const(cexpr) = garg {
                            if let Some((cname, cty, _)) = const_params.get(c_idx) {
                                if let Some(val) = self.try_const_eval(cexpr) {
                                    const_subst.insert(
                                        cname.clone(),
                                        Self::coerce_const_to_type(val, cty),
                                    );
                                }
                            }
                            c_idx += 1;
                        }
                    }
                }
            }
            for (param, arg_val) in generic_fndef.sig.params.iter().zip(arg_vals.iter()) {
                let arg_ty = self.type_of_value(arg_val);
                Self::infer_const_params_from_type(
                    &param.ty,
                    &arg_ty,
                    &const_params,
                    &mut const_subst,
                );
            }
            for (cname, cty, default) in &const_params {
                if !const_subst.contains_key(cname) {
                    if let Some(def_expr) = default {
                        if let Some(val) = self.try_const_eval(def_expr) {
                            const_subst.insert(
                                cname.clone(),
                                Self::coerce_const_to_type(val, cty),
                            );
                        }
                    }
                }
            }
        }
        let mut const_suffix = String::new();
        for (cname, _, _) in &const_params {
            if let Some(cval) = const_subst.get(cname) {
                match cval {
                    MirConst::Uint(u, _) => const_suffix.push_str(&format!("_c{u}")),
                    MirConst::Int(i, _) => {
                        if *i < 0 {
                            const_suffix.push_str(&format!("_cn{}", i.unsigned_abs()));
                        } else {
                            const_suffix.push_str(&format!("_c{i}"));
                        }
                    }
                    MirConst::Bool(b) => const_suffix.push_str(if *b { "_c1" } else { "_c0" }),
                    _ => const_suffix.push_str("_c0"),
                }
            }
        }
        let mangled_name: Arc<str> = Arc::from(format!(
            "{}{}{}",
            Self::mangle_generic_name(fn_name.as_ref(), &subst),
            const_suffix,
            fn_suffix
        ));

        // Monomorphize on demand: generate the specialization if we haven't already.
        if !self.monomorphized.contains(&mangled_name) {
            self.monomorphized.insert(mangled_name.clone());

            // Build a monomorphized FnDef with all type parameters replaced.
            let specialized =
                Self::monomorphize_fndef_multi(&generic_fndef, &subst, mangled_name.clone());

            // Save the current function context - lower_function will
            // overwrite current_fn / var_map for the specialization.
            let saved_fn = self.current_fn.take();
            let saved_vars = std::mem::take(&mut self.var_map);
            let mut body_subst = subst.clone();
            body_subst.extend(fn_subst.iter().map(|(k, v)| (k.clone(), v.clone())));
            let saved_subst = std::mem::replace(&mut self.type_param_subst, body_subst);
            let saved_const_params =
                std::mem::replace(&mut self.const_param_values, const_subst);
            // Inside the specialisation a captured value is one of its own
            // parameters; the caller's view of the closure comes back after.
            let saved_captures: Vec<_> = closure_params
                .iter()
                .map(|(_, name, _)| (name.clone(), self.closure_captures.get(name).cloned()))
                .collect();
            self.pending_closure_params = closure_params.clone();
            let saved_impl_type =
                if let Some(owner) = self.generic_impl_owner.get(&fn_name).cloned() {
                    std::mem::replace(&mut self.current_impl_type, Some(owner))
                } else {
                    self.current_impl_type.clone()
                };
            // Restore the generic function's defining inline-module prefix (e.g.
            // `json_to_string` -> `module_prefix = ["json"]`) so intra-module
            // calls like `JsonSerializer::new()` resolve to `json_JsonSerializer_new`.
            let base_name = generic_fndef.name.name.as_ref();
            let saved_mod_prefix = fn_name
                .strip_suffix(base_name)
                .and_then(|p| p.strip_suffix('_'))
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let segs: Vec<Arc<str>> = p.split('_').map(Arc::from).collect();
                    std::mem::replace(&mut self.module_prefix, segs)
                });

            // Lower the specialized function as a normal (non-generic) function.
            let lowered = self.lower_function(&specialized, &[]);

            // Restore the caller's function context.
            if let Some(prev_prefix) = saved_mod_prefix {
                self.module_prefix = prev_prefix;
            }
            self.current_impl_type = saved_impl_type;
            self.pending_closure_params.clear();
            for (name, captures) in saved_captures {
                match captures {
                    Some(c) => self.closure_captures.insert(name, c),
                    None => self.closure_captures.remove(&name),
                };
            }
            self.const_param_values = saved_const_params;
            self.type_param_subst = saved_subst;
            self.current_fn = saved_fn;
            self.var_map = saved_vars;
            lowered?;
        }

        // Now emit the call to the monomorphized function.
        let func_val = MirValue::Function(mangled_name.clone());

        // Resolve the return type from the now-lowered specialization.
        let ret_ty = self
            .module
            .find_function(mangled_name.as_ref())
            .map(|f| f.sig.ret.clone())
            .unwrap_or(MirType::i32());

        arg_vals.extend(captured_args);

        let builder = self
            .current_fn
            .as_mut()
            .ok_or_else(|| CodegenError::Internal("No current function".to_string()))?;
        let result = builder.create_local(ret_ty);
        let cont = builder.create_block();

        builder.call(func_val, arg_vals, Some(result), cont);
        builder.switch_to_block(cont);

        Ok(values::local(result))
    }

    /// Extract the parameter types from a `Fn(A, B) -> R` / `FnMut(...)` / `FnOnce(...)`
    /// trait bound on the type parameter named by `param_ty`, if any.
    pub(super) fn fn_bound_param_types(
        &self,
        fndef: &ast::FnDef,
        param_ty: &ast::Type,
    ) -> Option<Vec<MirType>> {
        let tp_name = match &param_ty.kind {
            ast::TypeKind::Path(p) if p.is_simple() => p.last_ident()?.name.as_ref(),
            _ => return None,
        };
        let extract_from_bounds = |bounds: &[ast::TypeBound]| -> Option<Vec<MirType>> {
            for b in bounds {
                let seg = b.path.segments.last()?;
                if matches!(seg.ident.name.as_ref(), "Fn" | "FnMut" | "FnOnce")
                    && !seg.generics.is_empty()
                {
                    let tys: Vec<MirType> = seg
                        .generics
                        .iter()
                        .filter_map(|g| match g {
                            ast::GenericArg::Type(t) => Some(self.lower_type_from_ast(t)),
                            _ => None,
                        })
                        .collect();
                    if !tys.is_empty() {
                        return Some(tys);
                    }
                }
            }
            None
        };
        for gp in &fndef.generics.params {
            if gp.ident.name.as_ref() == tp_name {
                if let ast::GenericParamKind::Type { bounds, .. } = &gp.kind {
                    if let Some(tys) = extract_from_bounds(bounds) {
                        return Some(tys);
                    }
                }
            }
        }
        if let Some(wc) = &fndef.generics.where_clause {
            for pred in &wc.predicates {
                if let ast::TypeKind::Path(p) = &pred.ty.kind {
                    if p.is_simple() && p.last_ident().is_some_and(|i| i.name.as_ref() == tp_name) {
                        if let Some(tys) = extract_from_bounds(&pred.bounds) {
                            return Some(tys);
                        }
                    }
                }
            }
        }
        None
    }

    /// Monomorphize and call a generic impl method deferred into `self.generic_functions`
    /// (e.g. `Event::with_data<T>(mut self, data: T) -> Self`).
    pub(crate) fn lower_generic_method_call(
        &mut self,
        base_mangled: &Arc<str>,
        receiver: &ast::Expr,
        receiver_val: MirValue,
        receiver_ty: &MirType,
        args: &[ast::Expr],
    ) -> CodegenResult<MirValue> {
        let generic_fndef = self
            .generic_functions
            .get(base_mangled)
            .ok_or_else(|| {
                CodegenError::Internal(format!("generic method {} not found", base_mangled))
            })?
            .clone();
        let owner = self
            .generic_impl_owner
            .get(base_mangled)
            .cloned()
            .unwrap_or_else(|| match receiver_ty {
                MirType::Struct(n) => n.clone(),
                MirType::Ptr(inner) => match inner.as_ref() {
                    MirType::Struct(n) => n.clone(),
                    _ => Arc::from("Self"),
                },
                _ => Arc::from("Self"),
            });

        let type_param_names: Vec<Arc<str>> = generic_fndef
            .generics
            .params
            .iter()
            .filter_map(|p| match &p.kind {
                ast::GenericParamKind::Type { .. } => Some(p.ident.name.clone()),
                _ => None,
            })
            .collect();

        // Prepare `self` argument matching the method's receiver mode (`&self` vs `self`).
        let self_is_ref = generic_fndef
            .sig
            .params
            .first()
            .is_some_and(|p| matches!(p.ty.kind, ast::TypeKind::Ref { .. }));
        let receiver_already_ptr = matches!(receiver_ty, MirType::Ptr(_));
        let self_arg = if self_is_ref && !receiver_already_ptr {
            if let Some(ptr) = self.receiver_place_ref(receiver)? {
                ptr
            } else {
                let receiver_local = match &receiver_val {
                    MirValue::Local(id) => *id,
                    _ => {
                        let b = self.current_fn.as_mut().unwrap();
                        let tmp = b.create_local(receiver_ty.clone());
                        b.assign(tmp, MirRValue::Use(receiver_val));
                        tmp
                    }
                };
                let b = self.current_fn.as_mut().unwrap();
                let r = b.create_local(MirType::Ptr(Box::new(receiver_ty.clone())));
                b.make_ref(r, false, MirPlace::local(receiver_local));
                values::local(r)
            }
        } else if !self_is_ref && receiver_already_ptr {
            self.deref_if_pointer(receiver_val)?
        } else {
            receiver_val
        };

        // Lower non-self arguments with Fn-bound closure parameter hints.
        let non_self_params = generic_fndef.sig.params.get(1..).unwrap_or(&[]);
        let mut arg_vals = Vec::with_capacity(args.len() + 1);
        arg_vals.push(self_arg);
        for (i, a) in args.iter().enumerate() {
            let hint = non_self_params
                .get(i)
                .and_then(|p| self.fn_bound_param_types(&generic_fndef, &p.ty));
            let prev_hint = hint.map(|h| std::mem::replace(&mut self.closure_param_hint, Some(h)));
            let lowered = self.lower_expr(a);
            if let Some(old) = prev_hint {
                self.closure_param_hint = old;
            }
            arg_vals.push(lowered?);
        }

        // Infer type-parameter substitution from non-self arguments (or default to i32).
        let mut subst: HashMap<Arc<str>, MirType> = HashMap::new();
        for (i, param) in non_self_params.iter().enumerate() {
            if let Some(arg_val) = arg_vals.get(i + 1) {
                let arg_ty = self.type_of_value(arg_val);
                if let ast::TypeKind::Path(p) = &param.ty.kind {
                    if p.is_simple() {
                        if let Some(id) = p.last_ident() {
                            if type_param_names.iter().any(|tp| *tp == id.name)
                                && !matches!(arg_ty, MirType::FnPtr(_))
                            {
                                subst.entry(id.name.clone()).or_insert(arg_ty);
                            }
                        }
                    }
                }
            }
        }
        let mut fn_subst: HashMap<Arc<str>, MirType> = HashMap::new();
        let mut fn_suffix = String::new();
        for (i, param) in non_self_params.iter().enumerate() {
            let ast::TypeKind::Path(path) = &param.ty.kind else {
                continue;
            };
            let Some(tp) = path
                .last_ident()
                .filter(|_| path.is_simple())
                .and_then(|id| type_param_names.iter().find(|n| **n == id.name))
                .cloned()
            else {
                continue;
            };
            let fn_ty = match arg_vals.get(i + 1) {
                Some(MirValue::Local(id)) => self
                    .current_fn
                    .as_ref()
                    .and_then(|b| b.local_type(*id))
                    .filter(|t| matches!(t, MirType::FnPtr(_))),
                Some(MirValue::Function(name)) | Some(MirValue::Global(name)) => {
                    self.fn_value_type(name)
                }
                _ => None,
            };
            if let Some(ft) = fn_ty {
                if !fn_subst.contains_key(&tp) {
                    fn_suffix.push_str(&format!("_fn{}", Self::type_tag(&ft)));
                    subst.remove(&tp);
                    fn_subst.insert(tp, ft);
                }
            }
        }
        for tp in &type_param_names {
            if !subst.contains_key(tp) && !fn_subst.contains_key(tp) {
                subst.insert(tp.clone(), MirType::i32());
            }
        }

        let mangled_name: Arc<str> = Arc::from(format!(
            "{}{}",
            Self::mangle_generic_name(base_mangled.as_ref(), &subst),
            fn_suffix
        ));

        if !self.monomorphized.contains(&mangled_name) {
            self.monomorphized.insert(mangled_name.clone());
            let specialized =
                Self::monomorphize_fndef_multi(&generic_fndef, &subst, mangled_name.clone());
            let saved_fn = self.current_fn.take();
            let saved_vars = std::mem::take(&mut self.var_map);
            let mut body_subst = subst.clone();
            body_subst.extend(fn_subst.iter().map(|(k, v)| (k.clone(), v.clone())));
            let saved_subst = std::mem::replace(&mut self.type_param_subst, body_subst);
            let saved_impl_type =
                std::mem::replace(&mut self.current_impl_type, Some(owner.clone()));

            let lowered = self.lower_impl_method(&owner, &mangled_name, &specialized);

            self.current_impl_type = saved_impl_type;
            self.type_param_subst = saved_subst;
            self.current_fn = saved_fn;
            self.var_map = saved_vars;
            lowered?;
        }

        let ret_ty = self
            .module
            .find_function(mangled_name.as_ref())
            .map(|f| f.sig.ret.clone())
            .unwrap_or_else(|| MirType::Struct(owner));
        let builder = self
            .current_fn
            .as_mut()
            .ok_or_else(|| CodegenError::Internal("No current function".to_string()))?;
        let result = builder.create_local(ret_ty);
        let cont = builder.create_block();
        builder.call(
            MirValue::Function(mangled_name),
            arg_vals,
            Some(result),
            cont,
        );
        builder.switch_to_block(cont);
        Ok(values::local(result))
    }

    /// The pointer type of a top-level function named as a value.
    pub(crate) fn fn_value_type(&self, name: &str) -> Option<MirType> {
        if let Some(f) = self.module.find_function(name) {
            return Some(MirType::FnPtr(Box::new(f.sig.clone())));
        }
        let (params, ret) = self.fn_ast_sigs.get(name)?;
        let params = params.iter().map(|t| self.lower_type_from_ast(t)).collect();
        let ret = ret
            .as_ref()
            .map(|t| self.lower_type_from_ast(t))
            .unwrap_or(MirType::Void);
        Some(MirType::FnPtr(Box::new(MirFnSig::new(params, ret))))
    }

    /// Match a parameter's AST type against an argument's lowered type and bind
    /// each generic type parameter found in it (first binding wins).
    pub(super) fn bind_type_params(
        ast_ty: &ast::Type,
        arg_ty: &MirType,
        names: &[Arc<str>],
        subst: &mut HashMap<Arc<str>, MirType>,
    ) {
        match &ast_ty.kind {
            ast::TypeKind::Path(path) => {
                if path.is_simple() {
                    if let Some(ident) = path.last_ident() {
                        if let Some(tp) = names.iter().find(|n| n.as_ref() == ident.name.as_ref()) {
                            subst.entry(tp.clone()).or_insert(arg_ty.clone());
                            return;
                        }
                    }
                }
                let Some(seg) = path.segments.last() else {
                    return;
                };
                if seg.ident.name.as_ref() == "Vec" {
                    if let ([ast::GenericArg::Type(elem)], MirType::Vec(e)) =
                        (seg.generics.as_slice(), arg_ty)
                    {
                        Self::bind_type_params(elem, e, names, subst);
                    }
                }
            }
            ast::TypeKind::Ref { ty, .. } | ast::TypeKind::Ptr { ty, .. } => match arg_ty {
                MirType::Ptr(inner) => Self::bind_type_params(ty, inner, names, subst),
                other => Self::bind_type_params(ty, other, names, subst),
            },
            ast::TypeKind::Slice(elem) | ast::TypeKind::Array { elem, .. } => match arg_ty {
                MirType::Slice(e) | MirType::Array(e, _) | MirType::Vec(e) => {
                    Self::bind_type_params(elem, e, names, subst)
                }
                MirType::Ptr(inner) => match inner.as_ref() {
                    MirType::Slice(e) | MirType::Array(e, _) => {
                        Self::bind_type_params(elem, e, names, subst)
                    }
                    _ => {}
                },
                _ => {}
            },
            _ => {}
        }
    }

    /// Infer a full substitution map by matching generic function params against
    /// call-site argument types.  Walks each parameter type to bind all generic
    /// type parameters, not just the first.
    pub(super) fn infer_subst_from_args(
        &self,
        fndef: &ast::FnDef,
        type_param_names: &[Arc<str>],
        args: &[ast::Expr],
    ) -> HashMap<Arc<str>, MirType> {
        let mut subst = HashMap::new();

        for (i, param) in fndef.sig.params.iter().enumerate() {
            if let Some(arg_expr) = args.get(i) {
                let arg_ty = self.infer_single_arg_type(arg_expr);
                // Bind type parameters wherever they sit in the parameter
                // type: `T`, `Vec<T>`, `&Vec<T>`, `&[T]`, `[T; N]`. Binding
                // only a bare `T` left `Vec<T>` unbound, and the C output then
                // named the type `T` (issue #78).
                Self::bind_type_params(&param.ty, &arg_ty, type_param_names, &mut subst);
            }
        }

        // Fill in any unbound params with i32 default
        for tp_name in type_param_names {
            subst.entry(tp_name.clone()).or_insert(MirType::i32());
        }

        subst
    }

    /// Infer the MirType for a single expression (used by subst inference).
    pub(crate) fn infer_single_arg_type(&self, expr: &ast::Expr) -> MirType {
        match &expr.kind {
            ExprKind::Literal(lit) => match lit {
                Literal::Int { suffix, .. } => suffix
                    .as_ref()
                    .map(|s| match s {
                        ast::IntSuffix::I8 => MirType::i8(),
                        ast::IntSuffix::I16 => MirType::i16(),
                        ast::IntSuffix::I32 => MirType::i32(),
                        ast::IntSuffix::I64 => MirType::i64(),
                        ast::IntSuffix::I128 => MirType::Int(IntSize::I128, true),
                        ast::IntSuffix::Isize => MirType::isize(),
                        ast::IntSuffix::U8 => MirType::u8(),
                        ast::IntSuffix::U16 => MirType::u16(),
                        ast::IntSuffix::U32 => MirType::u32(),
                        ast::IntSuffix::U64 => MirType::u64(),
                        ast::IntSuffix::U128 => MirType::Int(IntSize::I128, false),
                        ast::IntSuffix::Usize => MirType::usize(),
                    })
                    .unwrap_or(MirType::i32()),
                Literal::Float { suffix, .. } => suffix
                    .as_ref()
                    .map(|s| match s {
                        ast::FloatSuffix::F16 | ast::FloatSuffix::F32 => MirType::f32(),
                        ast::FloatSuffix::F64 => MirType::f64(),
                    })
                    .unwrap_or(MirType::f64()),
                Literal::Bool(_) => MirType::Bool,
                Literal::Char(_) => MirType::u32(),
                Literal::Str { .. } => MirType::Struct(Arc::from("BuildString")),
                _ => MirType::i32(),
            },
            ExprKind::Ident(ident) => {
                if let Some(&local_id) = self.var_map.get(&ident.name) {
                    if let Some(ref builder) = self.current_fn {
                        if let Some(ty) = builder.local_type(local_id) {
                            return ty;
                        }
                    }
                }
                MirType::i32()
            }
            // `&x` and `&mut x` are pointers to the argument's type, so an
            // overload taking `&T` can be selected for them.
            ExprKind::Ref { expr: inner, .. }
            | ExprKind::Unary {
                op: ast::UnaryOp::Ref | ast::UnaryOp::RefMut,
                expr: inner,
            } => MirType::Ptr(Box::new(self.infer_single_arg_type(inner))),
            ExprKind::Paren(inner) => self.infer_single_arg_type(inner),
            // Everything else (struct literals, calls, fields, indexing, arithmetic,
            // casts) goes through the general inference. Falling back to `i32` here
            // instantiated `pick(1.0 + 0.5, 2.5, true)` at `i32` and printed 1.
            _ => self.infer_expr_type(expr),
        }
    }

    /// Monomorphize a FnDef using a multi-parameter substitution map.
    pub(crate) fn monomorphize_fndef_multi(
        f: &ast::FnDef,
        subst: &HashMap<Arc<str>, MirType>,
        mangled_fn_name: Arc<str>,
    ) -> ast::FnDef {
        // Build new params with all type parameters substituted
        let new_params: Vec<ast::Param> = f
            .sig
            .params
            .iter()
            .map(|p| ast::Param {
                attrs: p.attrs.clone(),
                pattern: p.pattern.clone(),
                ty: Box::new(Self::substitute_type_in_ast_type_multi(&p.ty, subst)),
                default: p.default.clone(),
                span: p.span,
            })
            .collect();

        // Build new return type
        let new_return_ty = f
            .sig
            .return_ty
            .as_ref()
            .map(|rt| Box::new(Self::substitute_type_in_ast_type_multi(rt, subst)));

        ast::FnDef {
            name: ast::Ident {
                name: mangled_fn_name,
                span: f.name.span,
            },
            generics: ast::Generics::empty(), // No longer generic
            sig: ast::FnSig {
                is_unsafe: f.sig.is_unsafe,
                is_async: f.sig.is_async,
                is_const: f.sig.is_const,
                abi: f.sig.abi.clone(),
                params: new_params,
                is_variadic: f.sig.is_variadic,
                return_ty: new_return_ty,
                effects: f.sig.effects.clone(),
            },
            body: f.body.clone(),
        }
    }

    /// Substitute all generic type parameters in an AST Type using a multi-param map.
    pub(super) fn substitute_type_in_ast_type_multi(
        ty: &ast::Type,
        subst: &HashMap<Arc<str>, MirType>,
    ) -> ast::Type {
        let new_kind = match &ty.kind {
            ast::TypeKind::Path(path) => {
                if path.is_simple() {
                    if let Some(ident) = path.last_ident() {
                        // Check if this ident is any of the type params
                        if let Some(concrete_ty) = subst.get(&ident.name) {
                            let concrete_name = Self::mir_type_to_build_name(concrete_ty);
                            let new_ident = ast::Ident {
                                name: Arc::from(concrete_name),
                                span: ident.span,
                            };
                            let seg = ast::PathSegment::from_ident(new_ident);
                            return ast::Type::new(
                                ast::TypeKind::Path(ast::Path::new(vec![seg], path.span)),
                                ty.span,
                            );
                        }
                    }
                }
                // Substitute inside generic arguments too: `Vec<T>` must
                // become `Vec<i32>`, or the C output names the type `T`.
                let mut new_path = path.clone();
                for seg in &mut new_path.segments {
                    for arg in &mut seg.generics {
                        if let ast::GenericArg::Type(inner) = arg {
                            *inner =
                                Box::new(Self::substitute_type_in_ast_type_multi(inner, subst));
                        }
                    }
                }
                ast::TypeKind::Path(new_path)
            }
            ast::TypeKind::Tuple(elems) => ast::TypeKind::Tuple(
                elems
                    .iter()
                    .map(|e| Self::substitute_type_in_ast_type_multi(e, subst))
                    .collect(),
            ),
            ast::TypeKind::Ref {
                lifetime,
                mutability,
                ty: inner,
            } => ast::TypeKind::Ref {
                lifetime: lifetime.clone(),
                mutability: *mutability,
                ty: Box::new(Self::substitute_type_in_ast_type_multi(inner, subst)),
            },
            ast::TypeKind::Ptr {
                mutability,
                ty: inner,
            } => ast::TypeKind::Ptr {
                mutability: *mutability,
                ty: Box::new(Self::substitute_type_in_ast_type_multi(inner, subst)),
            },
            ast::TypeKind::Slice(inner) => ast::TypeKind::Slice(Box::new(
                Self::substitute_type_in_ast_type_multi(inner, subst),
            )),
            ast::TypeKind::Array { elem, len } => ast::TypeKind::Array {
                elem: Box::new(Self::substitute_type_in_ast_type_multi(elem, subst)),
                len: len.clone(),
            },
            _ => ty.kind.clone(),
        };
        ast::Type::new(new_kind, ty.span)
    }
}
