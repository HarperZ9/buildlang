// ===============================================================================
// BUILDLANG TYPE SYSTEM - TYPE CONTEXT
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! Type context and environment for type checking.
//!
//! The type context maintains:
//! - Variable bindings (name -> type)
//! - Type definitions (structs, enums, type aliases)
//! - Trait definitions and implementations
//! - Generic instantiations

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::ty::*;

/// Receiver key for operator trait implementations (`Add`, `Mul`, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OperatorTarget {
    Adt(DefId),
    Int(IntTy),
    Float(FloatTy),
    Bool,
}

impl OperatorTarget {
    pub fn from_ty(ty: &Ty) -> Option<Self> {
        match &ty.kind {
            TyKind::Adt(def_id, _) => Some(Self::Adt(*def_id)),
            TyKind::Int(it) => Some(Self::Int(*it)),
            TyKind::Float(ft) => Some(Self::Float(*ft)),
            TyKind::Bool => Some(Self::Bool),
            TyKind::Ref(_, _, inner) => Self::from_ty(inner),
            _ => None,
        }
    }
}

/// The type context holds all type information during type checking.
#[derive(Debug)]
pub struct TypeContext {
    /// Stack of scopes for variable bindings.
    scopes: Vec<Scope>,

    /// Resolved references to module-scope names, in check order: the name,
    /// the byte span of the use and whether it is the callee of a call. The
    /// BuildDB store reads them as its `refs` table. A use that a local,
    /// parameter or pattern binding shadows resolves to that binding and is
    /// not recorded.
    module_refs: Vec<(Arc<str>, u32, u32, bool)>,
    /// Set by call inference just before it infers a bare-name callee.
    ref_in_call: bool,

    /// Type definitions (structs, enums).
    types: HashMap<DefId, TypeDef>,

    /// Trait definitions.
    traits: HashMap<DefId, TraitDef>,

    /// Trait implementations.
    impls: Vec<TraitImpl>,

    /// Type aliases.
    aliases: HashMap<DefId, TypeAlias>,

    /// Function signatures.
    functions: HashMap<DefId, FnSig>,

    /// Next definition ID.
    next_def_id: u32,

    /// Type DefIds marked `#[linear]`: values of these types may be moved /
    /// consumed at most once (no-cloning / no-double-spend / resource safety).
    linear_defs: HashSet<DefId>,

    /// The current Self type (set when inside an impl block).
    current_self_ty: Option<Ty>,

    /// Inherent methods: (type_def_id, method_name) → method signature.
    /// Keyed by DefId (not type name string) to avoid collisions when
    /// multiple types in different modules share the same name.
    inherent_methods: HashMap<(DefId, Arc<str>), TraitMethod>,

    /// Specialized inherent methods for concrete generic instantiations
    /// (e.g. `impl AnimationChannel<Vec3>` vs `impl AnimationChannel<Quaternion>`).
    specialized_inherent_methods: HashMap<(DefId, Arc<str>), Vec<(Vec<Ty>, TraitMethod)>>,

    /// Associated constants: (type_def_id, const_name) → constant type.
    assoc_consts: HashMap<(DefId, Arc<str>), Ty>,

    /// Operator implementations keyed by `(receiver, method)` to all `(rhs, ret)`
    /// overloads (`rhs` is `None` for unary minus). Storing a list preserves
    /// multiple overloads on one receiver (e.g. `impl Mul<f32> for Vec3` and
    /// `impl Mul<Vec3> for Vec3`, or `impl Mul<Vec4> for Mat4` and `impl Mul<Mat4> for Mat4`),
    /// as well as primitive left-hand sides like `impl Mul<Vec3> for f32`.
    operator_methods: HashMap<(OperatorTarget, Arc<str>), Vec<(Option<Ty>, Ty)>>,

    /// Type parameter trait bounds: param_name → [trait_name, ...].
    /// Populated when entering a generic function so that lookup_method can
    /// resolve trait methods on type parameters through their bounds.
    param_trait_bounds: HashMap<Arc<str>, Vec<Arc<str>>>,

    /// Module registry: module_name -> (variable bindings, type definitions).
    /// Populated by check_mod so that `use` statements can import names.
    module_bindings: HashMap<Arc<str>, HashMap<Arc<str>, TypeScheme>>,

    /// Names of the structs declared with `#[derive(Clone)]`. `.clone()`
    /// through a reference to one of them gives the struct, not the reference.
    derive_clone_types: std::collections::HashSet<Arc<str>>,

    /// Foreign function names declared by extern blocks.
    foreign_functions: HashSet<Arc<str>>,

    /// Top-level generic functions and the type they were declared with. A
    /// reference to one gets fresh type variables for its parameters, so each
    /// call site is checked on its own (spec 2.4: one instantiation per call).
    generic_function_types: HashMap<Arc<str>, Ty>,

    /// Foreign static names declared by extern blocks.
    foreign_statics: HashSet<Arc<str>>,

    /// Multiple-dispatch registry: function name -> all candidate methods that
    /// share it. Populated at `collect_function`. A name with exactly one
    /// candidate behaves identically to today (single dispatch, plain binding);
    /// a name with two or more is resolved by the argument-type tuple in
    /// `infer_call` via the shared `resolve_overload`.
    multi_methods: HashMap<Arc<str>, Vec<MethodCandidate>>,

    /// Integer type the checker inferred for an unannotated `let NAME = ...`,
    /// keyed by the binding pattern's span. Lowering reads it so the emitted
    /// C type matches the checked type (issue #159). `None` marks a span that
    /// two checks resolved differently; lowering then keeps its own typing.
    inferred_local_ints: HashMap<crate::lexer::Span, Option<IntTy>>,
    inferred_local_vec_elems: HashMap<crate::lexer::Span, Option<Arc<str>>>,
    /// Inferred full `Ty` for unannotated locals whose type is a nested `Vec<Vec<...>>`
    /// (such as `let mut buckets = vec![Vec::new(); n];`), so MIR lowering preserves
    /// the inner vector's element type instead of falling back to `Vec<Vec<i32>>`.
    inferred_local_vec_tys: HashMap<crate::lexer::Span, Option<Ty>>,
    /// Inferred integer inner type of `Option<IntTy>` unannotated `let` bindings
    /// (used only as a `parse` target hint when `.parse().ok()` has no turbofish).
    inferred_local_option_ints: HashMap<crate::lexer::Span, Option<IntTy>>,
    /// Spans of unannotated `let` bindings whose inferred type is `Option<T>`,
    /// so MIR lowering preserves `Option<T>` for `HashMap::get` / `Vec::get`
    /// initializers (e.g. `let inv = map.get(k); inv.map(...).unwrap_or(...)`).
    inferred_local_is_options: HashSet<crate::lexer::Span>,

    /// Float type the checker inferred for an unannotated `let` whose
    /// initializer is an unsuffixed integer literal, as in `let mut c = 0;`
    /// used against an `f64` (issue #167). Same conflict rule as above.
    inferred_local_floats: HashMap<crate::lexer::Span, Option<super::ty::FloatTy>>,

    /// Stack of inline module names currently being collected or checked, so
    /// unqualified calls inside `mod a { ... }` prefer `a`'s own functions
    /// over identically-named functions defined in sibling inline modules.
    current_mod_path: Vec<Arc<str>>,

    /// Known compile-time `const` integer values for array length evaluation.
    const_usize_values: HashMap<Arc<str>, usize>,
}

/// One candidate method for an overloaded (or singly-defined) function name.
///
/// Recorded per definition so `infer_call` can rank candidates by the argument
/// tuple and hand codegen the selected definition. Codegen reconstructs the
/// same candidate set from the AST and runs the identical resolver, so the two
/// sides agree on the winner without a fragile side-channel.
#[derive(Debug, Clone)]
pub struct MethodCandidate {
    /// The definition id (also the key in `functions`).
    pub def_id: DefId,
    /// Parameter types (positional), used for arity + specificity ranking.
    pub param_tys: Vec<Ty>,
    /// Return type of this candidate.
    pub ret: Ty,
    /// The full signature (generics, effects, lifetimes).
    pub sig: FnSig,
    /// Inline module path where this candidate was defined (empty at root).
    pub module_path: Vec<Arc<str>>,
}

/// A scope containing variable bindings.
#[derive(Debug, Clone)]
struct Scope {
    /// Variable bindings: name -> type scheme.
    bindings: HashMap<Arc<str>, TypeScheme>,
    /// Type parameters in scope.
    type_params: HashMap<Arc<str>, Ty>,
    /// Const generic parameters in scope: name -> declared type (e.g. `usize`).
    const_params: HashMap<Arc<str>, Ty>,
    /// Named type definitions declared in this scope (shadows outer modules).
    type_defs: HashMap<Arc<str>, DefId>,
    /// Kind of scope.
    kind: ScopeKind,
    /// Bindings in this scope declared without `mut` and initialised, which
    /// an assignment may not change.
    immutable: std::collections::HashSet<Arc<str>>,
}

/// Kind of scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    /// Global/module scope.
    Module,
    /// Function body scope.
    Function,
    /// Block scope.
    Block,
    /// Loop scope.
    Loop,
    /// Match arm scope.
    Match,
}

impl Scope {
    fn new(kind: ScopeKind) -> Self {
        Self {
            bindings: HashMap::new(),
            type_params: HashMap::new(),
            const_params: HashMap::new(),
            type_defs: HashMap::new(),
            kind,
            immutable: std::collections::HashSet::new(),
        }
    }
}

/// A type definition (struct or enum).
#[derive(Debug, Clone)]
pub struct TypeDef {
    /// Definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: Arc<str>,
    /// Generic parameters.
    pub generics: Vec<GenericParam>,
    /// Kind of type.
    pub kind: TypeDefKind,
}

/// Kind of type definition.
#[derive(Debug, Clone)]
pub enum TypeDefKind {
    /// Struct.
    Struct(StructDef),
    /// Enum.
    Enum(EnumDef),
}

/// Struct definition.
#[derive(Debug, Clone)]
pub struct StructDef {
    /// Fields (name -> type).
    pub fields: Vec<(Arc<str>, Ty)>,
    /// Is this a tuple struct?
    pub is_tuple: bool,
}

/// Enum definition.
#[derive(Debug, Clone)]
pub struct EnumDef {
    /// Variants.
    pub variants: Vec<EnumVariant>,
}

/// Enum variant.
#[derive(Debug, Clone)]
pub struct EnumVariant {
    /// Variant name.
    pub name: Arc<str>,
    /// Fields (if any).
    pub fields: Vec<(Option<Arc<str>>, Ty)>,
    /// Discriminant (if specified).
    pub discriminant: Option<i128>,
}

/// A generic parameter.
#[derive(Debug, Clone)]
pub struct GenericParam {
    /// Parameter name.
    pub name: Arc<str>,
    /// Parameter index.
    pub index: u32,
    /// Kind of parameter.
    pub kind: GenericParamKind,
}

/// Kind of generic parameter.
#[derive(Debug, Clone)]
pub enum GenericParamKind {
    /// Type parameter with optional bounds.
    Type { bounds: Vec<TraitBound> },
    /// Lifetime parameter.
    Lifetime,
    /// Const parameter.
    Const { ty: Ty },
}

/// A trait bound.
#[derive(Debug, Clone)]
pub struct TraitBound {
    /// The trait being bounded.
    pub trait_id: DefId,
    /// Type arguments for the trait.
    pub args: Vec<Ty>,
}

/// A trait definition.
#[derive(Debug, Clone)]
pub struct TraitDef {
    /// Definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: Arc<str>,
    /// Generic parameters.
    pub generics: Vec<GenericParam>,
    /// Super traits.
    pub supertraits: Vec<TraitBound>,
    /// Associated types.
    pub assoc_types: Vec<AssocType>,
    /// Methods.
    pub methods: Vec<TraitMethod>,
}

/// An associated type in a trait.
#[derive(Debug, Clone)]
pub struct AssocType {
    /// Name.
    pub name: Arc<str>,
    /// Bounds.
    pub bounds: Vec<TraitBound>,
    /// Default type (if any).
    pub default: Option<Ty>,
}

/// A method in a trait.
#[derive(Debug, Clone)]
pub struct TraitMethod {
    /// Name.
    pub name: Arc<str>,
    /// Signature.
    pub sig: FnSig,
    /// Has default implementation?
    pub has_default: bool,
}

/// A trait implementation.
#[derive(Debug, Clone)]
pub struct TraitImpl {
    /// The trait being implemented.
    pub trait_id: DefId,
    /// The type implementing the trait.
    pub self_ty: Ty,
    /// Generic parameters on the impl.
    pub generics: Vec<GenericParam>,
    /// Associated type values.
    pub assoc_types: HashMap<Arc<str>, Ty>,
    /// Method implementations.
    pub methods: HashMap<Arc<str>, DefId>,
    /// Where clauses.
    pub where_clauses: Vec<WhereClause>,
}

/// A where clause.
#[derive(Debug, Clone)]
pub struct WhereClause {
    /// The type being constrained.
    pub ty: Ty,
    /// The bounds.
    pub bounds: Vec<TraitBound>,
}

/// A type alias.
#[derive(Debug, Clone)]
pub struct TypeAlias {
    /// Definition ID.
    pub def_id: DefId,
    /// Name.
    pub name: Arc<str>,
    /// Generic parameters.
    pub generics: Vec<GenericParam>,
    /// The aliased type.
    pub ty: Ty,
}

/// A function signature.
#[derive(Debug, Clone)]
pub struct FnSig {
    /// Generic parameters.
    pub generics: Vec<GenericParam>,
    /// Lifetime parameters (e.g., 'a, 'b in `fn foo<'a, 'b>(...)`)
    pub lifetime_params: Vec<Arc<str>>,
    /// Parameter types (with names).
    pub params: Vec<(Arc<str>, Ty)>,
    /// Return type.
    pub ret: Ty,
    /// Declared effects in the callable signature.
    pub effects: super::effects::EffectRow,
    /// Is unsafe?
    pub is_unsafe: bool,
    /// Is async?
    pub is_async: bool,
    /// Is const?
    pub is_const: bool,
    /// Where clauses.
    pub where_clauses: Vec<WhereClause>,
}

impl TypeContext {
    /// Create a new type context.
    pub fn new() -> Self {
        super::ty::clear_def_names();
        let mut ctx = Self {
            scopes: vec![Scope::new(ScopeKind::Module)],
            module_refs: Vec::new(),
            ref_in_call: false,
            types: HashMap::new(),
            traits: HashMap::new(),
            impls: Vec::new(),
            aliases: HashMap::new(),
            functions: HashMap::new(),
            next_def_id: 0,
            linear_defs: HashSet::new(),
            current_self_ty: None,
            inherent_methods: HashMap::new(),
            specialized_inherent_methods: HashMap::new(),
            assoc_consts: HashMap::new(),
            operator_methods: HashMap::new(),
            param_trait_bounds: HashMap::new(),
            module_bindings: HashMap::new(),
            derive_clone_types: std::collections::HashSet::new(),
            foreign_functions: HashSet::new(),
            generic_function_types: HashMap::new(),
            foreign_statics: HashSet::new(),
            multi_methods: HashMap::new(),
            inferred_local_ints: HashMap::new(),
            inferred_local_vec_elems: HashMap::new(),
            inferred_local_vec_tys: HashMap::new(),
            inferred_local_option_ints: HashMap::new(),
            inferred_local_is_options: HashSet::new(),
            inferred_local_floats: HashMap::new(),
            current_mod_path: Vec::new(),
            const_usize_values: HashMap::new(),
        };
        ctx.init_builtins();
        ctx
    }

    /// Initialize built-in types.
    fn init_builtins(&mut self) {
        // Trait stubs are registered lazily during check_module to avoid
        // shifting DefIds for user types. See register_builtin_traits().
    }

    /// Register common trait stubs so ecosystem code can use `impl Default for X` etc.
    /// Called during check_module AFTER user types are collected.
    pub fn register_builtin_traits(&mut self) {
        let common_traits = [
            "Default",
            "Display",
            "Debug",
            "Clone",
            "Copy",
            "PartialEq",
            "Eq",
            "PartialOrd",
            "Ord",
            "Hash",
            "Send",
            "Sync",
            "Sized",
            "Drop",
            "Iterator",
            "IntoIterator",
            "FromIterator",
            "DoubleEndedIterator",
            "ExactSizeIterator",
            "From",
            "Into",
            "TryFrom",
            "TryInto",
            "AsRef",
            "AsMut",
            "Borrow",
            "BorrowMut",
            "ToOwned",
            "ToString",
            "FromStr",
            "Deref",
            "DerefMut",
            "Index",
            "IndexMut",
            "Add",
            "Sub",
            "Mul",
            "Div",
            "Rem",
            "Neg",
            "Not",
            "AddAssign",
            "SubAssign",
            "MulAssign",
            "DivAssign",
            "RemAssign",
            "BitAnd",
            "BitOr",
            "BitXor",
            "BitAndAssign",
            "BitOrAssign",
            "BitXorAssign",
            "Shl",
            "Shr",
            "ShlAssign",
            "ShrAssign",
            "Fn",
            "FnMut",
            "FnOnce",
            "Future",
            "Error",
            "Read",
            "Write",
            "Seek",
            "BufRead",
            "Serialize",
            "Deserialize",
        ];
        for name in &common_traits {
            // Only register if not already defined by user code
            if self.lookup_trait_by_name(name).is_none() {
                let def_id = self.fresh_def_id();
                self.register_trait(TraitDef {
                    def_id,
                    name: Arc::from(*name),
                    generics: Vec::new(),
                    supertraits: Vec::new(),
                    methods: Vec::new(),
                    assoc_types: Vec::new(),
                });
            }
        }
    }

    /// Generate a fresh definition ID.
    pub fn fresh_def_id(&mut self) -> DefId {
        let id = DefId::new(0, self.next_def_id);
        self.next_def_id += 1;
        id
    }

    /// Mark a type definition as `#[linear]`.
    pub fn mark_linear(&mut self, def_id: DefId) {
        self.linear_defs.insert(def_id);
    }

    /// Whether a type definition is marked `#[linear]`.
    pub fn is_linear_def(&self, def_id: DefId) -> bool {
        self.linear_defs.contains(&def_id)
    }

    // =========================================================================
    // SCOPE MANAGEMENT
    // =========================================================================

    /// Push a new scope.
    pub fn push_scope(&mut self, kind: ScopeKind) {
        self.scopes.push(Scope::new(kind));
    }

    /// Pop the current scope.
    pub fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    /// Get the current scope kind.
    pub fn current_scope_kind(&self) -> ScopeKind {
        self.scopes
            .last()
            .map(|s| s.kind)
            .unwrap_or(ScopeKind::Module)
    }

    /// Check if we're inside a loop.
    pub fn in_loop(&self) -> bool {
        self.scopes.iter().any(|s| s.kind == ScopeKind::Loop)
    }

    /// Check if we're inside a function.
    pub fn in_function(&self) -> bool {
        self.scopes.iter().any(|s| s.kind == ScopeKind::Function)
    }

    // =========================================================================
    // SELF TYPE
    // =========================================================================

    /// Set the current Self type (used when entering an impl block).
    pub fn set_self_ty(&mut self, ty: Option<Ty>) {
        self.current_self_ty = ty;
    }

    /// Get the current Self type.
    pub fn get_self_ty(&self) -> Option<&Ty> {
        self.current_self_ty.as_ref()
    }

    // =========================================================================
    // VARIABLE BINDINGS
    // =========================================================================

    /// Define a variable in the current scope.
    pub fn define_var(&mut self, name: impl Into<Arc<str>>, ty: Ty) {
        let name = name.into();
        if let Some(scope) = self.scopes.last_mut() {
            scope.bindings.insert(name, TypeScheme::mono(ty));
        }
    }

    /// Define a variable with a type scheme (polymorphic).
    pub fn define_var_scheme(&mut self, name: impl Into<Arc<str>>, scheme: TypeScheme) {
        let name = name.into();
        if let Some(scope) = self.scopes.last_mut() {
            scope.bindings.insert(name, scheme);
        }
    }

    /// Record the integer type inferred for the unannotated `let` binding at
    /// `span`. A second, different record for the same span clears it.
    pub fn record_inferred_local_int(&mut self, span: crate::lexer::Span, ty: IntTy) {
        self.inferred_local_ints
            .entry(span)
            .and_modify(|e| {
                if *e != Some(ty) {
                    *e = None;
                }
            })
            .or_insert(Some(ty));
    }

    /// Record the float type inferred for the unannotated `let` binding at
    /// `span`. A second, different record for the same span clears it.
    pub fn record_inferred_local_float(
        &mut self,
        span: crate::lexer::Span,
        ty: super::ty::FloatTy,
    ) {
        self.inferred_local_floats
            .entry(span)
            .and_modify(|e| {
                if *e != Some(ty) {
                    *e = None;
                }
            })
            .or_insert(Some(ty));
    }

    /// The float type the checker inferred for the unannotated `let` binding
    /// at `span`, if one was recorded without conflict.
    pub fn inferred_local_float(&self, span: crate::lexer::Span) -> Option<super::ty::FloatTy> {
        self.inferred_local_floats.get(&span).copied().flatten()
    }

    /// The integer type the checker inferred for the unannotated `let`
    /// binding at `span`, if one was recorded without conflict.
    pub fn inferred_local_int(&self, span: crate::lexer::Span) -> Option<IntTy> {
        self.inferred_local_ints.get(&span).copied().flatten()
    }

    pub fn record_inferred_local_vec_elem(&mut self, span: crate::lexer::Span, elem: Arc<str>) {
        self.inferred_local_vec_elems
            .entry(span)
            .and_modify(|slot| {
                if slot.as_ref() != Some(&elem) {
                    *slot = None;
                }
            })
            .or_insert(Some(elem));
    }

    pub fn inferred_local_vec_elem(&self, span: crate::lexer::Span) -> Option<Arc<str>> {
        self.inferred_local_vec_elems
            .get(&span)
            .and_then(|o| o.clone())
    }

    pub fn record_inferred_local_vec_ty(&mut self, span: crate::lexer::Span, ty: Ty) {
        self.inferred_local_vec_tys
            .entry(span)
            .and_modify(|slot| {
                if slot.as_ref() != Some(&ty) {
                    *slot = None;
                }
            })
            .or_insert(Some(ty));
    }

    pub fn inferred_local_vec_ty(&self, span: crate::lexer::Span) -> Option<&Ty> {
        self.inferred_local_vec_tys
            .get(&span)
            .and_then(|o| o.as_ref())
    }

    pub fn record_inferred_local_option_int(&mut self, span: crate::lexer::Span, ty: IntTy) {
        self.inferred_local_option_ints
            .entry(span)
            .and_modify(|slot| {
                if *slot != Some(ty) {
                    *slot = None;
                }
            })
            .or_insert(Some(ty));
    }

    pub fn inferred_local_option_int(&self, span: crate::lexer::Span) -> Option<IntTy> {
        self.inferred_local_option_ints
            .get(&span)
            .copied()
            .flatten()
    }

    pub fn record_inferred_local_is_option(&mut self, span: crate::lexer::Span) {
        self.inferred_local_is_options.insert(span);
    }

    pub fn inferred_local_is_option(&self, span: crate::lexer::Span) -> bool {
        self.inferred_local_is_options.contains(&span)
    }

    /// Mark whether the binding `name` in the current scope may be assigned.
    pub fn set_var_immutable(&mut self, name: &str, immutable: bool) {
        if let Some(scope) = self.scopes.last_mut() {
            if immutable {
                scope.immutable.insert(Arc::from(name));
            } else {
                scope.immutable.remove(name);
            }
        }
    }

    /// Whether the nearest binding of `name` was declared without `mut` and
    /// initialised (so `name = v` is refused).
    pub fn var_is_immutable(&self, name: &str) -> bool {
        for scope in self.scopes.iter().rev() {
            if scope.bindings.contains_key(name) {
                return scope.immutable.contains(name);
            }
        }
        false
    }

    /// Look up a variable.
    pub fn lookup_var(&self, name: &str) -> Option<Ty> {
        for scope in self.scopes.iter().rev() {
            if let Some(scheme) = scope.bindings.get(name) {
                return Some(scheme.instantiate());
            }
        }
        None
    }

    /// True when the innermost binding of `name` is in the module scope, so a
    /// use of `name` here refers to a top-level definition.
    pub fn binds_at_module_scope(&self, name: &str) -> bool {
        for (depth, scope) in self.scopes.iter().enumerate().rev() {
            if scope.bindings.contains_key(name) {
                return depth == 0;
            }
        }
        false
    }

    /// Record a resolved reference to a module-scope name.
    pub fn record_module_ref(&mut self, name: &str, start: u32, end: u32) {
        let call = std::mem::take(&mut self.ref_in_call);
        self.module_refs.push((Arc::from(name), start, end, call));
    }

    /// Mark the next recorded reference as the callee of a call.
    pub fn set_ref_in_call(&mut self, on: bool) {
        self.ref_in_call = on;
    }

    /// Every resolved reference to a module-scope name, in check order.
    pub fn module_refs(&self) -> &[(Arc<str>, u32, u32, bool)] {
        &self.module_refs
    }

    /// Look up a variable's type scheme.
    pub fn lookup_var_scheme(&self, name: &str) -> Option<&TypeScheme> {
        for scope in self.scopes.iter().rev() {
            if let Some(scheme) = scope.bindings.get(name) {
                return Some(scheme);
            }
        }
        None
    }

    /// Mark a function name as originating from an extern block.
    pub fn register_foreign_function(&mut self, name: impl Into<Arc<str>>) {
        self.foreign_functions.insert(name.into());
    }

    /// Record a top-level generic function and its declared type.
    pub fn register_generic_function(&mut self, name: impl Into<Arc<str>>, ty: Ty) {
        self.generic_function_types.insert(name.into(), ty);
    }

    /// The declared type of a top-level generic function, if `name` is one.
    pub fn generic_function_type(&self, name: &str) -> Option<&Ty> {
        self.generic_function_types.get(name)
    }

    /// Return true when a function name was declared in an extern block.
    pub fn is_foreign_function(&self, name: &str) -> bool {
        self.foreign_functions.contains(name)
    }

    /// Mark a static name as originating from an extern block.
    pub fn register_foreign_static(&mut self, name: impl Into<Arc<str>>) {
        self.foreign_statics.insert(name.into());
    }

    /// Return true when a static name was declared in an extern block.
    pub fn is_foreign_static(&self, name: &str) -> bool {
        self.foreign_statics.contains(name)
    }

    // =========================================================================
    // TYPE PARAMETERS
    // =========================================================================

    /// Define a type parameter in the current scope.
    pub fn define_type_param(&mut self, name: impl Into<Arc<str>>, ty: Ty) {
        let name = name.into();
        if let Some(scope) = self.scopes.last_mut() {
            scope.type_params.insert(name, ty);
        }
    }

    /// Look up a type parameter.
    pub fn lookup_type_param(&self, name: &str) -> Option<&Ty> {
        for scope in self.scopes.iter().rev() {
            if let Some(ty) = scope.type_params.get(name) {
                return Some(ty);
            }
        }
        None
    }

    /// Define a const generic parameter in the current scope.
    pub fn define_const_param(&mut self, name: impl Into<Arc<str>>, ty: Ty) {
        let name = name.into();
        if let Some(scope) = self.scopes.last_mut() {
            scope.const_params.insert(name, ty);
        }
    }

    /// Look up a const generic parameter in scope.
    pub fn lookup_const_param(&self, name: &str) -> Option<&Ty> {
        for scope in self.scopes.iter().rev() {
            if let Some(ty) = scope.const_params.get(name) {
                return Some(ty);
            }
        }
        None
    }

    /// Record a compile-time `const` non-negative integer value for array length evaluation.
    pub fn register_const_usize(&mut self, name: impl Into<Arc<str>>, value: usize) {
        self.const_usize_values.insert(name.into(), value);
    }

    /// Look up a known compile-time `const` non-negative integer value.
    pub fn lookup_const_usize(&self, name: &str) -> Option<usize> {
        self.const_usize_values.get(name).copied()
    }

    // =========================================================================
    // TYPE DEFINITIONS
    // =========================================================================

    /// Register a type definition.
    pub fn register_type(&mut self, def: TypeDef) {
        super::ty::register_def_name(def.def_id, def.name.clone());
        if let Some(scope) = self.scopes.last_mut() {
            scope.type_defs.insert(def.name.clone(), def.def_id);
        }
        self.types.insert(def.def_id, def);
    }

    /// Look up a type definition declared directly in the innermost scope.
    pub fn lookup_type_in_current_scope(&self, name: &str) -> Option<DefId> {
        self.scopes
            .last()
            .and_then(|scope| scope.type_defs.get(name).copied())
    }

    /// Look up a type definition by ID.
    pub fn lookup_type(&self, def_id: DefId) -> Option<&TypeDef> {
        self.types.get(&def_id)
    }

    /// Look up a type definition by name.
    /// Prefers definitions in the innermost enclosing scope (so inline modules
    /// with same-named enums/structs do not collide); falls back to the lowest
    /// DefId in the global table for deterministic behavior.
    pub fn lookup_type_by_name(&self, name: &str) -> Option<&TypeDef> {
        for scope in self.scopes.iter().rev() {
            if let Some(def_id) = scope.type_defs.get(name) {
                if let Some(def) = self.types.get(def_id) {
                    return Some(def);
                }
            }
        }
        self.types
            .iter()
            .filter(|(_, t)| t.name.as_ref() == name)
            .min_by_key(|(def_id, _)| *def_id)
            .map(|(_, t)| t)
    }

    // =========================================================================
    // TRAIT DEFINITIONS
    // =========================================================================

    /// Register a trait definition.
    pub fn register_trait(&mut self, def: TraitDef) {
        self.traits.insert(def.def_id, def);
    }

    /// Look up a trait definition.
    pub fn lookup_trait(&self, def_id: DefId) -> Option<&TraitDef> {
        self.traits.get(&def_id)
    }

    /// Look up a trait by name (deterministic: lowest DefId wins).
    pub fn lookup_trait_by_name(&self, name: &str) -> Option<&TraitDef> {
        self.traits
            .iter()
            .filter(|(_, t)| t.name.as_ref() == name)
            .min_by_key(|(def_id, _)| *def_id)
            .map(|(_, t)| t)
    }

    // =========================================================================
    // TRAIT IMPLEMENTATIONS
    // =========================================================================

    /// Register a trait implementation.
    pub fn register_impl(&mut self, impl_: TraitImpl) {
        self.impls.push(impl_);
    }

    /// Find implementations of a trait for a type.
    pub fn find_impls(&self, trait_id: DefId, _self_ty: &Ty) -> Vec<&TraitImpl> {
        self.impls
            .iter()
            .filter(|impl_| impl_.trait_id == trait_id)
            .collect()
    }

    /// Look up a method available on a type via trait implementations.
    ///
    /// Searches all registered trait impls whose `self_ty` matches the given
    /// type and returns the trait method signature if found.
    pub fn lookup_trait_method(&self, self_ty: &Ty, method_name: &str) -> Option<&TraitMethod> {
        // Auto-deref the receiver: a `&self`/`&mut self` method is invoked on a
        // `&T`/`&mut T`, but the impl's `self_ty` is the bare `T`. Look through
        // one layer of reference (or raw pointer) so reference receivers match.
        let lookup_ty = match &self_ty.kind {
            TyKind::Ref(_, _, inner) | TyKind::Ptr(_, inner) => inner.as_ref(),
            _ => self_ty,
        };
        // Find trait impls whose self_ty matches
        for impl_ in &self.impls {
            let matches = match (&impl_.self_ty.kind, &lookup_ty.kind) {
                (TyKind::Adt(d1, _), TyKind::Adt(d2, _)) => d1 == d2,
                (TyKind::Str, TyKind::Str)
                | (TyKind::Bool, TyKind::Bool)
                | (TyKind::Char, TyKind::Char)
                | (TyKind::Slice(_), TyKind::Slice(_)) => true,
                (TyKind::Int(a), TyKind::Int(b)) => a == b,
                (TyKind::Float(a), TyKind::Float(b)) => a == b,
                (TyKind::Array(_, n1), TyKind::Array(_, n2)) => n1 == n2,
                _ => false,
            };
            if !matches {
                continue;
            }
            // Look up the method signature from the trait definition.
            let Some(trait_def) = self.traits.get(&impl_.trait_id) else {
                continue;
            };
            let Some(method) = trait_def
                .methods
                .iter()
                .find(|m| m.name.as_ref() == method_name)
            else {
                continue;
            };
            // The method is callable on this type if either the impl provides
            // its own definition, or the trait supplies a default body. The
            // latter is what makes provided/default trait methods such as
            // `PartialEq::ne` resolve when an `impl` only overrides `eq`.
            if impl_.methods.contains_key(method_name) || method.has_default {
                return Some(method);
            }
        }
        None
    }

    // =========================================================================
    // INHERENT METHODS
    // =========================================================================

    /// Register an inherent method on a user-defined type.
    /// This is used for `impl Type { fn method(...) }` without a trait.
    pub fn register_inherent_method(
        &mut self,
        type_def_id: DefId,
        method_name: Arc<str>,
        sig: FnSig,
    ) {
        self.inherent_methods.insert(
            (type_def_id, method_name.clone()),
            TraitMethod {
                name: method_name,
                sig,
                has_default: false,
            },
        );
    }

    /// Register a specialized inherent method on a concrete generic instantiation
    /// (e.g. `impl AnimationChannel<Vec3> { fn sample(...) -> Vec3 }`).
    pub fn register_specialized_inherent_method(
        &mut self,
        type_def_id: DefId,
        type_args: Vec<Ty>,
        method_name: Arc<str>,
        sig: FnSig,
    ) {
        let entry = self
            .specialized_inherent_methods
            .entry((type_def_id, method_name.clone()))
            .or_default();
        let tm = TraitMethod {
            name: method_name,
            sig,
            has_default: false,
        };
        if let Some(existing) = entry.iter_mut().find(|(args, _)| *args == type_args) {
            existing.1 = tm;
        } else {
            entry.push((type_args, tm));
        }
    }

    /// Look up an inherent method on a type by DefId, preferring a specialized
    /// impl whose concrete type arguments match `type_args`.
    pub fn lookup_inherent_method_for_args(
        &self,
        type_def_id: DefId,
        type_args: &[Ty],
        method_name: &str,
    ) -> Option<&TraitMethod> {
        if !type_args.is_empty() {
            if let Some(specs) = self
                .specialized_inherent_methods
                .get(&(type_def_id, Arc::from(method_name)))
            {
                if let Some((_, tm)) = specs.iter().find(|(args, _)| args.as_slice() == type_args) {
                    return Some(tm);
                }
            }
        }
        self.lookup_inherent_method(type_def_id, method_name)
    }

    /// Look up an inherent method on a type by DefId.
    pub fn lookup_inherent_method(
        &self,
        type_def_id: DefId,
        method_name: &str,
    ) -> Option<&TraitMethod> {
        self.inherent_methods
            .get(&(type_def_id, Arc::from(method_name)))
    }

    /// Look up an inherent method by type name string (fallback for path-based resolution).
    /// Looks up the type's DefId first, then searches by DefId.
    pub fn lookup_inherent_method_by_name(
        &self,
        type_name: &str,
        method_name: &str,
    ) -> Option<&TraitMethod> {
        // Find the type's DefId by name
        if let Some(type_def) = self.lookup_type_by_name(type_name) {
            let def_id = type_def.def_id;
            return self.lookup_inherent_method(def_id, method_name);
        }
        None
    }

    // =========================================================================
    // TYPE PARAMETER TRAIT BOUNDS
    // =========================================================================

    /// Register trait bounds for a type parameter (e.g., `T: Clone + Debug`).
    ///
    /// Bounds accumulate: a parameter can gather bounds from several sources
    /// (an inline `T: A`, a where-clause `where T: B`, and an enclosing impl's
    /// `impl<T: C>`). Each call adds to the parameter's existing set rather than
    /// replacing it, so none of those sources clobbers another.
    pub fn register_param_bounds(&mut self, param_name: Arc<str>, trait_names: Vec<Arc<str>>) {
        let entry = self.param_trait_bounds.entry(param_name).or_default();
        for name in trait_names {
            if !entry.contains(&name) {
                entry.push(name);
            }
        }
    }

    /// Clear all type parameter trait bounds (call when leaving a generic scope).
    pub fn clear_param_bounds(&mut self) {
        self.param_trait_bounds.clear();
    }

    /// Clone the current type-parameter trait bounds so they can be restored
    /// later. Used to layer a method's own bounds on top of an enclosing impl's
    /// bounds and then unwind cleanly without disturbing what is in scope now.
    pub fn param_bounds_snapshot(&self) -> HashMap<Arc<str>, Vec<Arc<str>>> {
        self.param_trait_bounds.clone()
    }

    /// Restore a previously snapshotted type-parameter trait-bound map.
    pub fn restore_param_bounds(&mut self, bounds: HashMap<Arc<str>, Vec<Arc<str>>>) {
        self.param_trait_bounds = bounds;
    }

    /// Look up a method on a type parameter by searching its trait bounds.
    ///
    /// For `T: Ord + Display`, this searches the `Ord` and `Display` trait
    /// definitions for the named method and returns the first match.
    pub fn lookup_param_method(&self, param_name: &str, method_name: &str) -> Option<&TraitMethod> {
        let bounds = self.param_trait_bounds.get(param_name)?;
        for trait_name in bounds {
            // Search all trait definitions with this name (a user-defined trait
            // like `trait Debug { fn fmt(...) }` may have methods while the
            // built-in prelude stub with a lower DefId has an empty method list).
            let mut matching_traits: Vec<_> = self
                .traits
                .iter()
                .filter(|(_, t)| t.name.as_ref() == trait_name.as_ref())
                .collect();
            matching_traits.sort_by_key(|(def_id, _)| *def_id);
            for (_, trait_def) in matching_traits {
                if let Some(method) = trait_def
                    .methods
                    .iter()
                    .find(|m| m.name.as_ref() == method_name)
                {
                    return Some(method);
                }
            }
        }
        None
    }

    // =========================================================================
    // MODULE BINDINGS
    // =========================================================================

    /// Record an associated constant on a type (`impl T { const C: Ty = ... }`).
    pub fn register_assoc_const(&mut self, type_def_id: DefId, name: Arc<str>, ty: Ty) {
        self.assoc_consts.insert((type_def_id, name), ty);
    }

    /// Look up an associated constant by type name and constant name.
    pub fn lookup_assoc_const_by_name(&self, type_name: &str, const_name: &str) -> Option<&Ty> {
        let def_id = self.lookup_type_by_name(type_name)?.def_id;
        self.assoc_consts.get(&(def_id, Arc::from(const_name)))
    }

    /// Record an operator implementation overload for a receiver type.
    pub fn register_operator_method(
        &mut self,
        target: OperatorTarget,
        method: Arc<str>,
        rhs: Option<Ty>,
        ret: Ty,
    ) {
        let entry = self.operator_methods.entry((target, method)).or_default();
        if !entry.iter().any(|(existing_rhs, _)| *existing_rhs == rhs) {
            entry.push((rhs, ret));
        }
    }

    /// All registered `(rhs, ret)` overloads of an operator on `target`.
    pub fn lookup_operator_methods(
        &self,
        target: OperatorTarget,
        method: &str,
    ) -> &[(Option<Ty>, Ty)] {
        self.operator_methods
            .get(&(target, Arc::from(method)))
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// The first right operand type and result type of an operator a user type
    /// implements.
    pub fn lookup_operator_method(
        &self,
        type_def_id: DefId,
        method: &str,
    ) -> Option<&(Option<Ty>, Ty)> {
        self.lookup_operator_methods(OperatorTarget::Adt(type_def_id), method)
            .first()
    }

    /// Record that the struct `name` is declared with `#[derive(Clone)]`.
    pub fn mark_derive_clone(&mut self, name: Arc<str>) {
        self.derive_clone_types.insert(name);
    }

    /// Whether the type `def_id` is a struct declared with `#[derive(Clone)]`.
    pub fn derives_clone(&self, def_id: DefId) -> bool {
        self.lookup_type(def_id)
            .is_some_and(|t| self.derive_clone_types.contains(&t.name))
    }

    /// Register a module's exported bindings for use-statement resolution.
    pub fn register_module_bindings(
        &mut self,
        name: Arc<str>,
        bindings: HashMap<Arc<str>, TypeScheme>,
    ) {
        self.module_bindings.insert(name, bindings);
    }

    /// Look up a binding in a named module.
    pub fn lookup_module_binding(&self, module: &str, name: &str) -> Option<Ty> {
        self.module_bindings
            .get(module)?
            .get(name)
            .map(|scheme| scheme.instantiate())
    }

    /// Return a clone of the current scope's variable bindings.
    pub fn current_scope_bindings(&self) -> HashMap<Arc<str>, TypeScheme> {
        self.scopes
            .last()
            .map(|s| s.bindings.clone())
            .unwrap_or_default()
    }

    /// Return whether the innermost (current) scope already binds `name`.
    pub fn current_scope_has_binding(&self, name: &str) -> bool {
        self.scopes
            .last()
            .is_some_and(|s| s.bindings.contains_key(name))
    }

    /// Return a clone of a named module's bindings (for glob imports).
    pub fn clone_module_bindings(&self, module: &str) -> Option<HashMap<Arc<str>, TypeScheme>> {
        self.module_bindings.get(module).cloned()
    }

    // =========================================================================
    // TYPE ALIASES
    // =========================================================================

    /// Register a type alias.
    pub fn register_alias(&mut self, alias: TypeAlias) {
        self.aliases.insert(alias.def_id, alias);
    }

    /// Look up a type alias.
    pub fn lookup_alias(&self, def_id: DefId) -> Option<&TypeAlias> {
        self.aliases.get(&def_id)
    }

    // =========================================================================
    // FUNCTIONS
    // =========================================================================

    /// Register a function signature.
    pub fn register_function(&mut self, def_id: DefId, sig: FnSig) {
        self.functions.insert(def_id, sig);
    }

    /// Return the current inline module path stack (empty at root).
    pub fn current_mod_path(&self) -> &[Arc<str>] {
        &self.current_mod_path
    }

    /// Push an inline module name onto the current module path stack.
    pub fn push_mod_path(&mut self, name: Arc<str>) {
        self.current_mod_path.push(name);
    }

    /// Pop the innermost inline module name from the current module path stack.
    pub fn pop_mod_path(&mut self) {
        self.current_mod_path.pop();
    }

    /// Look up a function signature.
    pub fn lookup_function(&self, def_id: DefId) -> Option<&FnSig> {
        self.functions.get(&def_id)
    }

    /// Append a dispatch candidate for `name` (multiple-dispatch registry).
    /// Called once per function definition at collection time.
    pub fn register_method_candidate(&mut self, name: Arc<str>, candidate: MethodCandidate) {
        let candidates = self.multi_methods.entry(name).or_default();
        // Multiple dispatch selects a method by the tuple of argument types, so
        // two candidates with an identical parameter-type signature are
        // indistinguishable and can never form a legitimate overload set. Such an
        // exact duplicate is a redundant re-registration (most commonly an
        // external `mod foo;` module, which the type checker loads and registers
        // in BOTH the collect pass and the check pass), not a new method. Keeping
        // it would make every call to that name a spurious "equally-specific
        // candidates" ambiguity. Drop the duplicate; keep the first. Genuine
        // overloads differ in parameter types and are unaffected. (Before
        // multiple dispatch a second same-signature definition silently
        // overwrote the first, so this preserves the historical single-method
        // behavior for that case.)
        // Unresolved type variables are compared by position, not by number:
        // the two loads of one module give a parameter whose type is not known
        // yet a fresh variable each time (`?T96` and `?T310`), and those copies
        // made `jnum_at(items, 0, 0.0)` ambiguous with itself.
        let shape = |tys: &[Ty]| -> Vec<String> {
            tys.iter()
                .map(|t| erase_type_vars(&t.to_string()))
                .collect()
        };
        let new_shape = shape(&candidate.param_tys);
        if candidates.iter().any(|c| {
            c.module_path == candidate.module_path
                && (c.param_tys == candidate.param_tys || shape(&c.param_tys) == new_shape)
        }) {
            return;
        }
        // If an earlier pass registered the same inline-module function with an
        // elided-arg `Vec` (e.g. `&mut Vec`) and this pass supplies the concrete
        // `Vec<T>` (e.g. `&mut Vec<u8>`), upgrade the existing slot in place rather
        // than leaving an ambiguous duplicate candidate.
        let strip_vec_args = |s: &str| -> String {
            if let Some(pos) = s.find("Vec<") {
                if let Some(end) = s[pos..].find('>') {
                    let mut out = String::with_capacity(s.len());
                    out.push_str(&s[..pos + 3]);
                    out.push_str(&s[pos + end + 1..]);
                    return out;
                }
            }
            s.to_string()
        };
        let new_elided: Vec<String> = new_shape.iter().map(|s| strip_vec_args(s)).collect();
        if let Some(existing) = candidates.iter_mut().find(|c| {
            let es = shape(&c.param_tys);
            es.len() == new_elided.len()
                && es
                    .iter()
                    .zip(new_elided.iter())
                    .all(|(a, b)| strip_vec_args(a) == *b)
        }) {
            let new_has_args = new_shape.iter().any(|s| s.contains("Vec<"));
            let old_has_args = shape(&existing.param_tys)
                .iter()
                .any(|s| s.contains("Vec<"));
            if new_has_args && !old_has_args {
                *existing = candidate;
            }
            return;
        }
        candidates.push(candidate);
    }

    /// All dispatch candidates registered under `name`, if any.
    pub fn method_candidates(&self, name: &str) -> Option<&[MethodCandidate]> {
        self.multi_methods.get(name).map(|v| v.as_slice())
    }

    // =========================================================================
    // GENERALIZATION
    // =========================================================================

    /// Generalize a type to a type scheme by quantifying over free variables
    /// that are not in the environment.
    pub fn generalize(&self, ty: &Ty) -> TypeScheme {
        let free_in_ty = ty.free_vars();
        let free_in_env = self.free_vars_in_env();

        let vars: Vec<_> = free_in_ty.difference(&free_in_env).cloned().collect();

        TypeScheme::poly(vars, ty.clone())
    }

    /// Collect all free type variables in the environment.
    fn free_vars_in_env(&self) -> std::collections::HashSet<TyVarId> {
        let mut vars = std::collections::HashSet::new();
        for scope in &self.scopes {
            for scheme in scope.bindings.values() {
                // Don't include bound variables from the scheme
                let free = scheme.ty.free_vars();
                for var in free {
                    if !scheme.vars.contains(&var) {
                        vars.insert(var);
                    }
                }
            }
        }
        vars
    }
}

impl Default for TypeContext {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scope_management() {
        let mut ctx = TypeContext::new();

        ctx.define_var("x", Ty::int(IntTy::I32));
        assert!(ctx.lookup_var("x").is_some());

        ctx.push_scope(ScopeKind::Block);
        ctx.define_var("y", Ty::bool());
        assert!(ctx.lookup_var("x").is_some());
        assert!(ctx.lookup_var("y").is_some());

        ctx.pop_scope();
        assert!(ctx.lookup_var("x").is_some());
        assert!(ctx.lookup_var("y").is_none()); // y is out of scope
    }

    #[test]
    fn test_generalization() {
        let ctx = TypeContext::new();

        let v = TyVarId::fresh();
        let ty = Ty::function(vec![Ty::var(v)], Ty::var(v));

        let scheme = ctx.generalize(&ty);
        assert_eq!(scheme.vars.len(), 1);
    }
}

/// A type's text with every inference variable (`?T12`) written as `?`.
fn erase_type_vars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '?' && chars.peek() == Some(&'T') {
            chars.next();
            while chars.peek().is_some_and(|d| d.is_ascii_digit()) {
                chars.next();
            }
            out.push('?');
        } else {
            out.push(c);
        }
    }
    out
}
