// ===============================================================================
// BUILDLANG CODE GENERATOR - AST TO MIR LOWERING
// ===============================================================================
// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2022-2026 Zain Dana Harper.
// ===============================================================================

//! Lowering from AST to MIR.
//!
//! This pass transforms the type-checked AST into MIR (Mid-level IR).
//!
//! The lowering is split across several submodules:
//! - `expr`: Block, statement, and expression lowering
//! - `types`: Type lowering, const evaluation, and generic monomorphization
//! - `macros`: Closure, effect, builtin macro, and iterator chain lowering

mod array_places;
mod asserts;
pub(crate) mod c_abi;
mod drops;
mod env_macro;
mod expr;
mod format;
mod generic_methods;
mod global_init;
mod global_places;
mod limits;
mod lowlevel;
mod macros;
mod option_combinators;
pub(crate) mod parallel;
mod rejections;
mod slice_escape;
mod string_parse;
mod tail_resume;
#[cfg(test)]
mod tests;
mod types;
mod unwrap_trap;
mod use_globs;
mod vec_range;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::ast::{self, ItemKind};
use crate::types::TypeContext;

use super::backend::CodegenResult;
use super::builder::{values, MirBuilder, MirModuleBuilder};
use super::ir::*;

/// One parameter position of an overloaded definition, as seen by codegen's
/// dispatch resolver. Either a concrete lowered type or a generic type-parameter
/// slot (`T`), which matches any argument (least specific). Mirrors the checker's
/// distinction between a concrete `Ty` and a `TyKind::Param` in
/// `dispatch_position_match` (see `types::infer::dispatch_position_match`); the
/// two must stay in agreement so both sides pick the same winner.
#[derive(Debug, Clone)]
pub(crate) enum ParamSlot {
    /// A concrete parameter type (ranked by structural match / numeric coercion).
    Concrete(MirType),
    /// A generic type-parameter slot; matches any argument as `Generic`.
    Generic,
}

/// One candidate definition of an overloaded name in the codegen dispatch
/// registry. `is_generic` records whether the definition itself is generic (so a
/// selected generic winner is monomorphized via `lower_generic_call`, not emitted
/// as a mangled concrete function).
#[derive(Debug, Clone)]
pub(crate) struct MultiFnSig {
    /// Parameter slots in declaration order (concrete or generic).
    pub(crate) slots: Vec<ParamSlot>,
    /// Whether this definition has type generics (routes to monomorphization).
    pub(crate) is_generic: bool,
}

/// The definition a call site resolves to, once the shared resolver has picked
/// the unique most-specific candidate among an overloaded name's siblings.
pub(crate) enum OverloadTarget {
    /// A concrete definition, emitted under this mangled `name_<param-tuple>`.
    Concrete(Arc<str>),
    /// A generic definition; the call must be lowered through
    /// `lower_generic_call` (monomorphized on demand), not called directly.
    Generic,
}

/// A parameter that receives a capturing closure: its index, the closure's
/// function name, and the name and type of each captured value.
pub(crate) type ClosureParam = (usize, Arc<str>, Vec<(Arc<str>, MirType)>);

/// The struct that carries a closure's captured values: its name, and each
/// field's name and type.
pub(crate) type ClosureEnv = (Arc<str>, Vec<(Arc<str>, MirType)>);

/// AST to MIR lowerer.
pub struct MirLowerer<'ctx> {
    /// Type context.
    ctx: &'ctx TypeContext,
    /// Module builder.
    module: MirModuleBuilder,
    /// Variable to local mapping (per function).
    var_map: HashMap<Arc<str>, LocalId>,
    /// Loop context stack (continue_block, break_block, optional loop label).
    /// The label lets `break 'name` / `continue 'name` target an enclosing loop
    /// instead of the innermost one.
    loop_stack: Vec<(BlockId, BlockId, Option<String>)>,
    /// For each entry of `loop_stack`, how many drop scopes were open when the
    /// loop began, so `break` and `continue` drop the scopes inside it.
    pub(crate) loop_drop_depths: Vec<usize>,
    /// Result local of a `loop` that a `break value` assigned, keyed by the
    /// loop's exit block, so `let r = loop { ... break v; }` binds `v`.
    loop_break_values: HashMap<BlockId, LocalId>,
    /// Locals that hold a `char` (MIR stores a char as a u32 code point), so
    /// `{}` prints the character rather than its number.
    pub(crate) char_locals: std::collections::HashSet<LocalId>,
    /// Locals known to hold a reference (`&T`), from a `&` parameter, a `&`
    /// annotation on a `let`, a `&expr` initializer, or a copy of one. MIR
    /// lowers references and raw pointers to the same pointer type; this set
    /// lets `a == b` on two `&str` compare contents while two raw pointers
    /// still compare addresses.
    pub(crate) ref_locals: std::collections::HashSet<LocalId>,
    /// Locals (vectors, or pointers to vectors) whose elements are chars, from
    /// a `Vec<char>` annotation on a `let` or a parameter.
    pub(crate) char_vec_locals: std::collections::HashSet<LocalId>,
    /// Top-level user functions lowered under `user_fn_c_name` because their
    /// names collide with a C library or runtime name.
    pub(crate) shadow_fns: std::collections::HashSet<Arc<str>>,
    /// The index pattern and the counter of a `for (i, x) in X.enumerate()`
    /// whose inner loop over `X` has not bound its element yet. Set by
    /// `lower_for_enumerate`, taken by `bind_for_element`.
    pub(crate) pending_enumerate: Option<(ast::Pattern, LocalId)>,
    /// True once `bind_for_element` has bound the index of the innermost
    /// `enumerate` loop being lowered.
    pub(crate) enumerate_bound: bool,
    /// Constants and statics declared `char`. A char is an integer in MIR, so
    /// printing one as a character needs to know where it came from.
    pub(crate) char_globals: std::collections::HashSet<Arc<str>>,
    /// Constants and statics declared `&str` with a literal. The global holds
    /// the string; a use of the name is a reference to it.
    pub(crate) str_ref_globals: std::collections::HashSet<Arc<str>>,
    /// Locals declared `&str` or `&String`: a parameter, an annotated `let`, or
    /// a use of a `&str` constant. A string method on one reads through it.
    pub(crate) str_ref_locals: std::collections::HashSet<LocalId>,
    /// `type Name = T;` at the top level: the name stands for `T`.
    pub(crate) type_aliases: HashMap<Arc<str>, ast::Type>,
    /// Unannotated `vec_new()` bindings whose element type waits for the first
    /// push: binding local -> every local to retype (constructor temp, binding).
    pub(crate) pending_untyped_vecs: HashMap<LocalId, Vec<LocalId>>,
    /// Set while lowering the initializer of such a binding.
    pub(crate) untyped_vec_new_binding: bool,
    /// The constructor temp the initializer created, for the binding to claim.
    pub(crate) untyped_vec_new_dest: Option<LocalId>,
    /// Counter for the temporaries of a store into a vector element's field.
    pub(crate) vec_store_counter: u32,
    /// Pending vectors read before their first push (their type is then fixed).
    pub(crate) observed_pending_vecs: std::collections::HashSet<LocalId>,
    /// True while lowering a re-parsed macro argument, whose spans do not
    /// index into the file.
    pub(crate) in_macro_fragment: bool,
    /// Current function builder.
    current_fn: Option<MirBuilder>,
    /// Source code (for extracting token text in macro expansion).
    source: Option<Arc<str>>,
    /// Counter for generating unique closure function names.
    closure_count: u32,
    /// Impl method registry: maps (TypeName, MethodName) -> mangled function name.
    impl_methods: HashMap<(Arc<str>, Arc<str>), Arc<str>>,
    /// Names of the `Type_clone` functions made for `#[derive(Clone)]`. Each
    /// takes `self` by value. A call may be lowered before the function
    /// exists (the struct is declared further down), so the call site reads
    /// this set to know the receiver is wanted by value.
    derived_clone_fns: HashSet<Arc<str>>,
    /// Generic function ASTs stored for monomorphization: name -> FnDef clone.
    generic_functions: HashMap<Arc<str>, ast::FnDef>,
    /// Owner impl struct name for generic methods deferred from `impl Type { fn m<T: ...>(...) }`,
    /// so on-demand monomorphization resolves `Self` to the concrete type name.
    generic_impl_owner: HashMap<Arc<str>, Arc<str>>,
    /// Generic enum ASTs stored for monomorphization: name -> EnumDef clone.
    generic_enums: HashMap<Arc<str>, ast::EnumDef>,
    /// Generic struct ASTs stored for monomorphization: name -> StructDef clone.
    generic_structs: HashMap<Arc<str>, ast::StructDef>,
    /// All non-generic/generic top-level struct and enum names declared anywhere in the module
    /// (including merged stdlib modules), collected before Pass 1 so Pass 1 and Pass 2 agree
    /// on whether `Vec2`/`Vec3`/`Vec4` refer to user/stdlib structs or built-in `build_vecN`.
    defined_type_names: HashSet<Arc<str>>,
    /// Set of already-generated monomorphized specializations (mangled names).
    monomorphized: HashSet<Arc<str>>,
    /// Trait definitions: maps trait name -> ordered list of method signatures.
    /// Used to generate vtable structs and dispatch.
    trait_methods: HashMap<Arc<str>, Vec<(Arc<str>, MirFnSig)>>,
    /// Trait implementations: maps (TraitName, TypeName) -> ordered method names.
    /// Used to populate vtable entries.
    trait_impls: HashMap<(Arc<str>, Arc<str>), Vec<Arc<str>>>,
    /// Effect definitions: maps effect name -> vec of (operation_name, param_types).
    effect_defs: HashMap<Arc<str>, Vec<(Arc<str>, Vec<MirType>)>>,
    effect_op_rets: HashMap<(Arc<str>, Arc<str>), MirType>,
    /// Closure capture registry: maps closure function name -> list of
    /// (captured_var_name, captured_var_local_id) pairs.  When a call is made
    /// through a local that was assigned from a capturing closure, the extra
    /// captured values are appended as arguments.
    closure_captures: HashMap<Arc<str>, Vec<(Arc<str>, LocalId)>>,
    /// Maps a *local variable* (by its LocalId) that holds a closure function
    /// pointer to the closure's internal function name, so that `lower_call`
    /// can look up captures.
    local_closure_name: HashMap<LocalId, Arc<str>>,
    /// Set by a generic call for the specialisation it is about to lower:
    /// for each parameter that receives a capturing closure, the parameter
    /// index, the closure's function name, and the name and type of every
    /// captured value. The specialisation takes those values as extra
    /// parameters after the declared ones.
    pub(crate) pending_closure_params: Vec<ClosureParam>,
    /// Parameter types for the next closure written in place, for its
    /// parameters that have no written type (`opt.map(|x| x * 2)`).
    pub(crate) closure_param_hint: Option<Vec<MirType>>,
    /// The Ok type of the `let` annotation being initialised, for a
    /// `s.parse()` written without a turbofish.
    pub(crate) parse_target_hint: Option<MirType>,
    /// Types with an `impl Drop`, by name, to their `T_drop` function.
    pub(crate) drop_fns: HashMap<Arc<str>, Arc<str>>,
    /// The owned values with a Drop impl in each open block of the function
    /// being lowered, outermost first (see `drops.rs`).
    pub(crate) drop_scopes: Vec<Vec<drops::DropSlot>>,
    /// Methods, as (type name, method name), whose `self` is taken by value.
    pub(crate) by_value_self: HashSet<(Arc<str>, Arc<str>)>,
    /// Functions declared to return `impl Trait`, by name, kept so one
    /// can be lowered the first time it is called: what it returns is
    /// known only from its body.
    pub(crate) impl_return_fns: HashMap<Arc<str>, ast::FnDef>,
    /// Functions from `impl_return_fns` already lowered.
    pub(crate) impl_return_done: HashSet<Arc<str>>,
    /// A function that returns a capturing closure -> that closure's name.
    pub(crate) fn_closure_env: HashMap<Arc<str>, Arc<str>>,
    /// Closure name -> the struct that carries its captured values out of
    /// the function that made it, and each field's name and type.
    pub(crate) closure_env_fields: HashMap<Arc<str>, ClosureEnv>,
    /// Locals that hold such a struct -> the closure they stand for.
    pub(crate) local_env_closure: HashMap<LocalId, Arc<str>>,
    /// Parameter and return types of every top-level function that is not
    /// generic, by name, so a function named as a value has a type before
    /// its body is lowered.
    pub(crate) fn_ast_sigs: HashMap<Arc<str>, (Vec<ast::Type>, Option<ast::Type>)>,
    /// Top-level functions with a foreign ABI (`extern "C" fn`). The module
    /// loader leaves their names unprefixed, so `kern::fk_area` names
    /// `fk_area` (see `qualified_fn_name`).
    pub(crate) c_abi_fns: HashSet<Arc<str>>,
    /// Generic impl blocks stored for deferred monomorphization.
    /// Maps base type name (e.g., "Option") -> list of impl defs.
    generic_impls: HashMap<Arc<str>, Vec<ast::ImplDef>>,
    /// The `use` items of each module, by module path (see `use_globs.rs`).
    module_uses: HashMap<String, use_globs::ModuleUses>,
    /// How many generic types are being instantiated inside one another
    /// right now (see `monomorphize_impl_methods`).
    pub(crate) mono_depth: usize,
    /// Methods of generic instances whose bodies wait for their first
    /// call, by C name (see `generic_methods.rs`).
    pending_generic_methods: HashMap<Arc<str>, generic_methods::PendingMethod>,
    /// The signature of every scheduled method of a generic instance.
    generic_method_sigs: HashMap<Arc<str>, MirFnSig>,
    /// The generic types whose method bodies are being lowered inside one
    /// another right now, innermost last.
    generic_lowering_stack: Vec<Arc<str>>,
    /// Mangled instance name -> the generic type and its arguments, for
    /// every instance named in a type (it may not be created yet).
    generic_shapes: std::cell::RefCell<HashMap<Arc<str>, (Arc<str>, generic_methods::Subst)>>,
    /// Visibility of the current item being lowered (set by lower_function_with_vis).
    current_item_vis: Option<bool>,
    /// The current impl block's type name (for resolving `Self` in MIR lowering).
    current_impl_type: Option<Arc<str>>,
    /// Module prefix stack for inline `pub mod` blocks.
    /// When inside `pub mod foo { pub mod bar { ... } }`, this contains ["foo", "bar"].
    /// Item names are prefixed with "foo_bar_" for name mangling.
    module_prefix: Vec<Arc<str>>,
    /// Maps module short names to their mangling prefix.
    /// For `pub module std::math`, maps "math" → "std" so that
    /// `math::add()` resolves to `std_add` (not `math_add`).
    module_aliases: HashMap<Arc<str>, Arc<str>>,
    /// Maps bare type names to their full module-prefixed names.
    /// E.g., "Operator" → "tonemap_Operator" when Operator is defined
    /// inside `mod tonemap`. Used for cross-module type references.
    type_module_map: HashMap<Arc<str>, Arc<str>>,
    /// Set of tuple type names already registered as MIR type defs.
    tuple_type_defs: HashSet<Arc<str>>,
    /// Expected return type for the current expression being lowered.
    /// Set from let binding type annotations before lowering init expressions.
    /// Used by resolve_call_return_type to override the i32 fallback.
    pub(crate) expected_type: Option<MirType>,
    /// Tracks the inner type T for locals holding runtime Option<T> values.
    /// Populated from let-binding type annotations (`let x: Option<HashMap<K,V>> = ...`)
    /// and from Some(value) construction. Used by lower_runtime_option_match
    /// to bind pattern variables with the correct type instead of i32.
    pub(crate) option_inner_types: HashMap<LocalId, MirType>,
    /// Tracks the Ok payload type T for locals holding runtime Result<T, E> values.
    /// Populated from let-binding type annotations (`let r: Result<i32, String> = ...`).
    /// Used by lower_runtime_result_match to read the Ok union slot with the
    /// correct type instead of defaulting to i32 (which would silently mis-read
    /// f64/pointer Ok payloads).
    pub(crate) result_ok_types: HashMap<LocalId, MirType>,
    /// Tracks the Err payload type E for locals holding runtime Result<T, E>.
    /// Populated from let-binding annotations. Used by lower_runtime_result_match
    /// to read the Err union slot with the correct type. Defaults to BuildString
    /// (the common String-error case) when absent.
    pub(crate) result_err_types: HashMap<LocalId, MirType>,
    /// Maps a function name to the Ok payload type of its `Result<Ok, Err>`
    /// return type, captured during the collection pass. Lets a `match call() {
    /// Ok(x) => ... }` on a direct call recover the Ok type even with no
    /// intervening let-binding annotation. Keyed by the declared (unmangled)
    /// function name.
    pub(crate) fn_result_ok_types: HashMap<Arc<str>, MirType>,
    /// Maps a function name to the Err payload type E of its `Result<Ok, Err>`
    /// return, captured during the collection pass. Lets a direct-call match
    /// bind the Err arm with the right type. Keyed by the declared name.
    pub(crate) fn_result_err_types: HashMap<Arc<str>, MirType>,
    /// Maps a function name to the inner payload type T of its `Option<T>`
    /// return type, captured during the collection pass. Lets a `match call() {
    /// Some(x) => ... }` on a direct call read the correct union slot even with
    /// no intervening let annotation (symmetric to fn_result_ok_types). Keyed by
    /// the declared (unmangled) function name.
    pub(crate) fn_option_inner_types: HashMap<Arc<str>, MirType>,
    /// Functions whose declared return type is `char` or `Vec<char>`, so a `let`
    /// bound to a direct call keeps printing characters.
    /// Type parameter -> concrete type while lowering a monomorphized body.
    pub(crate) type_param_subst: HashMap<Arc<str>, MirType>,
    pub(crate) fn_returns_char: std::collections::HashSet<Arc<str>>,
    pub(crate) fn_returns_char_vec: std::collections::HashSet<Arc<str>>,
    /// Const name -> evaluated literal value, collected in a pre-pass so
    /// that const identifiers used as array lengths (`[T; MAX_DIMS]`) resolve.
    pub(crate) const_values: HashMap<Arc<str>, MirConst>,
    /// Active const-generic parameter values during monomorphization (e.g. `N -> 4usize`).
    pub(crate) const_param_values: HashMap<Arc<str>, MirConst>,
    /// MIR-level names (as they appear in `MirType::Struct`, i.e. already
    /// module-prefixed for items inside inline `mod` blocks) of every
    /// non-generic `#[linear]` struct/enum, populated during the collection
    /// pass (`collect_struct`/`collect_enum`). Passed to each function's
    /// `MirBuilder` so every local-creation site tags `"linear"` locals
    /// uniformly. Generic/monomorphized linear ADTs are intentionally out of
    /// scope here (deferred to the 2b checker, which sees monomorphized MIR).
    pub(crate) linear_type_names: HashSet<Arc<str>>,
    /// Structs marked `#[repr(C)]`, which `extern "C"` exports may use.
    pub(crate) repr_c_structs: HashSet<Arc<str>>,
    /// Multiple-dispatch registry (codegen mirror of the checker's
    /// `multi_methods`): resolved function name -> a candidate signature per
    /// definition sharing that name, in declaration order. GENERIC definitions
    /// are recorded here too (with generic parameter positions marked as
    /// `ParamSlot::Generic`) so a name that mixes generic and concrete defs is
    /// counted as overloaded and resolved through the SAME `resolve_overload` the
    /// checker uses; this is what keeps the checker and codegen in agreement on
    /// the winner. A name with a single entry keeps its PLAIN C name (backward
    /// compat + extern "C"/FFI untouched); a name with 2+ entries dispatches by
    /// the argument-type tuple (concrete winners are emitted under a mangled
    /// `name_<param-tuple>`, a generic winner is monomorphized).
    pub(crate) multi_fns: HashMap<Arc<str>, Vec<MultiFnSig>>,
    /// Refusals of the body pass, one per top-level function or method,
    /// in source order (see `rejections.rs`).
    pub(crate) rejections: Vec<crate::codegen::CodegenError>,
    /// Type name -> C function name for `impl Display for Type` (`Type_display_fmt`).
    pub(crate) display_impls: HashMap<Arc<str>, Arc<str>>,
    /// Type name -> C function name for `impl Debug for Type` (`Type_debug_fmt`).
    pub(crate) debug_impls: HashMap<Arc<str>, Arc<str>>,
}

// =============================================================================
// Iterator chain desugaring types
// =============================================================================

/// An intermediate transform operation in an iterator chain.
pub(crate) enum IterStep<'a> {
    /// `.map(|params| body)` - transform each element.
    Map { closure: &'a ast::Expr },
    /// `.filter(|x| pred)` - keep only elements for which the predicate holds.
    Filter { closure: &'a ast::Expr },
    /// `.enumerate()` - prepend an index to each element.
    Enumerate,
    /// `.cloned()` - identity (no-op for Copy types).
    Cloned,
    /// `.rev()` - iterate the source in reverse order.
    Rev,
    /// `.take(n)` - yield only the first `n` elements (by source position).
    Take { count: &'a ast::Expr },
    /// `.take_while(|x| pred)` - stop yielding once the predicate returns false.
    TakeWhile { closure: &'a ast::Expr },
    /// `.skip(n)` - skip the first `n` elements (by source position).
    Skip { count: &'a ast::Expr },
    /// `.step_by(n)` - yield every `n`-th element starting from the first.
    StepBy { step: &'a ast::Expr },
    /// `.flat_map(|x| inner_iter)` - flatten an inner iterator per element.
    FlatMap { closure: &'a ast::Expr },
    /// `.filter_map(|x| opt_expr)` - keep `Some(v)` values and drop `None`.
    FilterMap { closure: &'a ast::Expr },
    /// `.zip(other)` - lockstep iteration with a second iterator source.
    Zip { other: &'a ast::Expr },
    /// `.chain(other)` - concatenate elements from a second iterator source.
    Chain { other: &'a ast::Expr },
    /// `.group_by(|x| key)` - group consecutive elements with equal keys into `(K, Vec<T>)`.
    GroupBy { closure: &'a ast::Expr },
    /// `.chunks(n)` - split elements into consecutive `Vec<T>` chunks of up to `n`.
    Chunks { size: &'a ast::Expr },
    /// `.windows(n)` - sliding `Vec<T>` windows of length `n`.
    Windows { size: &'a ast::Expr },
    /// `.dedup()` - remove consecutive duplicate elements.
    Dedup,
    /// `.unique()` - keep first occurrence of each distinct element.
    Unique,
    /// `.interleave(other)` - alternate elements from `self` and `other`.
    Interleave { other: &'a ast::Expr },
    /// `.merge(other)` - merge two sorted sequences into ascending order.
    Merge { other: &'a ast::Expr },
    /// `.intersperse(sep)` - insert `sep` between consecutive elements.
    Intersperse { sep: &'a ast::Expr },
    /// `.cartesian_product(other)` - yield all `(a, b)` pairs.
    CartesianProduct { other: &'a ast::Expr },
    /// `.running_fold(init, |acc, x| body)` - yield running accumulator values.
    RunningFold {
        init: &'a ast::Expr,
        closure: &'a ast::Expr,
    },
}

/// Terminal operation of an iterator chain.
pub(crate) enum IterTerminal<'a> {
    /// `.collect()` - gather results into a new Vec.
    Collect,
    /// `.fold(init, |acc, x| body)` - accumulate a single value.
    Fold {
        init: &'a ast::Expr,
        closure: &'a ast::Expr,
    }, // fields accessible via match pattern
    /// `.sum()` - add all elements, starting from a zero accumulator.
    Sum,
    /// `.count()` - count elements, starting from zero.
    Count,
    /// `.product()` - multiply all elements, starting from one.
    Product,
    /// `.any(|x| pred)` - true if the predicate holds for any element.
    Any { closure: &'a ast::Expr },
    /// `.all(|x| pred)` - true if the predicate holds for every element.
    All { closure: &'a ast::Expr },
    /// `.max()` - largest element as `Option<T>`.
    Max,
    /// `.min()` - smallest element as `Option<T>`.
    Min,
    /// `.last()` - last yielded element as `Option<T>`.
    Last,
    /// `.nth(n)` - nth yielded element as `Option<T>`.
    Nth { index: &'a ast::Expr },
    /// `.position(|x| pred)` - index of first matching element as `Option<usize>`.
    Position { closure: &'a ast::Expr },
    /// `.find(|x| pred)` - first matching element as `Option<T>`.
    Find { closure: &'a ast::Expr },
    /// `.for_each(|x| body)` - execute a closure on each element, returning `()`.
    ForEach { closure: &'a ast::Expr },
    /// `.reduce(f)` - fold without initial value, returning `Option<T>`.
    Reduce { closure: &'a ast::Expr },
    /// `.min_by(|a, b| ord)` - smallest element by comparator, returning `Option<T>`.
    MinBy { closure: &'a ast::Expr },
    /// `.max_by(|a, b| ord)` - largest element by comparator, returning `Option<T>`.
    MaxBy { closure: &'a ast::Expr },
    /// `.max_by_key(|x| k)` - element with maximum key, returning `Option<T>`.
    MaxByKey { closure: &'a ast::Expr },
}

/// The deepest a generic type may be instantiated inside its own methods.
/// Real nesting (`Option<Vec<Pair<T>>>` built in a method of `Pair`) is a
/// few levels; a chain that reaches this does not end.
pub(crate) const MAX_GENERIC_NESTING: usize = 24;

/// Where the elements of a lowered iterator chain come from.
pub(crate) enum ChainSource {
    /// A vector in `local`, read with the runtime accessor `get_fn`.
    Vec { local: LocalId, get_fn: String },
    /// A slice or fixed array in `local`, read with `IndexAccess`.
    Indexed { local: LocalId },
    /// A range: element `i` is `first + i` (`first` held as an `i64`).
    Range { first: LocalId },
    /// Raw bytes of a BuildString in `local`, read via `build_string_byte_at`.
    StringBytes { local: LocalId },
}

/// A fully parsed iterator chain: `source.iter().<steps>.<terminal>`, or
/// `(a..b).<steps>.<terminal>` over a range.
pub(crate) struct IterChain<'a> {
    /// The source expression (the thing `.iter()` is called on).
    pub(crate) source: &'a ast::Expr,
    /// Ordered list of intermediate transforms.
    pub(crate) steps: Vec<IterStep<'a>>,
    /// The terminal operation.
    pub(crate) terminal: IterTerminal<'a>,
}

impl<'ctx> MirLowerer<'ctx> {
    /// Create a new lowerer.
    pub fn new(ctx: &'ctx TypeContext) -> Self {
        Self {
            ctx,
            module: MirModuleBuilder::new("main"),
            var_map: HashMap::new(),
            loop_stack: Vec::new(),
            loop_drop_depths: Vec::new(),
            loop_break_values: HashMap::new(),
            char_locals: std::collections::HashSet::new(),
            ref_locals: std::collections::HashSet::new(),
            char_vec_locals: std::collections::HashSet::new(),
            shadow_fns: std::collections::HashSet::new(),
            pending_enumerate: None,
            enumerate_bound: false,
            char_globals: std::collections::HashSet::new(),
            str_ref_globals: std::collections::HashSet::new(),
            str_ref_locals: std::collections::HashSet::new(),
            type_aliases: HashMap::new(),
            pending_untyped_vecs: HashMap::new(),
            untyped_vec_new_binding: false,
            untyped_vec_new_dest: None,
            vec_store_counter: 0,
            observed_pending_vecs: std::collections::HashSet::new(),
            in_macro_fragment: false,
            current_fn: None,
            source: None,
            closure_count: 0,
            impl_methods: HashMap::new(),
            derived_clone_fns: HashSet::new(),
            generic_functions: HashMap::new(),
            generic_impl_owner: HashMap::new(),
            generic_enums: HashMap::new(),
            generic_structs: HashMap::new(),
            defined_type_names: HashSet::new(),
            monomorphized: HashSet::new(),
            trait_methods: HashMap::new(),
            trait_impls: HashMap::new(),
            effect_defs: HashMap::new(),
            effect_op_rets: HashMap::new(),
            closure_captures: HashMap::new(),
            local_closure_name: HashMap::new(),
            pending_closure_params: Vec::new(),
            closure_param_hint: None,
            parse_target_hint: None,
            drop_fns: HashMap::new(),
            drop_scopes: Vec::new(),
            by_value_self: HashSet::new(),
            impl_return_fns: HashMap::new(),
            impl_return_done: HashSet::new(),
            fn_closure_env: HashMap::new(),
            closure_env_fields: HashMap::new(),
            local_env_closure: HashMap::new(),
            fn_ast_sigs: HashMap::new(),
            c_abi_fns: HashSet::new(),
            generic_impls: HashMap::new(),
            module_uses: HashMap::new(),
            mono_depth: 0,
            pending_generic_methods: HashMap::new(),
            generic_method_sigs: HashMap::new(),
            generic_lowering_stack: Vec::new(),
            generic_shapes: std::cell::RefCell::new(HashMap::new()),
            current_item_vis: None,
            current_impl_type: None,
            module_prefix: Vec::new(),
            module_aliases: HashMap::new(),
            type_module_map: HashMap::new(),
            tuple_type_defs: HashSet::new(),
            expected_type: None,
            option_inner_types: HashMap::new(),
            result_ok_types: HashMap::new(),
            result_err_types: HashMap::new(),
            fn_result_ok_types: HashMap::new(),
            fn_result_err_types: HashMap::new(),
            fn_option_inner_types: HashMap::new(),
            type_param_subst: HashMap::new(),
            fn_returns_char: std::collections::HashSet::new(),
            fn_returns_char_vec: std::collections::HashSet::new(),
            const_values: HashMap::new(),
            const_param_values: HashMap::new(),
            linear_type_names: HashSet::new(),
            repr_c_structs: HashSet::new(),
            multi_fns: HashMap::new(),
            rejections: Vec::new(),
            display_impls: HashMap::new(),
            debug_impls: HashMap::new(),
        }
    }

    /// Create a new lowerer with source code for macro expansion.
    pub fn with_source(ctx: &'ctx TypeContext, source: Arc<str>) -> Self {
        Self {
            ctx,
            module: MirModuleBuilder::new("main"),
            var_map: HashMap::new(),
            loop_stack: Vec::new(),
            loop_drop_depths: Vec::new(),
            loop_break_values: HashMap::new(),
            char_locals: std::collections::HashSet::new(),
            ref_locals: std::collections::HashSet::new(),
            char_vec_locals: std::collections::HashSet::new(),
            shadow_fns: std::collections::HashSet::new(),
            pending_enumerate: None,
            enumerate_bound: false,
            char_globals: std::collections::HashSet::new(),
            str_ref_globals: std::collections::HashSet::new(),
            str_ref_locals: std::collections::HashSet::new(),
            type_aliases: HashMap::new(),
            pending_untyped_vecs: HashMap::new(),
            untyped_vec_new_binding: false,
            untyped_vec_new_dest: None,
            vec_store_counter: 0,
            observed_pending_vecs: std::collections::HashSet::new(),
            in_macro_fragment: false,
            current_fn: None,
            source: Some(source),
            closure_count: 0,
            impl_methods: HashMap::new(),
            derived_clone_fns: HashSet::new(),
            generic_functions: HashMap::new(),
            generic_impl_owner: HashMap::new(),
            generic_enums: HashMap::new(),
            generic_structs: HashMap::new(),
            defined_type_names: HashSet::new(),
            monomorphized: HashSet::new(),
            trait_methods: HashMap::new(),
            trait_impls: HashMap::new(),
            effect_defs: HashMap::new(),
            effect_op_rets: HashMap::new(),
            closure_captures: HashMap::new(),
            local_closure_name: HashMap::new(),
            pending_closure_params: Vec::new(),
            closure_param_hint: None,
            parse_target_hint: None,
            drop_fns: HashMap::new(),
            drop_scopes: Vec::new(),
            by_value_self: HashSet::new(),
            impl_return_fns: HashMap::new(),
            impl_return_done: HashSet::new(),
            fn_closure_env: HashMap::new(),
            closure_env_fields: HashMap::new(),
            local_env_closure: HashMap::new(),
            fn_ast_sigs: HashMap::new(),
            c_abi_fns: HashSet::new(),
            generic_impls: HashMap::new(),
            module_uses: HashMap::new(),
            mono_depth: 0,
            pending_generic_methods: HashMap::new(),
            generic_method_sigs: HashMap::new(),
            generic_lowering_stack: Vec::new(),
            generic_shapes: std::cell::RefCell::new(HashMap::new()),
            current_item_vis: None,
            current_impl_type: None,
            module_prefix: Vec::new(),
            module_aliases: HashMap::new(),
            type_module_map: HashMap::new(),
            tuple_type_defs: HashSet::new(),
            expected_type: None,
            option_inner_types: HashMap::new(),
            result_ok_types: HashMap::new(),
            result_err_types: HashMap::new(),
            fn_result_ok_types: HashMap::new(),
            fn_result_err_types: HashMap::new(),
            fn_option_inner_types: HashMap::new(),
            type_param_subst: HashMap::new(),
            fn_returns_char: std::collections::HashSet::new(),
            fn_returns_char_vec: std::collections::HashSet::new(),
            const_values: HashMap::new(),
            const_param_values: HashMap::new(),
            linear_type_names: HashSet::new(),
            repr_c_structs: HashSet::new(),
            multi_fns: HashMap::new(),
            rejections: Vec::new(),
            display_impls: HashMap::new(),
            debug_impls: HashMap::new(),
        }
    }

    /// Build a prefixed name for items inside inline modules.
    /// E.g., inside `mod foo { mod bar { fn baz() } }` the prefix
    /// stack is ["foo", "bar"], so `baz` becomes `foo_bar_baz`.
    fn prefixed_name(&self, name: &Arc<str>) -> Arc<str> {
        if self.module_prefix.is_empty() {
            name.clone()
        } else {
            let mut s = String::new();
            for seg in &self.module_prefix {
                s.push_str(seg);
                s.push('_');
            }
            s.push_str(name);
            Arc::from(s)
        }
    }

    /// Resolve a bare function name inside an inline module by trying the
    /// module-prefixed name first (local definition), then falling back to
    /// the unprefixed name (parent scope via `use super::*`).
    ///
    /// For example, inside `pub mod convert`, a call to `xyz_to_lab` will
    /// first check for `convert_xyz_to_lab` in the MIR module, and only
    /// fall back to `xyz_to_lab` if the prefixed version doesn't exist.
    fn resolve_fn_name(&self, bare_name: &str) -> Arc<str> {
        if !self.module_prefix.is_empty() {
            let prefixed = self.prefixed_name(&Arc::from(bare_name));
            if self.module.find_function(prefixed.as_ref()).is_some()
                || self.generic_functions.contains_key(prefixed.as_ref())
            {
                return prefixed;
            }
        }
        if let Some(found) = self.use_resolved(bare_name) {
            return found;
        }
        if self.shadow_fns.contains(bare_name) {
            return Self::user_fn_c_name(bare_name);
        }
        Arc::from(bare_name)
    }

    /// Register built-in vector math struct types so that field access
    /// (e.g. `v.x`, `v.y`, `v.z`) resolves correctly through
    /// `lookup_struct_field_type`.
    /// Lazily register `BuildRange { start: usize, end: usize }` the first time
    /// a module actually constructs a first-class range value, so modules that do
    /// not use `Range` keep identical C output.
    pub(crate) fn ensure_build_range_type(&mut self) {
        if self.module.find_type("BuildRange").is_none() {
            self.module.create_struct(
                Arc::from("BuildRange"),
                vec![
                    (Some(Arc::from("start")), MirType::usize()),
                    (Some(Arc::from("end")), MirType::usize()),
                ],
            );
        }
    }

    fn register_vector_types(&mut self) {
        let f64_ty = MirType::f64();

        // build_vec2 { x: f64, y: f64 }
        self.module.create_struct(
            Arc::from("build_vec2"),
            vec![
                (Some(Arc::from("x")), f64_ty.clone()),
                (Some(Arc::from("y")), f64_ty.clone()),
            ],
        );

        // build_vec3 { x: f64, y: f64, z: f64 }
        self.module.create_struct(
            Arc::from("build_vec3"),
            vec![
                (Some(Arc::from("x")), f64_ty.clone()),
                (Some(Arc::from("y")), f64_ty.clone()),
                (Some(Arc::from("z")), f64_ty.clone()),
            ],
        );

        // build_vec4 { x: f64, y: f64, z: f64, w: f64 }
        self.module.create_struct(
            Arc::from("build_vec4"),
            vec![
                (Some(Arc::from("x")), f64_ty.clone()),
                (Some(Arc::from("y")), f64_ty.clone()),
                (Some(Arc::from("z")), f64_ty.clone()),
                (Some(Arc::from("w")), f64_ty.clone()),
            ],
        );
    }

    /// Lower a module.
    /// True when a top-level user function of this name would collide with a
    /// name the lowerer or the C output already uses: a C library function, a
    /// runtime helper or a print builtin. Such a function is lowered under
    /// `user_fn_c_name`, so `fn log(...)`, `fn read(...)` or `fn printf(...)`
    /// in a program is the program's own function at every call.
    /// `min`, `max`, `abs` and the names in the C backend's stdlib-collision
    /// list are escaped there and are not repeated here.
    pub(crate) fn shadows_runtime_name(name: &str) -> bool {
        if name.starts_with("build_") || name.starts_with("__") {
            return true;
        }
        matches!(
            name,
            "print"
                | "println"
                | "eprint"
                | "eprintln"
                | "assert"
                | "printf"
                | "fprintf"
                | "sprintf"
                | "snprintf"
                | "vprintf"
                | "vfprintf"
                | "vsprintf"
                | "vsnprintf"
                | "scanf"
                | "fscanf"
                | "sscanf"
                | "puts"
                | "fputs"
                | "gets"
                | "fgets"
                | "putc"
                | "fputc"
                | "putchar"
                | "getc"
                | "fgetc"
                | "getchar"
                | "ungetc"
                | "perror"
                | "fopen"
                | "freopen"
                | "fclose"
                | "fflush"
                | "fread"
                | "fwrite"
                | "fseek"
                | "ftell"
                | "rewind"
                | "fgetpos"
                | "fsetpos"
                | "feof"
                | "ferror"
                | "clearerr"
                | "tmpfile"
                | "tmpnam"
                | "setbuf"
                | "setvbuf"
                | "malloc"
                | "calloc"
                | "realloc"
                | "free"
                | "exit"
                | "_Exit"
                | "quick_exit"
                | "at_quick_exit"
                | "strtoul"
                | "strtoll"
                | "strtoull"
                | "strtof"
                | "strtold"
                | "atoll"
                | "mblen"
                | "mbtowc"
                | "wctomb"
                | "mbstowcs"
                | "wcstombs"
                | "memcpy"
                | "memmove"
                | "memset"
                | "memcmp"
                | "memchr"
                | "strlen"
                | "strcpy"
                | "strncpy"
                | "strcat"
                | "strncat"
                | "strcmp"
                | "strncmp"
                | "strcoll"
                | "strxfrm"
                | "strchr"
                | "strrchr"
                | "strstr"
                | "strspn"
                | "strcspn"
                | "strpbrk"
                | "strtok"
                | "strerror"
                | "strdup"
                | "strndup"
                | "sqrt"
                | "cbrt"
                | "sin"
                | "cos"
                | "tan"
                | "asin"
                | "acos"
                | "atan"
                | "atan2"
                | "sinh"
                | "cosh"
                | "tanh"
                | "asinh"
                | "acosh"
                | "atanh"
                | "exp"
                | "exp2"
                | "expm1"
                | "log"
                | "log2"
                | "log10"
                | "log1p"
                | "pow"
                | "fabs"
                | "floor"
                | "ceil"
                | "round"
                | "trunc"
                | "rint"
                | "nearbyint"
                | "lround"
                | "llround"
                | "lrint"
                | "llrint"
                | "fmod"
                | "remainder"
                | "remquo"
                | "fmax"
                | "fmin"
                | "fdim"
                | "fma"
                | "hypot"
                | "copysign"
                | "nan"
                | "nextafter"
                | "nexttoward"
                | "frexp"
                | "ldexp"
                | "modf"
                | "scalbn"
                | "scalbln"
                | "ilogb"
                | "logb"
                | "erf"
                | "erfc"
                | "tgamma"
                | "lgamma"
                | "j0"
                | "j1"
                | "jn"
                | "y0"
                | "y1"
                | "yn"
                | "gamma"
                | "signgam"
                | "sqrtf"
                | "sinf"
                | "cosf"
                | "tanf"
                | "powf"
                | "expf"
                | "logf"
                | "fabsf"
                | "floorf"
                | "ceilf"
                | "roundf"
                | "fmodf"
                | "time"
                | "clock"
                | "difftime"
                | "mktime"
                | "strftime"
                | "gmtime"
                | "localtime"
                | "asctime"
                | "ctime"
                | "timespec_get"
                | "isalnum"
                | "isalpha"
                | "isblank"
                | "iscntrl"
                | "isdigit"
                | "isgraph"
                | "islower"
                | "isprint"
                | "ispunct"
                | "isspace"
                | "isupper"
                | "isxdigit"
                | "signal"
                | "raise"
                | "setjmp"
                | "longjmp"
                | "errno"
                | "read"
                | "write"
                | "open"
                | "close"
                | "creat"
                | "lseek"
                | "pipe"
                | "dup"
                | "dup2"
                | "fork"
                | "execv"
                | "execve"
                | "execvp"
                | "wait"
                | "waitpid"
                | "kill"
                | "sleep"
                | "usleep"
                | "alarm"
                | "pause"
                | "access"
                | "chdir"
                | "getcwd"
                | "rmdir"
                | "mkdir"
                | "unlink"
                | "link"
                | "symlink"
                | "readlink"
                | "stat"
                | "fstat"
                | "lstat"
                | "chmod"
                | "chown"
                | "truncate"
                | "ftruncate"
                | "isatty"
                | "getpid"
                | "getppid"
                | "getuid"
                | "geteuid"
                | "getgid"
                | "socket"
                | "bind"
                | "listen"
                | "accept"
                | "connect"
                | "send"
                | "recv"
                | "sendto"
                | "recvfrom"
                | "shutdown"
                | "select"
                | "poll"
                | "ioctl"
                | "fcntl"
                | "index"
                | "rindex"
                | "bcopy"
                | "bzero"
                | "bcmp"
                | "ffs"
                | "random"
                | "srandom"
                | "drand48"
                | "lrand48"
                | "srand48"
                | "basename"
                | "dirname"
                | "mmap"
                | "munmap"
                | "mprotect"
                | "dlopen"
                | "dlsym"
                | "dlclose"
                | "environ"
                | "optarg"
                | "optind"
                | "getopt"
                | "stdin"
                | "stdout"
                | "stderr"
        )
    }

    /// The name a shadowing user function is lowered under.
    pub(crate) fn user_fn_c_name(name: &str) -> Arc<str> {
        Arc::from(format!("bld_u_{name}"))
    }

    /// Give every `impl Trait for T` the trait's methods that have a body and
    /// that the impl does not write itself. After this an inherited method is
    /// an ordinary method of `T`: `T_method` exists, and `Self` in its body is
    /// `T`. Only traits declared at the top level of the file are followed.
    fn add_trait_default_methods(items: Vec<ast::Item>) -> Vec<ast::Item> {
        let mut defaults: HashMap<Arc<str>, Vec<ast::FnDef>> = HashMap::new();
        for item in &items {
            if let ItemKind::Trait(t) = &item.kind {
                let with_body: Vec<ast::FnDef> = t
                    .items
                    .iter()
                    .filter_map(|ti| match &ti.kind {
                        ast::TraitItemKind::Function(f) if f.body.is_some() => Some((**f).clone()),
                        _ => None,
                    })
                    .collect();
                if !with_body.is_empty() {
                    defaults.insert(t.name.name.clone(), with_body);
                }
            }
        }
        if defaults.is_empty() {
            return items;
        }
        items
            .into_iter()
            .map(|mut item| {
                let ItemKind::Impl(impl_def) = &mut item.kind else {
                    return item;
                };
                let Some(inherited) = impl_def
                    .trait_ref
                    .as_ref()
                    .and_then(|tr| tr.path.last_ident())
                    .and_then(|name| defaults.get(&name.name))
                else {
                    return item;
                };
                for f in inherited {
                    let written = impl_def.items.iter().any(|ii| {
                        matches!(&ii.kind, ast::ImplItemKind::Function(g)
                            if g.name.name == f.name.name)
                    });
                    if !written {
                        impl_def.items.push(ast::ImplItem {
                            vis: ast::Visibility::Private,
                            attrs: Vec::new(),
                            is_default: false,
                            kind: ast::ImplItemKind::Function(Box::new(f.clone())),
                            span: f.name.span,
                            id: ast::NodeId::DUMMY,
                        });
                    }
                }
                item
            })
            .collect()
    }

    /// Top-level functions with a body whose names collide (see
    /// `shadows_runtime_name`), renamed for lowering. Declarations without a
    /// body and `extern` functions keep their names: those name C symbols.
    fn rename_shadowing_fns(&mut self, items: &[ast::Item]) -> Vec<ast::Item> {
        items
            .iter()
            .map(|item| {
                let ItemKind::Function(f) = &item.kind else {
                    return item.clone();
                };
                let name = f.name.name.as_ref();
                if f.body.is_none() || f.sig.abi.is_some() || !Self::shadows_runtime_name(name) {
                    return item.clone();
                }
                self.shadow_fns.insert(f.name.name.clone());
                let mut f2 = f.as_ref().clone();
                f2.name = ast::Ident {
                    name: Self::user_fn_c_name(name),
                    span: f.name.span,
                };
                let mut item2 = item.clone();
                item2.kind = ItemKind::Function(Box::new(f2));
                item2
            })
            .collect()
    }

    pub fn lower_module(self, module: &ast::Module) -> CodegenResult<MirModule> {
        self.lower_module_all(module)
            .map_err(|mut all| all.remove(0))
    }

    /// Lower a module. On failure the list holds every refusal found: one
    /// for each top-level function or method the backend cannot compile,
    /// in source order, or the single error that stopped an earlier pass.
    /// The list is never empty.
    pub fn lower_module_all(
        mut self,
        module: &ast::Module,
    ) -> Result<MirModule, Vec<crate::codegen::CodegenError>> {
        match self.lower_module_passes(module) {
            Ok(()) if self.rejections.is_empty() => {
                let mut repr_c: Vec<Arc<str>> = self.repr_c_structs.iter().cloned().collect();
                repr_c.sort();
                self.module.module_mut().repr_c = repr_c;
                Ok(self.module.build())
            }
            Ok(()) => Err(self.rejections),
            Err(err) => {
                self.keep_rejection(err);
                Err(self.rejections)
            }
        }
    }

    /// The passes of `lower_module_all`. A refused function body is kept in
    /// `self.rejections` and the pass goes on; any other failure returns.
    fn lower_module_passes(&mut self, module: &ast::Module) -> CodegenResult<()> {
        // Register built-in vector math types before user code
        self.register_vector_types();

        // A user function named like a C library or runtime function is
        // lowered under its own name space.
        let items = self.rename_shadowing_fns(&module.items);
        let items = Self::add_trait_default_methods(items);
        for item in &items {
            if let ItemKind::Function(f) = &item.kind {
                if f.sig.abi.is_some() {
                    self.c_abi_fns.insert(f.name.name.clone());
                }
                if !self.fn_has_type_generics(f) {
                    let params = f.sig.params.iter().map(|p| (*p.ty).clone()).collect();
                    let ret = f.sig.return_ty.as_ref().map(|t| (**t).clone());
                    self.fn_ast_sigs.insert(f.name.name.clone(), (params, ret));
                    if f.sig.return_ty.as_ref().is_some_and(|t| {
                        matches!(
                            t.kind,
                            ast::TypeKind::ImplTrait { .. } | ast::TypeKind::FnTrait { .. }
                        )
                    }) {
                        self.impl_return_fns
                            .insert(f.name.name.clone(), (**f).clone());
                    }
                }
            }
        }
        for item in &items {
            if let ItemKind::TypeAlias(alias) = &item.kind {
                if let Some(ty) = alias.ty.as_ref() {
                    self.type_aliases
                        .insert(alias.name.name.clone(), (**ty).clone());
                }
            }
        }

        // Pre-pass: evaluate consts so const identifiers used as array
        // lengths (e.g. `[T; MAX_DIMS]`) resolve during type lowering below.
        for item in &items {
            self.collect_const_values(item);
        }

        // Pre-pass: build the multiple-dispatch registry so the collection and
        // lowering passes both know which names are overloaded (and mangle
        // their definitions) while leaving single-def names on their plain name.
        for item in &items {
            self.collect_multi_fn_signatures(item);
            self.collect_repr_c(item);
        }

        // Pre-pass: know every generic struct and enum before any signature
        // is lowered, so `fn make() -> Buffer<f64>` declared above a merged
        // `Buffer<T>` names the instance `Buffer_f64`, not a plain `Buffer`.
        for item in &items {
            let has_type_params = |g: &ast::Generics| {
                g.params
                    .iter()
                    .any(|p| matches!(p.kind, ast::GenericParamKind::Type { .. }))
            };
            match &item.kind {
                ItemKind::Struct(s) => {
                    self.defined_type_names.insert(s.name.name.clone());
                    if has_type_params(&s.generics) {
                        self.generic_structs
                            .insert(s.name.name.clone(), (**s).clone());
                    }
                }
                ItemKind::Enum(e) => {
                    self.defined_type_names.insert(e.name.name.clone());
                    if has_type_params(&e.generics) {
                        self.generic_enums
                            .insert(e.name.name.clone(), (**e).clone());
                    }
                }
                _ => {}
            }
        }

        // First pass: collect type definitions and function signatures
        for item in &items {
            self.collect_item(item)?;
        }

        // Register every `const` and `static` before any body is lowered, so a
        // body that names a global declared later in the source still sees its
        // declared type (a later `const BASE: u64` was typed `i32`, G13).
        for item in &items {
            self.collect_globals(item)?;
        }

        // Second pass: lower function bodies
        for item in &items {
            self.lower_top_level_item(item)?;
        }

        // Generate vtables for all (Trait, Type) pairs after concrete impl
        // bodies have been lowered so generic/un-lowered methods are skipped.
        self.generate_vtables();
        Ok(())
    }

    // =========================================================================
    // COLLECTION PASS
    // =========================================================================

    /// Evaluate top-level and inline-module const definitions into
    /// const_values so they can resolve as array lengths during lowering.
    fn collect_const_values(&mut self, item: &ast::Item) {
        match &item.kind {
            ItemKind::Const(c) => {
                if let Some(v) = c.value.as_ref().and_then(|e| self.try_const_eval(e)) {
                    self.const_values.insert(c.name.name.clone(), v);
                }
            }
            ItemKind::Mod(m) => {
                if let Some(content) = &m.content {
                    for it in &content.items {
                        self.collect_const_values(it);
                    }
                }
            }
            _ => {}
        }
    }

    fn collect_item(&mut self, item: &ast::Item) -> CodegenResult<()> {
        match &item.kind {
            ItemKind::Struct(s) => {
                self.collect_struct(s, Self::has_attribute(&item.attrs, "linear"))?;
                // Check for #[derive(...)] attributes and auto-generate impls
                self.process_derive_attrs(&item.attrs, &s.name, s);
                Ok(())
            }
            ItemKind::Enum(e) => self.collect_enum(e, Self::has_attribute(&item.attrs, "linear")),
            ItemKind::Function(f) => self.collect_function(f),
            ItemKind::Impl(impl_def) => self.collect_impl(impl_def),
            // Effect declarations: collect operation signatures so handler
            // lowering can look up parameter types.
            ItemKind::Trait(t) => self.collect_trait(t),
            ItemKind::Effect(e) => self.collect_effect(e),
            // Extern blocks: register foreign function declarations so that
            // calls can resolve return types and the C backend emits proper
            // forward declarations.
            ItemKind::ExternBlock(eb) => self.collect_extern_block(eb),
            // Inline module: push module name onto prefix stack and
            // recursively collect all contained items.
            ItemKind::Mod(m) => self.collect_inline_mod(m),
            // Use declarations: recorded, so a bare name brought in by a
            // glob or by name finds its module-prefixed function or global.
            ItemKind::Use(u) => {
                self.note_use(u);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Generate vtable definitions for all (Trait, Type) implementation pairs.
    fn generate_vtables(&mut self) {
        // Copy trait_methods to the MirModule for the C backend to access
        let trait_methods_clone = self.trait_methods.clone();
        for (trait_name, methods) in &trait_methods_clone {
            self.module
                .module_mut()
                .trait_methods
                .insert(trait_name.clone(), methods.clone());
        }

        // For each (Trait, Type) impl pair, create a vtable
        // Sorted: map order differs from one compiler run to the next, and the
        // emitted code must not.
        let mut impl_pairs: Vec<_> = self.trait_impls.keys().cloned().collect();
        impl_pairs.sort();
        for (trait_name, type_name) in impl_pairs {
            if let Some(trait_methods) = self.trait_methods.get(&trait_name) {
                let methods: Vec<_> = trait_methods
                    .iter()
                    .filter_map(|(method_name, sig)| {
                        let mangled = self
                            .impl_methods
                            .get(&(type_name.clone(), method_name.clone()))
                            .cloned()
                            .unwrap_or_else(|| Arc::from(format!("{}_{}", type_name, method_name)));
                        // Only emit vtable slots for concrete lowered bodies; generic or
                        // un-lowered trait methods cannot be invoked via `dyn Trait`.
                        let has_body =
                            self.module.module_mut().functions.iter().any(|f| {
                                f.name.as_ref() == mangled.as_ref() && !f.is_declaration()
                            });
                        has_body.then(|| (method_name.clone(), mangled, sig.clone()))
                    })
                    .collect();

                self.module.module_mut().vtables.push(MirVtable {
                    trait_name: trait_name.clone(),
                    type_name: type_name.clone(),
                    methods,
                });
            }
        }
    }

    fn collect_trait(&mut self, t: &ast::TraitDef) -> CodegenResult<()> {
        let trait_name: Arc<str> = t.name.name.clone();
        let mut methods = Vec::new();

        for item in &t.items {
            if let ast::TraitItemKind::Function(fndef) = &item.kind {
                // Generic trait methods are not object-safe and cannot appear in a
                // `dyn Trait` vtable (their type parameters are unbound in C).
                if !fndef.generics.params.is_empty() {
                    continue;
                }
                let params: Vec<MirType> = fndef
                    .sig
                    .params
                    .iter()
                    .map(|p| self.lower_type_from_ast(&p.ty))
                    .collect();
                let ret = fndef
                    .sig
                    .return_ty
                    .as_ref()
                    .map(|t| self.lower_type_from_ast(t))
                    .unwrap_or(MirType::Void);

                // A method that returns or takes `Self` by value is not object
                // safe: it cannot be called through `dyn Trait`, and C has no type
                // named `Self` for its vtable slot. Leave it out of the vtable;
                // static calls through `T: Trait` do not use the table.
                let mentions_self = |t: &MirType| {
                    fn walk(t: &MirType) -> bool {
                        match t {
                            MirType::Struct(n) => n.as_ref() == "Self",
                            MirType::Ptr(inner) => walk(inner),
                            _ => false,
                        }
                    }
                    walk(t)
                };
                if mentions_self(&ret) || params.iter().skip(1).any(mentions_self) {
                    continue;
                }

                // First param is self - replace with void* for vtable fn ptr
                let mut vtable_params = vec![MirType::Ptr(Box::new(MirType::Void))];
                vtable_params.extend(params.into_iter().skip(1));

                let fn_sig = MirFnSig::new(vtable_params, ret);
                // Record Result/Option payload types for trait methods so `?`
                // and `match` on `dyn Trait` calls recover the concrete Ok/Some type.
                if let Some(ref ret_ast) = fndef.sig.return_ty {
                    let key: Arc<str> = Arc::from(format!("{}_{}", trait_name, fndef.name.name));
                    if let Some(ok_ty) = self.result_ok_inner_from_ast(ret_ast) {
                        self.fn_result_ok_types.insert(key.clone(), ok_ty);
                    }
                    if let Some(err_ty) = self.result_err_inner_from_ast(ret_ast) {
                        self.fn_result_err_types.insert(key.clone(), err_ty);
                    }
                    if let Some(inner_ty) = self.option_inner_from_ast(ret_ast) {
                        self.fn_option_inner_types.insert(key, inner_ty);
                    }
                }
                methods.push((fndef.name.name.clone(), fn_sig));
            }
        }

        self.trait_methods.insert(trait_name, methods);
        Ok(())
    }

    fn collect_effect(&mut self, e: &ast::EffectDef) -> CodegenResult<()> {
        let effect_name: Arc<str> = Arc::from(e.name.name.as_ref());
        let ops: Vec<(Arc<str>, Vec<MirType>)> = e
            .operations
            .iter()
            .map(|op| {
                let param_types: Vec<MirType> = op
                    .params
                    .iter()
                    .map(|p| self.lower_type_from_ast(&p.ty))
                    .collect();
                (Arc::from(op.name.name.as_ref()), param_types)
            })
            .collect();
        for op in &e.operations {
            let r = op
                .return_ty
                .as_ref()
                .map(|t| self.lower_type_from_ast(t))
                .unwrap_or(MirType::Void);
            self.effect_op_rets
                .insert((effect_name.clone(), Arc::from(op.name.name.as_ref())), r);
        }
        self.effect_defs.insert(effect_name, ops);
        Ok(())
    }

    /// Collect extern block declarations.  Each foreign function is registered
    /// as a declaration-only `MirFunction` so that call-site return-type
    /// resolution works and the C backend emits proper forward declarations.
    fn collect_extern_block(&mut self, eb: &ast::ExternBlockDef) -> CodegenResult<()> {
        let is_wasm = eb.abi.as_deref() == Some("wasm");
        for foreign_item in &eb.items {
            if let ast::ForeignItemKind::Fn(f) = &foreign_item.kind {
                // Build parameter types.  For extern "C" functions, map `&str`
                // directly to `Ptr(i8)` (i.e. `const char*`) rather than
                // `Ptr(BuildString)`. For extern "wasm", preserve BuildLang WASM ABI types.
                let params: Vec<MirType> = f
                    .sig
                    .params
                    .iter()
                    .map(|p| {
                        if is_wasm {
                            self.lower_type_from_ast(&p.ty)
                        } else {
                            self.lower_ffi_type(&p.ty)
                        }
                    })
                    .collect();

                let ret = f
                    .sig
                    .return_ty
                    .as_ref()
                    .map(|t| {
                        if is_wasm {
                            self.lower_type_from_ast(t)
                        } else {
                            self.lower_ffi_type(t)
                        }
                    })
                    .unwrap_or(MirType::Void);

                let mut sig = MirFnSig::new(params, ret);
                sig.calling_conv = if is_wasm {
                    CallingConv::Wasm
                } else {
                    CallingConv::C
                };
                // Carry the parsed `...` variadic marker (e.g. `printf`) so the
                // C backend emits a trailing `, ...` in the declaration.
                sig.is_variadic = f.sig.is_variadic;

                let mut func = MirFunction::declaration(f.name.name.clone(), sig);
                func.is_public = true;
                // Carry the extern block's `header "..."` clause onto each
                // declaration so the C backend can emit the right `#include`
                // and skip synthesizing a prototype for it.
                func.link_header = eb.header.as_deref().map(Arc::from);
                // Carry the `link "..."` clause so the build driver can pass
                // the library to the C compiler (or WASM import module name).
                func.link_lib = eb.link.as_deref().map(Arc::from);
                // Carry the `source "..."` clause so the C backend can compile
                // the binding into the same translation unit.
                func.link_source = eb.source.as_deref().map(Arc::from);

                // Set parameter names on the declaration so the C backend can
                // emit readable prototypes.
                for (i, param) in f.sig.params.iter().enumerate() {
                    if let ast::PatternKind::Ident { name, .. } = &param.pattern.kind {
                        let local = MirLocal {
                            id: LocalId(i as u32),
                            name: Some(name.name.clone()),
                            ty: if is_wasm {
                                self.lower_type_from_ast(&param.ty)
                            } else {
                                self.lower_ffi_type(&param.ty)
                            },
                            is_mut: false,
                            is_param: true,
                            annotations: Vec::new(),
                        };
                        func.locals.push(local);
                    }
                }

                self.module.add_function(func);
            } else if let ast::ForeignItemKind::Static {
                name,
                mutability,
                ty,
            } = &foreign_item.kind
            {
                // A foreign `static` lowers to an external-declaration global:
                // it is referenced, never defined. It carries the block's
                // header/link so the C backend includes the header (or emits a
                // bare `extern` declaration) and links the library.
                let mut global = MirGlobal::new(name.name.clone(), self.lower_ffi_type(ty));
                global.is_extern_decl = true;
                global.is_mut = matches!(mutability, ast::Mutability::Mutable);
                global.linkage = Linkage::External;
                global.link_header = eb.header.as_deref().map(Arc::from);
                global.link_lib = eb.link.as_deref().map(Arc::from);
                self.module.add_global(global);
            }
        }
        Ok(())
    }

    /// Collect items inside an inline `mod` block.
    ///
    /// Items are collected with their names prefixed by the module path so
    /// that `pub mod math { pub fn add(...) }` registers a function named
    /// `math_add`.  Path-based calls like `math::add(...)` are resolved to
    /// `math_add` by `lower_path`, which joins path segments with `_`.
    fn collect_inline_mod(&mut self, m: &ast::ModDef) -> CodegenResult<()> {
        if let Some(ref content) = m.content {
            self.module_prefix.push(m.name.name.clone());
            // Forward-declare every non-generic struct/enum name in this
            // module (bare -> module-prefixed) BEFORE lowering any item body.
            // Field types are lowered during collect_struct/collect_enum, so a
            // field whose type is declared LATER in the same module would
            // otherwise miss type_module_map and keep its bare name, emitting C
            // that names an undefined identifier (e.g. a bare ColorPrimaries
            // field where only hdr_ColorPrimaries is defined).
            for item in &content.items {
                let (name, generics) = match &item.kind {
                    ItemKind::Struct(s) => (&s.name.name, &s.generics),
                    ItemKind::Enum(e) => (&e.name.name, &e.generics),
                    _ => continue,
                };
                let has_generics = generics
                    .params
                    .iter()
                    .any(|p| matches!(p.kind, ast::GenericParamKind::Type { .. }));
                if !has_generics {
                    let prefixed = self.prefixed_name(name);
                    self.type_module_map.insert(name.clone(), prefixed);
                }
            }
            for item in &content.items {
                // Rewrite item names with the module prefix before collecting.
                let rewritten = self.rewrite_item_with_prefix(item);
                self.collect_item(&rewritten)?;
            }
            self.module_prefix.pop();
        }
        Ok(())
    }

    /// Rewrite an item's name by prepending the current module prefix.
    /// This is used to "flatten" items from inline modules into the
    /// top-level scope with mangled names (e.g. `mod_fn` for `mod::fn`).
    fn rewrite_item_with_prefix(&self, item: &ast::Item) -> ast::Item {
        if self.module_prefix.is_empty() {
            return item.clone();
        }
        let new_kind = match &item.kind {
            ItemKind::Function(f) => {
                let mut f2 = f.as_ref().clone();
                f2.name = ast::Ident {
                    name: self.prefixed_name(&f.name.name),
                    span: f.name.span,
                };
                ItemKind::Function(Box::new(f2))
            }
            ItemKind::Struct(s) => {
                let mut s2 = s.as_ref().clone();
                s2.name = ast::Ident {
                    name: self.prefixed_name(&s.name.name),
                    span: s.name.span,
                };
                ItemKind::Struct(Box::new(s2))
            }
            ItemKind::Enum(e) => {
                let mut e2 = e.as_ref().clone();
                e2.name = ast::Ident {
                    name: self.prefixed_name(&e.name.name),
                    span: e.name.span,
                };
                ItemKind::Enum(Box::new(e2))
            }
            ItemKind::Const(c) => {
                let mut c2 = c.as_ref().clone();
                c2.name = ast::Ident {
                    name: self.prefixed_name(&c.name.name),
                    span: c.name.span,
                };
                ItemKind::Const(Box::new(c2))
            }
            ItemKind::Static(s) => {
                let mut s2 = s.as_ref().clone();
                s2.name = ast::Ident {
                    name: self.prefixed_name(&s.name.name),
                    span: s.name.span,
                };
                ItemKind::Static(Box::new(s2))
            }
            ItemKind::Trait(t) => {
                let mut t2 = t.as_ref().clone();
                t2.name = ast::Ident {
                    name: self.prefixed_name(&t.name.name),
                    span: t.name.span,
                };
                ItemKind::Trait(Box::new(t2))
            }
            // Impl, Use, Mod, etc. - pass through unchanged
            _ => item.kind.clone(),
        };
        ast::Item {
            kind: new_kind,
            vis: item.vis.clone(),
            attrs: item.attrs.clone(),
            span: item.span,
            id: item.id,
        }
    }

    /// Lower an AST type for FFI usage.  This differs from `lower_type_from_ast`
    /// in that `&str` maps to `Ptr(i8)` (`const char*`) rather than
    /// `Ptr(BuildString)`, which is what C library functions expect.
    fn lower_ffi_type(&self, ty: &ast::Type) -> MirType {
        match &ty.kind {
            ast::TypeKind::Ref { ty: inner, .. } => {
                // &str -> const char* for FFI
                if let ast::TypeKind::Path(path) = &inner.kind {
                    if let Some(ident) = path.last_ident() {
                        if ident.name.as_ref() == "str" || ident.name.as_ref() == "String" {
                            return MirType::Ptr(Box::new(MirType::i8()));
                        }
                    }
                }
                MirType::Ptr(Box::new(self.lower_ffi_type(inner)))
            }
            _ => self.lower_type_from_ast(ty),
        }
    }

    fn collect_struct(&mut self, s: &ast::StructDef, is_linear: bool) -> CodegenResult<()> {
        // If the struct has generic type parameters, store for later monomorphization
        let has_generics = s
            .generics
            .params
            .iter()
            .any(|p| matches!(p.kind, ast::GenericParamKind::Type { .. }));

        if has_generics {
            // Generic linear ADTs are out of scope for the 2a groundwork:
            // the 2b checker consumes monomorphized MIR, where the concrete
            // instantiation's name would need to be tagged instead. Not
            // tagging here is conservative (an untagged local is simply
            // invisible to 2b), matching the spec's error-handling note.
            self.generic_structs.insert(s.name.name.clone(), s.clone());
            return Ok(());
        }

        let fields = match &s.fields {
            ast::StructFields::Named(fields) => fields
                .iter()
                .map(|f| {
                    let ty = self.lower_type_from_ast(&f.ty);
                    (Some(f.name.name.clone()), ty)
                })
                .collect(),
            ast::StructFields::Tuple(fields) => fields
                .iter()
                .map(|f| {
                    let ty = self.lower_type_from_ast(&f.ty);
                    (None, ty)
                })
                .collect(),
            ast::StructFields::Unit => Vec::new(),
        };

        let full_name = s.name.name.clone();
        if is_linear {
            self.linear_type_names.insert(full_name.clone());
        }
        self.module.create_struct(full_name.clone(), fields);

        // Register the bare→prefixed mapping so cross-module type
        // references can resolve (e.g., bare "Operator" → "tonemap_Operator").
        if !self.module_prefix.is_empty() {
            // Extract the bare name by stripping the prefix
            let prefix = self
                .module_prefix
                .iter()
                .map(|s| s.as_ref())
                .collect::<Vec<_>>()
                .join("_");
            let prefix_with_sep = format!("{}_", prefix);
            if let Some(bare) = full_name.strip_prefix(&prefix_with_sep) {
                self.type_module_map.insert(Arc::from(bare), full_name);
            }
        }

        Ok(())
    }

    /// Process #[derive(...)] attributes on a struct and register auto-generated methods.
    fn process_derive_attrs(
        &mut self,
        attrs: &[ast::Attribute],
        name: &ast::Ident,
        _s: &ast::StructDef,
    ) {
        for attr in attrs {
            if let Some(seg) = attr.path.segments.first() {
                if seg.ident.name.as_ref() == "derive" {
                    // Extract derive trait names from the attribute arguments
                    // For now we recognize Clone by checking the token stream
                    let has_clone = self.attr_has_derive_name(attr, "Clone");
                    if has_clone {
                        // Register a clone method: TypeName_clone(self) -> TypeName
                        // The actual body is trivial for value types - just return self.
                        let type_name = name.name.clone();
                        let method_name: Arc<str> = Arc::from(format!("{}_clone", type_name));
                        self.impl_methods
                            .insert((type_name.clone(), Arc::from("clone")), method_name.clone());
                        self.derived_clone_fns.insert(method_name.clone());
                        // The actual function will be generated in lower_item pass
                        // by checking for this registered method.
                    }
                    let has_default = self.attr_has_derive_name(attr, "Default");
                    if has_default {
                        let type_name = name.name.clone();
                        let method_name: Arc<str> = Arc::from(format!("{}_default", type_name));
                        self.impl_methods
                            .entry((type_name, Arc::from("default")))
                            .or_insert(method_name);
                    }
                }
            }
        }
    }

    /// Check if a derive attribute contains a specific trait name.
    fn attr_has_derive_name(&self, attr: &ast::Attribute, target: &str) -> bool {
        if let ast::AttrArgs::Delimited(tokens) = &attr.args {
            for tok in tokens {
                if let ast::TokenTree::Token(t) = tok {
                    if let crate::lexer::TokenKind::Ident = &t.kind {
                        // Check token text via source span
                        if let Some(ref src) = self.source {
                            let start = t.span.start.to_usize();
                            let end = t.span.end.to_usize();
                            if end <= src.len()
                                && src.is_char_boundary(start)
                                && src.is_char_boundary(end)
                                && &src[start..end] == target
                            {
                                return true;
                            }
                        }
                    }
                }
            }
        }
        false
    }

    fn collect_enum(&mut self, e: &ast::EnumDef, is_linear: bool) -> CodegenResult<()> {
        // If the enum has generic type parameters, store for later monomorphization
        let has_generics = e
            .generics
            .params
            .iter()
            .any(|p| matches!(p.kind, ast::GenericParamKind::Type { .. }));

        if has_generics {
            // See the matching comment in collect_struct: generic linear
            // ADTs are deferred to the 2b checker via monomorphized MIR.
            self.generic_enums.insert(e.name.name.clone(), e.clone());
            return Ok(());
        }

        let variants: Vec<_> = e
            .variants
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let fields = match &v.fields {
                    ast::StructFields::Named(fields) => fields
                        .iter()
                        .map(|f| (Some(f.name.name.clone()), self.lower_type_from_ast(&f.ty)))
                        .collect(),
                    ast::StructFields::Tuple(fields) => fields
                        .iter()
                        .map(|f| (None, self.lower_type_from_ast(&f.ty)))
                        .collect(),
                    ast::StructFields::Unit => Vec::new(),
                };

                MirEnumVariant {
                    name: v.name.name.clone(),
                    discriminant: i as i128,
                    fields,
                }
            })
            .collect();

        let full_name = e.name.name.clone();
        if is_linear {
            self.linear_type_names.insert(full_name.clone());
            // A struct-like variant (`Has { item: Coin }`) is lowered by
            // `lower_struct_expr` to an aggregate whose local is typed
            // `MirType::Struct(<variant name>)` (e.g. `Struct("Has")`), NOT
            // `Struct(<enum name>)`. Without tagging the variant's synthetic
            // struct name, that local is invisible to the MIR linear checker,
            // so `match &w { Wrap::Has { item } => .. }` extracting the linear
            // payload out of a shared borrow is not flagged and the enum can be
            // cloned. Tag every variant's name of a `#[linear]` enum so a local
            // typed with a variant struct name is recognized as linear. (A
            // payload-less variant name is harmless to include: no local is
            // typed `Struct(<that name>)` unless it is a variant construct,
            // which is exactly the linear case.)
            for v in &e.variants {
                self.linear_type_names.insert(v.name.name.clone());
            }
        }
        self.module
            .create_enum(full_name.clone(), MirType::i32(), variants);

        // Register bare→prefixed mapping for cross-module resolution
        if !self.module_prefix.is_empty() {
            let prefix = self
                .module_prefix
                .iter()
                .map(|s| s.as_ref())
                .collect::<Vec<_>>()
                .join("_");
            let prefix_with_sep = format!("{}_", prefix);
            if let Some(bare) = full_name.strip_prefix(&prefix_with_sep) {
                self.type_module_map.insert(Arc::from(bare), full_name);
            }
        }

        Ok(())
    }

    /// Monomorphize a generic enum for a specific concrete type (single-param shorthand).
    /// E.g., `Option<T>` + `i32` → `Option_i32` with `Some(i32)` variant.
    fn monomorphize_enum(
        &mut self,
        enum_name: &str,
        concrete_ty: &MirType,
    ) -> CodegenResult<Arc<str>> {
        // Build single-param substitution map and delegate to multi-param version
        let enum_def = self.generic_enums.get(enum_name).cloned();
        if let Some(ref e) = enum_def {
            let type_param = e
                .generics
                .params
                .iter()
                .find_map(|p| match &p.kind {
                    ast::GenericParamKind::Type { .. } => Some(p.ident.name.clone()),
                    _ => None,
                })
                .unwrap_or(Arc::from("T"));
            let mut subst = HashMap::new();
            subst.insert(type_param, concrete_ty.clone());
            return self.monomorphize_enum_multi(enum_name, &subst);
        }
        Ok(Arc::from(enum_name))
    }

    /// Monomorphize a generic enum with a multi-parameter substitution map.
    /// E.g., `Result<T, E>` + `{T: i32, E: BuildString}` → `Result_E_BuildString_T_i32`.
    fn monomorphize_enum_multi(
        &mut self,
        enum_name: &str,
        subst: &HashMap<Arc<str>, MirType>,
    ) -> CodegenResult<Arc<str>> {
        let mangled_name = Self::mangle_generic_name(enum_name, subst);

        if self.monomorphized.contains(&mangled_name) {
            return Ok(mangled_name);
        }
        self.monomorphized.insert(mangled_name.clone());

        let enum_def = self.generic_enums.get(enum_name).cloned();
        let enum_def = match enum_def {
            Some(e) => e,
            None => return Ok(Arc::from(enum_name)), // Not generic, use as-is
        };
        self.note_generic_shape(&mangled_name, enum_name, subst);

        // Build monomorphized variants using the substitution map
        let variants: Vec<_> = enum_def
            .variants
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let fields = match &v.fields {
                    ast::StructFields::Named(fields) => fields
                        .iter()
                        .map(|f| {
                            let ty = self.substitute_type_from_ast(&f.ty, subst);
                            (Some(f.name.name.clone()), ty)
                        })
                        .collect(),
                    ast::StructFields::Tuple(fields) => fields
                        .iter()
                        .map(|f| {
                            let ty = self.substitute_type_from_ast(&f.ty, subst);
                            (None, ty)
                        })
                        .collect(),
                    ast::StructFields::Unit => Vec::new(),
                };

                MirEnumVariant {
                    name: v.name.name.clone(),
                    discriminant: i as i128,
                    fields,
                }
            })
            .collect();

        self.module
            .create_enum(mangled_name.clone(), MirType::i32(), variants);

        // Also monomorphize any impl blocks for this generic enum
        self.monomorphize_impl_methods(enum_name, &mangled_name, subst)?;

        Ok(mangled_name)
    }

    /// Monomorphize a generic struct for specific concrete types.
    /// E.g., `Pair<T> { first: T, second: T }` + `{T: i32}` → `Pair_i32`.
    fn monomorphize_struct(
        &mut self,
        struct_name: &str,
        subst: &HashMap<Arc<str>, MirType>,
    ) -> CodegenResult<Arc<str>> {
        let mangled_name = Self::mangle_generic_name(struct_name, subst);

        if self.monomorphized.contains(&mangled_name) {
            return Ok(mangled_name);
        }
        self.monomorphized.insert(mangled_name.clone());

        let struct_def = self.generic_structs.get(struct_name).cloned();
        let struct_def = match struct_def {
            Some(s) => s,
            None => return Ok(Arc::from(struct_name)), // Not generic, use as-is
        };
        self.note_generic_shape(&mangled_name, struct_name, subst);

        let fields = match &struct_def.fields {
            ast::StructFields::Named(fields) => fields
                .iter()
                .map(|f| {
                    let ty = self.substitute_type_from_ast(&f.ty, subst);
                    (Some(f.name.name.clone()), ty)
                })
                .collect(),
            ast::StructFields::Tuple(fields) => fields
                .iter()
                .map(|f| {
                    let ty = self.substitute_type_from_ast(&f.ty, subst);
                    (None, ty)
                })
                .collect(),
            ast::StructFields::Unit => Vec::new(),
        };

        self.module.create_struct(mangled_name.clone(), fields);

        // Also monomorphize any impl blocks for this generic struct
        self.monomorphize_impl_methods(struct_name, &mangled_name, subst)?;

        Ok(mangled_name)
    }

    /// Resolve an AST type using a substitution map for generic type parameters.
    /// Falls back to `lower_type_from_ast` for non-generic types.
    fn substitute_type_from_ast(
        &self,
        ty: &ast::Type,
        subst: &HashMap<Arc<str>, MirType>,
    ) -> MirType {
        match &ty.kind {
            ast::TypeKind::Path(path) => {
                if path.is_simple() {
                    if let Some(ident) = path.last_ident() {
                        // Check if this type name is a generic parameter to substitute
                        if let Some(concrete) = subst.get(&ident.name) {
                            return concrete.clone();
                        }
                    }
                }
                // Check for generic type references like Option<T> in field types
                if let Some(ident) = path.last_ident() {
                    if let Some(generic_args) = path.last_generics() {
                        if !generic_args.is_empty() {
                            let inner_subst = self.resolve_generic_args_with_subst(
                                ident.name.as_ref(),
                                generic_args,
                                subst,
                            );
                            if !inner_subst.is_empty() {
                                let mangled =
                                    Self::mangle_generic_name(ident.name.as_ref(), &inner_subst);
                                self.note_generic_shape(
                                    &mangled,
                                    ident.name.as_ref(),
                                    &inner_subst,
                                );
                                return MirType::Struct(mangled);
                            }
                        }
                    }
                }
                // A type argument with no exact source spelling (a vector,
                // a tuple) would be written back as `i32`; those keep the
                // old lowering, which leaves the parameter unresolved.
                let spelled = subst.values().all(|v| {
                    Self::mir_type_to_build_name(v) != "i32"
                        || matches!(v, MirType::Int(IntSize::I32, true))
                });
                if subst.is_empty() || !spelled {
                    return self.lower_type_from_ast(ty);
                }
                self.lower_type_from_ast(&Self::substitute_type_in_ast_type_multi(ty, subst))
            }
            ast::TypeKind::Ref { ty: inner, .. } | ast::TypeKind::Ptr { ty: inner, .. } => {
                MirType::Ptr(Box::new(self.substitute_type_from_ast(inner, subst)))
            }
            ast::TypeKind::Array { elem, len } => {
                let elem_ty = self.substitute_type_from_ast(elem, subst);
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
            ast::TypeKind::Slice(inner) => {
                MirType::Slice(Box::new(self.substitute_type_from_ast(inner, subst)))
            }
            _ => self.lower_type_from_ast(ty),
        }
    }

    /// Resolve generic arguments from a path using an existing substitution map.
    /// E.g., given `Option<T>` and subst `{T: i32}`, returns `{T: i32}` for Option's params.
    fn resolve_generic_args_with_subst(
        &self,
        type_name: &str,
        generic_args: &[ast::GenericArg],
        outer_subst: &HashMap<Arc<str>, MirType>,
    ) -> HashMap<Arc<str>, MirType> {
        let mut result = HashMap::new();

        // Get the type parameter names from the generic definition
        let param_names: Vec<Arc<str>> = if let Some(enum_def) = self.generic_enums.get(type_name) {
            enum_def
                .generics
                .params
                .iter()
                .filter_map(|p| match &p.kind {
                    ast::GenericParamKind::Type { .. } => Some(p.ident.name.clone()),
                    _ => None,
                })
                .collect()
        } else if let Some(struct_def) = self.generic_structs.get(type_name) {
            struct_def
                .generics
                .params
                .iter()
                .filter_map(|p| match &p.kind {
                    ast::GenericParamKind::Type { .. } => Some(p.ident.name.clone()),
                    _ => None,
                })
                .collect()
        } else {
            return result;
        };

        // Positional type parameters are indexed among themselves: lifetime
        // and associated-type-binding arguments do not occupy a type-parameter
        // slot, so count only `Type` args. (This also corrects a latent offset
        // for `Foo<'a, T>`, where the lifetime previously shifted `T` off the
        // end of `param_names` and dropped its substitution.)
        let mut type_pos = 0;
        for arg in generic_args.iter() {
            if let ast::GenericArg::Type(arg_ty) = arg {
                if let Some(param_name) = param_names.get(type_pos) {
                    result.insert(
                        param_name.clone(),
                        self.substitute_type_from_ast(arg_ty, outer_subst),
                    );
                }
                type_pos += 1;
            }
        }

        result
    }

    /// Generate a mangled name from a base name and a substitution map.
    /// E.g., ("Result", {T: i32, E: BuildString}) → "Result_i32_BuildString"
    /// A short stable tag for a type that has no readable mangled name.
    pub(crate) fn type_tag(ty: &MirType) -> String {
        let mut h: u32 = 0x811c_9dc5;
        for b in format!("{ty:?}").bytes() {
            h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
        }
        format!("{h:08x}")
    }

    fn mangle_generic_name(base: &str, subst: &HashMap<Arc<str>, MirType>) -> Arc<str> {
        let mut parts = vec![base.to_string()];
        // Sort by param name for deterministic mangling
        let mut entries: Vec<_> = subst.iter().collect();
        entries.sort_by_key(|(k, _)| (*k).clone());
        for (_, ty) in entries {
            parts.push(Self::mangle_type(ty));
        }
        Arc::from(parts.join("_"))
    }

    /// Monomorphize all impl blocks for a generic type using the given substitution map.
    /// For each method in the impl, generates a specialized version like `Option_T_i32_unwrap_or`.
    fn monomorphize_impl_methods(
        &mut self,
        base_type_name: &str,
        mangled_type_name: &Arc<str>,
        subst: &HashMap<Arc<str>, MirType>,
    ) -> CodegenResult<()> {
        // A method that builds its own generic type around `Self` needs the
        // methods of that larger type, which need a larger one again
        // (`fn chain(self, next: R) -> Chain<Self, R>` where `Chain` has the
        // method too). Every instance is compiled as soon as it is named, so
        // the chain never ended and the compiler ran out of memory (#303).
        // Method bodies now wait for their first call (`generic_methods.rs`),
        // so only a `drop` body is lowered here and the count rises through
        // `lower_pending_generic_method` instead.
        if self.mono_depth >= MAX_GENERIC_NESTING {
            return Err(Self::nesting_refusal(base_type_name, mangled_type_name));
        }
        self.mono_depth += 1;
        let done =
            self.monomorphize_impl_methods_at_depth(base_type_name, mangled_type_name, subst);
        self.mono_depth -= 1;
        done
    }

    fn monomorphize_impl_methods_at_depth(
        &mut self,
        base_type_name: &str,
        mangled_type_name: &Arc<str>,
        subst: &HashMap<Arc<str>, MirType>,
    ) -> CodegenResult<()> {
        let impl_defs = match self.generic_impls.get(base_type_name) {
            Some(impls) => impls.clone(),
            None => return Ok(()),
        };

        for impl_def in &impl_defs {
            for impl_item in &impl_def.items {
                if let ast::ImplItemKind::Function(f) = &impl_item.kind {
                    let method_name = f.name.name.clone();
                    let mangled_fn_name: Arc<str> =
                        Arc::from(format!("{}_{}", mangled_type_name, method_name));

                    // Register in impl_methods so method calls resolve
                    self.impl_methods.insert(
                        (mangled_type_name.clone(), method_name.clone()),
                        mangled_fn_name.clone(),
                    );

                    // Skip if already generated or scheduled
                    if self.monomorphized.contains(&mangled_fn_name) {
                        continue;
                    }
                    self.monomorphized.insert(mangled_fn_name.clone());
                    let lazy = method_name.as_ref() != "drop";

                    // Build a specialized FnDef with type params replaced.
                    // We need to also replace `self` type references with the
                    // mangled type, and the function name is already mangled.
                    let mut specialized = Self::monomorphize_fndef_multi(
                        f,
                        subst,
                        f.name.name.clone(), // Keep original name; we rename below
                    );
                    // Override the name to our mangled fn name
                    specialized.name = ast::Ident {
                        name: mangled_fn_name.clone(),
                        span: f.name.span,
                    };
                    if lazy {
                        self.schedule_generic_method(
                            base_type_name,
                            mangled_type_name,
                            specialized,
                            subst,
                        );
                        continue;
                    }

                    // Save context, lower as impl method, restore.
                    // lower_impl_method will NOT re-mangle; it uses the
                    // fn name from the def, but prepends type_name_.
                    // So we use lower_function directly and manually handle
                    // the self param type.
                    let saved_fn = self.current_fn.take();
                    let saved_vars = std::mem::take(&mut self.var_map);
                    let saved_chars = std::mem::take(&mut self.char_locals);
                    let saved_refs = std::mem::take(&mut self.ref_locals);
                    let saved_str_refs = std::mem::take(&mut self.str_ref_locals);
                    let saved_char_vecs = std::mem::take(&mut self.char_vec_locals);
                    let saved_pending_vecs = std::mem::take(&mut self.pending_untyped_vecs);

                    self.lower_generic_impl_method(mangled_type_name, &specialized)?;

                    self.current_fn = saved_fn;
                    self.var_map = saved_vars;
                    self.char_locals = saved_chars;
                    self.ref_locals = saved_refs;
                    self.str_ref_locals = saved_str_refs;
                    self.char_vec_locals = saved_char_vecs;
                    self.pending_untyped_vecs = saved_pending_vecs;
                }
            }
        }

        Ok(())
    }

    /// Pre-pass: build the multiple-dispatch registry (`multi_fns`) before any
    /// collection or lowering, so both passes agree on which names are
    /// overloaded and on the mangled name of each definition. Walks inline
    /// modules with the same prefix tracking used elsewhere, so the recorded
    /// names match the module-prefixed function names in the MIR module.
    fn collect_multi_fn_signatures(&mut self, item: &ast::Item) {
        match &item.kind {
            ItemKind::Function(f) => {
                // Record EVERY definition, generic or concrete. Generic defs are
                // still monomorphized per call site (they are never emitted as a
                // plain overloaded C symbol), but they must appear in the
                // registry so a name that mixes a generic and a concrete def is
                // counted as overloaded and routed through the shared resolver;
                // otherwise codegen would run the plain generic-call path while
                // the checker resolved a concrete def -> miscompile.
                let name = self.prefixed_name(&f.name.name);
                let sig = self.multi_fn_sig_of(f);
                self.multi_fns.entry(name).or_default().push(sig);
            }
            ItemKind::Mod(m) => {
                if let Some(ref content) = m.content {
                    self.module_prefix.push(m.name.name.clone());
                    for it in &content.items {
                        self.collect_multi_fn_signatures(it);
                    }
                    self.module_prefix.pop();
                }
            }
            _ => {}
        }
    }

    /// Build the dispatch signature for one definition: a `ParamSlot` per
    /// parameter (generic type-parameter positions become `ParamSlot::Generic`,
    /// everything else `Concrete(lowered_ty)`), plus whether the definition is
    /// generic overall. A parameter is generic when its type is a bare reference
    /// to one of the function's own declared type parameters (`fn h<T>(a: T)`);
    /// this is the codegen counterpart of the checker seeing a `TyKind::Param`.
    fn multi_fn_sig_of(&self, f: &ast::FnDef) -> MultiFnSig {
        let type_param_names: Vec<&str> = f
            .generics
            .params
            .iter()
            .filter_map(|p| match &p.kind {
                ast::GenericParamKind::Type { .. } => Some(p.ident.name.as_ref()),
                _ => None,
            })
            .collect();
        let is_type_param = |ty: &ast::Type| -> bool {
            if let ast::TypeKind::Path(path) = &ty.kind {
                if path.segments.len() == 1 {
                    let seg = path.segments[0].ident.name.as_ref();
                    return type_param_names.contains(&seg);
                }
            }
            false
        };
        let slots: Vec<ParamSlot> = f
            .sig
            .params
            .iter()
            .map(|p| {
                if is_type_param(&p.ty) {
                    ParamSlot::Generic
                } else {
                    ParamSlot::Concrete(self.lower_type_from_ast(&p.ty))
                }
            })
            .collect();
        let has_const_params = f
            .generics
            .params
            .iter()
            .any(|p| matches!(p.kind, ast::GenericParamKind::Const { .. }));
        MultiFnSig {
            slots,
            is_generic: !type_param_names.is_empty() || has_const_params,
        }
    }

    /// The C name a function definition is emitted under. For an overloaded
    /// name this is the mangled `name_<param-tuple>`; otherwise it is the
    /// function's own (already module-prefixed) name, unchanged. Called at both
    /// the forward-declaration and body-lowering sites so the two agree.
    ///
    /// Note: `f.name.name` is already the resolved (module-prefixed) name by the
    /// time collection/lowering runs (see `rewrite_item_with_prefix`), which is
    /// exactly the key used in `multi_fns`.
    pub(crate) fn emitted_fn_name(&self, f: &ast::FnDef) -> Arc<str> {
        if self.is_overloaded_fn(f.name.name.as_ref()) {
            let param_tys: Vec<MirType> = f
                .sig
                .params
                .iter()
                .map(|p| self.lower_type_from_ast(&p.ty))
                .collect();
            Self::mangle_multi_fn_name(f.name.name.as_ref(), &param_tys)
        } else {
            f.name.name.clone()
        }
    }

    /// Whether `resolved_name` has two or more definitions (is overloaded).
    pub(crate) fn is_overloaded_fn(&self, resolved_name: &str) -> bool {
        self.multi_fns
            .get(resolved_name)
            .map(|v| v.len() >= 2)
            .unwrap_or(false)
    }

    /// Mangled C name for the definition of `resolved_name` whose parameter
    /// tuple is `param_tys`. Only meaningful for overloaded names; single-def
    /// names keep their plain name. Deterministic: `name_<ty0>_<ty1>...`.
    pub(crate) fn mangle_multi_fn_name(resolved_name: &str, param_tys: &[MirType]) -> Arc<str> {
        let mut parts = vec![resolved_name.to_string()];
        for ty in param_tys {
            parts.push(Self::mangle_type(ty));
        }
        Arc::from(parts.join("_"))
    }

    /// If `resolved_name` is overloaded, resolve the call's selected definition
    /// from the lowered argument types (running the SAME `resolve_overload` the
    /// type checker used) and return the target to emit: a concrete mangled name
    /// or a signal to monomorphize the selected generic definition. Returns
    /// `None` for non-overloaded names (they keep their plain name) or when
    /// resolution fails (the checker already reported the error; fall back to the
    /// plain / generic path to avoid a second cascading failure).
    ///
    /// This resolver and the checker's `try_infer_multi_dispatch` both feed the
    /// SAME `resolve_overload` with a matching per-position specificity function
    /// (`mir_position_match` here, `dispatch_position_match` there). Keeping the
    /// two match functions in sync is what guarantees checker and codegen select
    /// the same winner for the generic+concrete case; see the note on
    /// `mir_position_match`.
    pub(crate) fn resolve_overloaded_call_name(
        &self,
        resolved_name: &str,
        arg_tys: &[MirType],
    ) -> Option<OverloadTarget> {
        let candidates = self.multi_fns.get(resolved_name)?;
        if candidates.len() < 2 {
            return None;
        }

        struct Cand<'a>(&'a [ParamSlot]);
        impl crate::types::DispatchCandidate for Cand<'_> {
            fn arity(&self) -> usize {
                self.0.len()
            }
        }
        let views: Vec<Cand<'_>> = candidates.iter().map(|c| Cand(&c.slots)).collect();

        let selected = crate::types::resolve_overload(&views, arg_tys.len(), |ci, pos| {
            Self::mir_position_match(&candidates[ci].slots[pos], &arg_tys[pos])
        })
        .ok()?;

        let winner = &candidates[selected];
        if winner.is_generic {
            // A generic winner is not a plain C symbol; the caller lowers it
            // through `lower_generic_call`, which monomorphizes on demand.
            return Some(OverloadTarget::Generic);
        }
        // A concrete winner is emitted under its mangled per-signature name. All
        // slots of a concrete def are `Concrete(..)`, so this is well-defined.
        let param_tys: Vec<MirType> = winner
            .slots
            .iter()
            .map(|s| match s {
                ParamSlot::Concrete(t) => t.clone(),
                // Unreachable for a non-generic def, but degrade safely.
                ParamSlot::Generic => MirType::i32(),
            })
            .collect();
        Some(OverloadTarget::Concrete(Self::mangle_multi_fn_name(
            resolved_name,
            &param_tys,
        )))
    }

    /// Codegen-side specificity match for one position. Mirrors the checker's
    /// `dispatch_position_match` (`types::infer`) so both sides pick the same
    /// method; the two are hand-maintained copies over different type
    /// representations (`ParamSlot`/`MirType` here vs `Ty` there) and MUST agree
    /// on the ordering, or checker and codegen diverge on the winner.
    ///
    /// - A generic slot matches any argument as `Generic` (least specific).
    /// - A concrete param equal to the arg is `Exact`.
    /// - Int/float args coerce to a matching numeric param (`Coercion`), matching
    ///   the checker's literal-defaulting rule (`add(3,5)` -> i32, `add(3.0)`
    ///   -> f64).
    /// - Otherwise `None` (the concrete parameter rules the candidate out).
    fn mir_position_match(param: &ParamSlot, arg: &MirType) -> Option<crate::types::PositionMatch> {
        use crate::types::PositionMatch;
        let param = match param {
            ParamSlot::Generic => return Some(PositionMatch::Generic),
            ParamSlot::Concrete(t) => t,
        };
        if param == arg {
            return Some(PositionMatch::Exact);
        }
        // Integer-literal args default to i32 in `infer_single_arg_type`; treat
        // any integer arg as coercible to any integer param, and likewise for
        // floats, so `add(3,5)` selects the i32 overload while `add(3.0,5.0)`
        // selects the f64 one (matching the checker's literal-defaulting rule).
        match (param, arg) {
            (MirType::Int(..), MirType::Int(..)) => Some(PositionMatch::Coercion),
            (MirType::Float(..), MirType::Float(..)) => Some(PositionMatch::Coercion),
            // `&mut T` passed where `&T` is expected: MIR does not distinguish
            // the two pointer kinds, so a pointer to the same pointee matches.
            (MirType::Ptr(p), MirType::Ptr(a)) if p == a => Some(PositionMatch::Coercion),
            _ => None,
        }
    }

    fn collect_function(&mut self, f: &ast::FnDef) -> CodegenResult<()> {
        // If the function has generic type parameters, store it for later
        // monomorphization instead of lowering it immediately.
        if self.fn_has_type_generics(f) {
            self.generic_functions
                .insert(f.name.name.clone(), f.clone());
            return Ok(());
        }

        // Register a forward declaration so that resolve_call_return_type
        // can find the function's return type even before its body is lowered.
        // Skip `main` since its return type is special-cased during lowering.
        if f.name.name.as_ref() != "main" {
            // Overloaded definitions are emitted under a mangled, per-signature
            // name; single-def names keep their plain name (backward compat).
            let emitted = self.emitted_fn_name(f);
            let params: Vec<MirType> = f
                .sig
                .params
                .iter()
                .map(|p| self.lower_type_from_ast(&p.ty))
                .collect();
            let ret = f
                .sig
                .return_ty
                .as_ref()
                .map(|t| self.lower_type_from_ast(t))
                .unwrap_or(MirType::Void);
            let sig = MirFnSig::new(params, ret);
            self.module.declare_function(emitted.clone(), sig);

            // Capture the Ok payload type for `-> Result<Ok, Err>` returns so a
            // `match call() { Ok(x) => ... }` on a direct call can read the
            // correct union slot without an intervening let annotation.
            if let Some(ref ret_ty) = f.sig.return_ty {
                if let Some(ok_ty) = self.result_ok_inner_from_ast(ret_ty) {
                    self.fn_result_ok_types.insert(emitted.clone(), ok_ty);
                }
                if let Some(err_ty) = self.result_err_inner_from_ast(ret_ty) {
                    self.fn_result_err_types.insert(emitted.clone(), err_ty);
                }
                // Same threading for `-> Option<T>` so a direct-call Some match
                // reads the correct slot (symmetric to the Result Ok case).
                if let Some(inner_ty) = self.option_inner_from_ast(ret_ty) {
                    self.fn_option_inner_types.insert(emitted.clone(), inner_ty);
                }
                if Self::ast_type_is_char(ret_ty) {
                    self.fn_returns_char.insert(emitted.clone());
                } else if Self::ast_type_is_char_vec(ret_ty) {
                    self.fn_returns_char_vec.insert(emitted.clone());
                }
            }
        }

        Ok(())
    }

    /// If the AST type is `Result<Ok, Err>`, lower and return the `Ok` payload
    /// type. Returns None for any non-Result type. Used to thread the Ok type
    /// from a function signature to its match sites.
    pub(crate) fn result_ok_inner_from_ast(&self, ty: &ast::Type) -> Option<MirType> {
        self.generic_first_arg_from_ast(ty, "Result")
    }

    /// Resolve a simple type alias (`type ScriptResult = Result<ScriptValue, ScriptError>`)
    /// to its underlying AST type so Result/Option payload extraction works through aliases.
    fn resolve_type_alias<'a>(&'a self, mut ty: &'a ast::Type) -> &'a ast::Type {
        for _ in 0..8 {
            if let ast::TypeKind::Path(ref path) = ty.kind {
                if path.is_simple() {
                    if let Some(ident) = path.last_ident() {
                        if let Some(target) = self.type_aliases.get(&ident.name) {
                            ty = target;
                            continue;
                        }
                    }
                }
            }
            break;
        }
        ty
    }

    /// If the AST type is `Result<Ok, Err>`, lower and return the `Err` payload
    /// type (the second generic argument). Returns None for any non-Result type.
    pub(crate) fn result_err_inner_from_ast(&self, ty: &ast::Type) -> Option<MirType> {
        let ty = self.resolve_type_alias(ty);
        if let ast::TypeKind::Path(ref path) = ty.kind {
            let is_result = path
                .last_ident()
                .map(|i| i.name.as_ref() == "Result")
                .unwrap_or(false);
            if is_result {
                if let Some(args) = path.last_generics() {
                    if let Some(ast::GenericArg::Type(ref err_ast_ty)) = args.get(1) {
                        return Some(self.lower_type_from_ast(err_ast_ty));
                    }
                }
            }
        }
        None
    }

    /// If the AST type is `Option<T>`, lower and return the `T` payload type.
    /// Returns None for any non-Option type.
    pub(crate) fn option_inner_from_ast(&self, ty: &ast::Type) -> Option<MirType> {
        self.generic_first_arg_from_ast(ty, "Option")
    }

    /// If the AST type is `Wrapper<First, ...>`, lower and return `First`.
    /// Returns None when the type head doesn't match `wrapper` or has no args.
    fn generic_first_arg_from_ast(&self, ty: &ast::Type, wrapper: &str) -> Option<MirType> {
        let ty = self.resolve_type_alias(ty);
        if let ast::TypeKind::Path(ref path) = ty.kind {
            let matches_head = path
                .last_ident()
                .map(|i| i.name.as_ref() == wrapper)
                .unwrap_or(false);
            if matches_head {
                if let Some(args) = path.last_generics() {
                    if let Some(ast::GenericArg::Type(ref inner_ast_ty)) = args.first() {
                        return Some(self.lower_type_from_ast(inner_ast_ty));
                    }
                }
            }
        }
        None
    }

    /// Collect impl block methods, registering them as `TypeName_methodName` functions.
    fn collect_impl(&mut self, impl_def: &ast::ImplDef) -> CodegenResult<()> {
        let type_name = self.resolve_type_name(&impl_def.self_ty);
        self.note_drop_impl(impl_def, &type_name);

        // Check if this is an impl on a generic type (e.g., impl<T> Option<T> { ... })
        // If so, store for deferred monomorphization.
        let has_impl_generics = impl_def
            .generics
            .params
            .iter()
            .any(|p| matches!(p.kind, ast::GenericParamKind::Type { .. }));
        let is_generic_type = self.generic_enums.contains_key(type_name.as_ref())
            || self.generic_structs.contains_key(type_name.as_ref());

        if has_impl_generics || is_generic_type {
            self.generic_impls
                .entry(type_name.clone())
                .or_insert_with(Vec::new)
                .push(impl_def.clone());
            return Ok(());
        }

        // Track formatting trait impls (`Display` / `Debug`) so `format!`/`println!`
        // can invoke them through the C runtime `BuildFormatter`.
        let fmt_trait_kind = impl_def
            .trait_ref
            .as_ref()
            .and_then(|tr| tr.path.segments.last())
            .and_then(|seg| match seg.ident.name.as_ref() {
                "Display" => Some("Display"),
                "Debug" => Some("Debug"),
                _ => None,
            });

        // Track trait implementations for vtable generation
        let trait_name = impl_def.trait_ref.as_ref().map(|tr| {
            tr.path
                .last_ident()
                .map(|i| i.name.clone())
                .unwrap_or(Arc::from("Unknown"))
        });

        let mut impl_method_names = Vec::new();

        for impl_item in &impl_def.items {
            if let ast::ImplItemKind::Const { name, ty, value } = &impl_item.kind {
                let self_ty = Self::self_mir_type(&type_name);
                let const_name: Arc<str> = Arc::from(format!("{}_{}", type_name, name.name));
                let const_ty = Self::replace_self_mir_type(self.lower_type_from_ast(ty), &self_ty);
                let prev_impl_type = self.current_impl_type.replace(type_name.clone());
                let init = self.global_initializer(&const_name, value, &const_ty)?;
                if let Some(ref cval) = init {
                    self.const_values.insert(const_name.clone(), cval.clone());
                }
                self.current_impl_type = prev_impl_type;
                let mut global = MirGlobal::new(const_name, const_ty);
                global.init = init;
                global.is_mut = false;
                self.module.add_global(global);
                continue;
            }
            if let ast::ImplItemKind::Function(f) = &impl_item.kind {
                let mangled = self.register_impl_method_name(&type_name, impl_def, f);
                let has_bounded_type_generic = f.generics.params.iter().any(|p| {
                    matches!(&p.kind, ast::GenericParamKind::Type { bounds, .. }
                        if !bounds.is_empty())
                }) || f
                    .generics
                    .where_clause
                    .as_ref()
                    .is_some_and(|wc| wc.predicates.iter().any(|pred| !pred.bounds.is_empty()));
                if has_bounded_type_generic {
                    self.generic_functions
                        .insert(mangled.clone(), (**f).clone());
                    self.generic_impl_owner
                        .insert(mangled.clone(), type_name.clone());
                }
                if f.name.name.as_ref() == "fmt" {
                    if fmt_trait_kind == Some("Display") {
                        self.display_impls
                            .insert(type_name.clone(), mangled.clone());
                    } else if fmt_trait_kind == Some("Debug") {
                        self.debug_impls.insert(type_name.clone(), mangled.clone());
                    }
                }
                impl_method_names.push(mangled.clone());

                // Forward-declare the method signature so resolve_call_return_type
                // can find the correct return type during lowering.
                let self_ty = Self::self_mir_type(&type_name);
                let mut params = Vec::new();
                for param in &f.sig.params {
                    let is_self = matches!(
                        &param.pattern.kind,
                        ast::PatternKind::Ident { name, .. } if name.name.as_ref() == "self"
                    );
                    if is_self {
                        if matches!(param.ty.kind, ast::TypeKind::Ref { .. }) {
                            params.push(MirType::Ptr(Box::new(self_ty.clone())));
                        } else {
                            params.push(self_ty.clone());
                        }
                    } else {
                        params.push(self.lower_type_from_ast(&param.ty));
                    }
                }
                let ret = f
                    .sig
                    .return_ty
                    .as_ref()
                    .map(|t| self.lower_type_from_ast(t))
                    .unwrap_or(MirType::Void);
                // Resolve Self in the return type (including Option<Self>, Vec<Self>, etc.)
                // to the concrete impl type so callers outside the impl see the real type.
                let ret = Self::replace_self_mir_type(ret, &self_ty);
                // Thread the method's Result/Option payload types, keyed by the
                // mangled name, so a `match recv.method() { ... }` reads the
                // correct union slot (mirrors collect_function for free fns).
                if let Some(ref ret_ty) = f.sig.return_ty {
                    if let Some(ok_ty) = self.result_ok_inner_from_ast(ret_ty) {
                        self.fn_result_ok_types.insert(
                            mangled.clone(),
                            Self::replace_self_mir_type(ok_ty, &self_ty),
                        );
                    }
                    if let Some(err_ty) = self.result_err_inner_from_ast(ret_ty) {
                        self.fn_result_err_types.insert(
                            mangled.clone(),
                            Self::replace_self_mir_type(err_ty, &self_ty),
                        );
                    }
                    if let Some(inner_ty) = self.option_inner_from_ast(ret_ty) {
                        self.fn_option_inner_types.insert(
                            mangled.clone(),
                            Self::replace_self_mir_type(inner_ty, &self_ty),
                        );
                    }
                    if Self::ast_type_is_char(ret_ty) {
                        self.fn_returns_char.insert(mangled.clone());
                    } else if Self::ast_type_is_char_vec(ret_ty) {
                        self.fn_returns_char_vec.insert(mangled.clone());
                    }
                }

                self.module
                    .declare_function(mangled, MirFnSig::new(params, ret));
            }
        }

        // Register trait impl for vtable generation
        if let Some(ref tname) = trait_name {
            self.trait_impls
                .insert((tname.clone(), type_name.clone()), impl_method_names);
        }

        Ok(())
    }

    /// Extract a type name from an AST Type node (used for impl block self_ty).
    fn resolve_type_name(&self, ty: &ast::Type) -> Arc<str> {
        let bare_name = match &ty.kind {
            ast::TypeKind::Path(path) => path
                .last_ident()
                .map(|i| i.name.clone())
                .unwrap_or(Arc::from("Unknown")),
            _ => Arc::from("Unknown"),
        };
        // Inside a module, use the prefixed name for user-defined types
        // to match struct typedefs (e.g., `Vec3` -> `std_Vec3`).
        // Do NOT prefix builtins (Vec, HashMap, String, etc.).
        if !self.module_prefix.is_empty() {
            let name = bare_name.as_ref();
            let is_builtin = matches!(
                name,
                "Vec"
                    | "HashMap"
                    | "HashSet"
                    | "BTreeMap"
                    | "BTreeSet"
                    | "String"
                    | "Option"
                    | "Result"
                    | "Box"
            );
            if !is_builtin {
                let prefixed = self.prefixed_name(&bare_name);
                if self.module.find_type(prefixed.as_ref()).is_some() {
                    return prefixed;
                }
            }
        }
        bare_name
    }

    // =========================================================================
    // LOWERING PASS
    // =========================================================================

    fn lower_item(&mut self, item: &ast::Item) -> CodegenResult<()> {
        match &item.kind {
            ItemKind::Function(f) => self.lower_function_with_vis(f, &item.attrs, &item.vis),
            ItemKind::Struct(s) => {
                // Generate derive'd methods (e.g., clone)
                self.generate_derive_methods(&s.name, &item.attrs)
            }
            ItemKind::Static(s) => {
                // Check for #[uniform] attribute
                if Self::has_attribute(&item.attrs, "uniform") {
                    self.extract_uniform_from_static(s);
                }
                self.lower_static(s)
            }
            ItemKind::Const(c) => {
                // Check for #[uniform] attribute
                if Self::has_attribute(&item.attrs, "uniform") {
                    self.extract_uniform_from_const(c);
                }
                self.lower_const(c)
            }
            ItemKind::Impl(impl_def) => self.lower_impl(impl_def),
            // Effect declarations produce no code -- handled at type-check time
            // and dispatched via effect_id at runtime.
            ItemKind::Effect(_) => Ok(()),
            // Inline module: push module name onto prefix stack and
            // recursively lower all contained items.
            ItemKind::Mod(m) => self.lower_inline_mod(m, false),
            // Use declarations - no-op in lowering (name resolution is
            // handled by the prefix + join scheme).
            ItemKind::Use(_) => Ok(()),
            _ => Ok(()),
        }
    }

    /// Lower items inside an inline `mod` block.
    ///
    /// Similar to `collect_inline_mod`, this pushes the module name onto
    /// the prefix stack and rewrites item names before lowering. `top_level`
    /// is true for a module-level `mod`, whose globals `collect_globals`
    /// has already added.
    fn lower_inline_mod(&mut self, m: &ast::ModDef, top_level: bool) -> CodegenResult<()> {
        if let Some(ref content) = m.content {
            self.module_prefix.push(m.name.name.clone());
            for item in &content.items {
                let rewritten = self.rewrite_item_with_prefix(item);
                if top_level {
                    self.lower_top_level_item(&rewritten)?;
                } else {
                    self.lower_item(&rewritten)?;
                }
            }
            self.module_prefix.pop();
        }
        Ok(())
    }

    /// Add the module-level `const` and `static` globals, in source order,
    /// ahead of the body pass. Items inside an inline `mod` get the same
    /// prefixed names `lower_inline_mod` gives them.
    fn collect_globals(&mut self, item: &ast::Item) -> CodegenResult<()> {
        match &item.kind {
            ItemKind::Static(s) => self.lower_static(s),
            ItemKind::Const(c) => self.lower_const(c),
            ItemKind::Mod(m) => {
                if let Some(ref content) = m.content {
                    self.module_prefix.push(m.name.name.clone());
                    for it in &content.items {
                        let rewritten = self.rewrite_item_with_prefix(it);
                        self.collect_globals(&rewritten)?;
                    }
                    self.module_prefix.pop();
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Lower a module-level item in the body pass. Its `const` and `static`
    /// globals were added by `collect_globals`, so only the `#[uniform]`
    /// extraction is left for them here; a `const` inside a function body
    /// still goes through `lower_item`.
    fn lower_top_level_item(&mut self, item: &ast::Item) -> CodegenResult<()> {
        match &item.kind {
            ItemKind::Static(s) => {
                if Self::has_attribute(&item.attrs, "uniform") {
                    self.extract_uniform_from_static(s);
                }
                Ok(())
            }
            ItemKind::Const(c) => {
                if Self::has_attribute(&item.attrs, "uniform") {
                    self.extract_uniform_from_const(c);
                }
                Ok(())
            }
            ItemKind::Mod(m) => self.lower_inline_mod(m, true),
            // A refused function is kept and the pass goes on to the next,
            // so one run reports every function the backend cannot compile.
            ItemKind::Function(_) => {
                self.lower_keeping_rejection(|this| this.lower_item(item));
                Ok(())
            }
            _ => self.lower_item(item),
        }
    }

    /// Check if any attribute has the given name.
    fn has_attribute(attrs: &[ast::Attribute], name: &str) -> bool {
        attrs.iter().any(|attr| {
            attr.path
                .segments
                .first()
                .map_or(false, |seg| seg.ident.name.as_ref() == name)
        })
    }

    /// Extract a uniform declaration from a const item with #[uniform].
    fn extract_uniform_from_const(&mut self, c: &ast::ConstDef) {
        let ty = self.lower_type_from_ast(&c.ty);
        let default = c.value.as_ref().and_then(|e| self.try_const_eval(e));
        self.module.module_mut().uniforms.push(MirUniform {
            name: c.name.name.clone(),
            ty,
            default,
        });
    }

    /// Extract a uniform declaration from a static item with #[uniform].
    fn extract_uniform_from_static(&mut self, s: &ast::StaticDef) {
        let ty = self.lower_type_from_ast(&s.ty);
        let default = s.value.as_ref().and_then(|e| self.try_const_eval(e));
        self.module.module_mut().uniforms.push(MirUniform {
            name: s.name.name.clone(),
            ty,
            default,
        });
    }

    /// Extract shader stage from function attributes (#[vertex], #[fragment], #[compute]).
    fn extract_shader_stage(attrs: &[ast::Attribute]) -> Option<ShaderStage> {
        for attr in attrs {
            if let Some(seg) = attr.path.segments.first() {
                match seg.ident.name.as_ref() {
                    "vertex" => return Some(ShaderStage::Vertex),
                    "fragment" => return Some(ShaderStage::Fragment),
                    "compute" => return Some(ShaderStage::Compute),
                    _ => {}
                }
            }
        }
        None
    }

    /// The group size `#[compute(workgroup_size = [x, y, z])]` declares on `f`,
    /// or a refusal located at the attribute.
    fn lower_workgroup_size(
        &self,
        f: &ast::FnDef,
        attrs: &[ast::Attribute],
    ) -> Result<Option<[u32; 3]>, crate::codegen::CodegenError> {
        use crate::codegen::compute_attr;
        compute_attr::workgroup_size_of(attrs, self.source.as_deref()).map_err(|message| {
            let span = attrs
                .iter()
                .find(|a| compute_attr::has_stage_attr(std::slice::from_ref(*a)))
                .map(|a| a.span)
                .unwrap_or(f.name.span);
            crate::codegen::CodegenError::Rejected {
                message,
                location: (span.end.0 > span.start.0).then_some((span.start.0, span.end.0)),
                help: Some(
                    "write `#[compute(workgroup_size = [x, y, z])]` with each dimension at least 1, \
                     x and y at most 1024, z at most 64, and x * y * z at most 1024"
                        .to_string(),
                ),
            }
        })
    }

    /// Extract uniform binding info from attributes: #[uniform(binding = N, set = M)]
    fn extract_uniform_binding(&self, attrs: &[ast::Attribute]) -> Option<(u32, u32)> {
        for attr in attrs {
            if let Some(seg) = attr.path.segments.first() {
                if seg.ident.name.as_ref() == "uniform" {
                    let mut binding = 0u32;
                    let mut set = 0u32;
                    if let ast::AttrArgs::Delimited(tokens) = &attr.args {
                        // Parse binding = N, set = M from token stream
                        let mut i = 0;
                        while i < tokens.len() {
                            if let ast::TokenTree::Token(tok) = &tokens[i] {
                                if let crate::lexer::TokenKind::Ident = &tok.kind {
                                    // Extract identifier name from source via span
                                    let name_str = if let Some(ref src) = self.source {
                                        let start = tok.span.start.to_usize();
                                        let end = tok.span.end.to_usize();
                                        if end <= src.len() {
                                            Some(src[start..end].to_string())
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    };
                                    // Look for "= N" after the identifier
                                    if let Some(name_str) = name_str {
                                        if i + 2 < tokens.len() {
                                            if let ast::TokenTree::Token(ref num_tok) =
                                                tokens[i + 2]
                                            {
                                                if let crate::lexer::TokenKind::Literal { .. } =
                                                    &num_tok.kind
                                                {
                                                    // Extract numeric value from source via span
                                                    if let Some(ref src) = self.source {
                                                        let start = num_tok.span.start.to_usize();
                                                        let end = num_tok.span.end.to_usize();
                                                        if end <= src.len() {
                                                            if let Ok(n) =
                                                                src[start..end].parse::<u32>()
                                                            {
                                                                match name_str.as_str() {
                                                                    "binding" => binding = n,
                                                                    "set" => set = n,
                                                                    _ => {}
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            i += 1;
                        }
                    }
                    return Some((set, binding));
                }
            }
        }
        None
    }

    /// Lower a function with explicit visibility from the Item node.
    fn lower_function_with_vis(
        &mut self,
        f: &ast::FnDef,
        attrs: &[ast::Attribute],
        vis: &ast::Visibility,
    ) -> CodegenResult<()> {
        self.current_item_vis = Some(vis.is_public());
        let result = self.lower_function(f, attrs);
        self.current_item_vis = None;
        result
    }

    /// Lower one function with `self.source` set to the text of the file the
    /// function came from. Macro arguments (`println!`, `format!`, `vec!`) are
    /// re-read from source text by span; a function merged in from a `mod`
    /// file has spans into that file, and before M4 they were read against the
    /// main file, so `format!("hello {}", n)` in a module printed unrelated
    /// text from the main program.
    fn lower_function(&mut self, f: &ast::FnDef, attrs: &[ast::Attribute]) -> CodegenResult<()> {
        slice_escape::check_fn(f)?;
        let own = crate::lexer::source_text_for_id(f.name.span.source_id)
            .filter(|_| f.name.span.source_id != crate::lexer::SourceId::ANONYMOUS);
        let Some(text) = own else {
            return self.lower_function_body(f, attrs);
        };
        let saved = self.source.replace(text);
        let result = self.lower_function_body(f, attrs);
        self.source = saved;
        result
    }

    fn lower_function_body(
        &mut self,
        f: &ast::FnDef,
        attrs: &[ast::Attribute],
    ) -> CodegenResult<()> {
        // Skip generic functions - they are monomorphized on demand at call sites.
        if self.fn_has_type_generics(f) {
            return Ok(());
        }
        // A function that returns `impl Trait` is lowered once, at its first
        // call or here, whichever comes first.
        if self.impl_return_fns.contains_key(&f.name.name)
            && !self.impl_return_done.insert(f.name.name.clone())
        {
            return Ok(());
        }

        // Build function signature
        let mut params: Vec<_> = f
            .sig
            .params
            .iter()
            .map(|p| self.lower_type_from_ast(&p.ty))
            .collect();
        // A specialisation made for a capturing closure takes the captured
        // values after its declared parameters.
        let closure_params = std::mem::take(&mut self.pending_closure_params);
        let declared_params = params.len();
        for (_, _, captured) in &closure_params {
            params.extend(captured.iter().map(|(_, ty)| ty.clone()));
        }

        let is_main = f.name.name.as_ref() == "main";
        let has_shader_stage = Self::extract_shader_stage(attrs).is_some();
        // Overloaded definitions are emitted under a mangled per-signature name;
        // single-def names keep their plain name (backward compat / FFI).
        let emitted_name = self.emitted_fn_name(f);

        let ret = if is_main && f.sig.return_ty.is_none() && !has_shader_stage {
            // C requires main to return int (but not shader main)
            MirType::i32()
        } else {
            f.sig
                .return_ty
                .as_ref()
                .map(|t| self.lower_type_from_ast(t))
                .unwrap_or(MirType::Void)
        };

        // Register tuple type defs for any tuple types in the signature.
        if let MirType::Tuple(ref elems) = ret {
            self.ensure_tuple_type_def(elems);
        }

        let sig = MirFnSig::new(params, ret);
        let fn_ret_ty = sig.ret.clone();

        if let Some(body) = &f.body {
            // Save the current function context so that nested function
            // definitions (e.g. `fn helper()` inside another function body)
            // do not clobber the enclosing function's builder and var_map.
            let saved_fn = self.current_fn.take();
            let saved_vars = std::mem::take(&mut self.var_map);
            let saved_chars = std::mem::take(&mut self.char_locals);
            let saved_refs = std::mem::take(&mut self.ref_locals);
            let saved_str_refs = std::mem::take(&mut self.str_ref_locals);
            let saved_char_vecs = std::mem::take(&mut self.char_vec_locals);
            let saved_pending_vecs = std::mem::take(&mut self.pending_untyped_vecs);
            // Local ids restart in every function, so which locals hold a
            // closure or Option/Result payload type is per function too.
            let saved_closure_locals = std::mem::take(&mut self.local_closure_name);
            let saved_env_locals = std::mem::take(&mut self.local_env_closure);
            let saved_option_inner = std::mem::take(&mut self.option_inner_types);
            let saved_result_ok = std::mem::take(&mut self.result_ok_types);
            let saved_result_err = std::mem::take(&mut self.result_err_types);

            // Create function builder
            let mut builder = MirBuilder::with_linear_type_names(
                emitted_name.clone(),
                sig,
                Arc::new(self.linear_type_names.clone()),
            );

            // Map parameters to locals and set their names + annotations
            for (i, param) in f.sig.params.iter().enumerate() {
                if let ast::PatternKind::Ident { name, .. } = &param.pattern.kind {
                    let local_id = builder.param_local(i);
                    builder.set_param_name(i, name.name.clone());
                    // Thread reference mutability (`&mut T` vs `&T`) into the
                    // param local so backends (notably SPIR-V compute) can tell a
                    // writable output buffer from a read-only input. A `&mut`
                    // reference or a `*mut` raw pointer is mutable; everything
                    // else stays read-only (the MirLocal default).
                    let is_mut = matches!(
                        &param.ty.kind,
                        ast::TypeKind::Ref {
                            mutability: ast::Mutability::Mutable,
                            ..
                        } | ast::TypeKind::Ptr {
                            mutability: ast::Mutability::Mutable,
                            ..
                        }
                    );
                    if is_mut {
                        builder.set_param_mut(i, true);
                    }
                    // Extract type annotations (e.g., `with ColorSpace<Linear>`)
                    let annotations = Self::extract_type_annotations(&param.ty);
                    if !annotations.is_empty() {
                        builder.set_param_annotations(i, annotations);
                    }
                    self.var_map.insert(name.name.clone(), local_id);
                    self.record_result_param(local_id, &param.ty);
                    if matches!(param.ty.kind, ast::TypeKind::Ref { .. }) {
                        self.ref_locals.insert(local_id);
                    }
                    if Self::ast_type_is_str_ref(&param.ty) {
                        self.str_ref_locals.insert(local_id);
                    }
                    if Self::ast_type_is_char(&param.ty) {
                        self.char_locals.insert(local_id);
                    } else if Self::ast_type_is_char_vec(&param.ty) {
                        self.char_vec_locals.insert(local_id);
                    }
                }
            }

            let mut next_param = declared_params;
            for (index, closure_name, captured) in &closure_params {
                self.local_closure_name
                    .insert(builder.param_local(*index), closure_name.clone());
                let mut here = Vec::with_capacity(captured.len());
                for (name, _) in captured {
                    let local_id = builder.param_local(next_param);
                    builder.set_param_name(
                        next_param,
                        Arc::from(format!("{}_{}", closure_name, name)),
                    );
                    here.push((name.clone(), local_id));
                    next_param += 1;
                }
                self.closure_captures.insert(closure_name.clone(), here);
            }

            self.current_fn = Some(builder);

            // Lower function body (tail expression sees the declared return type)
            let result = self.lower_fn_body(body)?;
            // A closure in the tail of a function that returns `impl Trait`
            // leaves as its function pointer, or as its captured values.
            let (result, closure_ret) = if self.impl_return_fns.contains_key(&f.name.name) {
                self.closure_return_value(&emitted_name, result)
            } else {
                (result, None)
            };

            let result = match result {
                Some(v) => Some(self.coerce_return_to_slice(v, &fn_ret_ty)?),
                None => None,
            };
            // Add return if needed
            let mut builder = self.current_fn.take().unwrap();
            // Attribute the (possibly synthesized) implicit return to the
            // whole body's span; individual `return` expressions inside the
            // body already carry their own statement's span via lower_block.
            builder.set_current_span(body.span);
            if is_main && !has_shader_stage {
                // main returns 0 (success) in C - but not for shader entry points
                let zero = MirValue::Const(MirConst::Int(0, MirType::i32()));
                builder.ret(Some(zero));
            } else if f.sig.return_ty.is_some()
                && matches!(result, Some(MirValue::Const(MirConst::Unit)))
                && !matches!(fn_ret_ty, MirType::Void)
            {
                // The body ends in a statement with no value, such as a `loop`
                // that only leaves through `return`. A checked program never
                // gets here; returning the unit value was a C error. Stop the
                // program if it does.
                builder.abort();
            } else if f.sig.return_ty.is_some() {
                if let Some(val) = result {
                    // If the result is a local that might not be declared
                    // (created in a block unreachable from the while loop exit),
                    // ensure the local exists by re-creating it if needed.
                    if let MirValue::Local(id) = &val {
                        if builder.local_type(*id).is_none() {
                            let ret_ty = fn_ret_ty.clone();
                            let ret_local = builder.create_local(ret_ty.clone());
                            let default = match &ret_ty {
                                MirType::Int(_, _) => MirValue::Const(MirConst::Int(0, ret_ty)),
                                MirType::Float(_) => MirValue::Const(MirConst::Float(0.0, ret_ty)),
                                _ => MirValue::Const(MirConst::Int(0, MirType::i32())),
                            };
                            builder.assign(ret_local, MirRValue::Use(default));
                            builder.ret(Some(MirValue::Local(ret_local)));
                        } else {
                            builder.ret(Some(val));
                        }
                    } else {
                        builder.ret(Some(val));
                    }
                }
            } else {
                builder.ret_void();
            }

            let mut func = builder.build();
            if let Some(ty) = closure_ret {
                func.sig.ret = ty.clone();
                self.module.set_return_type(emitted_name.as_ref(), &ty);
            }
            if is_main {
                func.linkage = Linkage::External; // main must not be static
            }
            // An `extern "C" fn` definition is an explicit C-ABI export: give it
            // external linkage so the symbol is callable from C (not `static`),
            // and mark it for declaration in the generated C export header.
            if f.sig.abi.is_some() {
                func.linkage = Linkage::External;
                func.is_c_export = true;
                self.check_c_export_signature(f, &func)?;
                c_abi::record_c_const(f, &mut func);
            }
            func.is_public = is_main || self.current_item_vis.unwrap_or(true);

            // Set shader stage from attributes (#[vertex], #[fragment], #[compute])
            func.shader_stage = Self::extract_shader_stage(attrs);
            if func.shader_stage.is_some() {
                func.is_public = true; // shader entry points must be public
            }
            // `#[compute(workgroup_size = [x, y, z])]`: the entry's own group
            // size. A bad size, or two stage attributes, is refused here.
            func.workgroup_size = self.lower_workgroup_size(f, attrs)?;

            self.module.add_function(func);

            // Restore the enclosing function context (if any).
            self.current_fn = saved_fn;
            self.var_map = saved_vars;
            self.char_locals = saved_chars;
            self.ref_locals = saved_refs;
            self.str_ref_locals = saved_str_refs;
            self.char_vec_locals = saved_char_vecs;
            self.pending_untyped_vecs = saved_pending_vecs;
            self.local_closure_name = saved_closure_locals;
            self.local_env_closure = saved_env_locals;
            self.option_inner_types = saved_option_inner;
            self.result_ok_types = saved_result_ok;
            self.result_err_types = saved_result_err;
        } else {
            // Declaration only
            self.module.declare_function(f.name.name.clone(), sig);
        }

        Ok(())
    }

    /// Lower all methods in an impl block as free functions with mangled names.
    fn lower_impl(&mut self, impl_def: &ast::ImplDef) -> CodegenResult<()> {
        let type_name = self.resolve_type_name(&impl_def.self_ty);

        // Skip generic impls - they are lowered when the type is monomorphized
        let has_impl_generics = impl_def
            .generics
            .params
            .iter()
            .any(|p| matches!(p.kind, ast::GenericParamKind::Type { .. }));
        let is_generic_type = self.generic_enums.contains_key(type_name.as_ref())
            || self.generic_structs.contains_key(type_name.as_ref());

        if has_impl_generics || is_generic_type {
            return Ok(());
        }

        // Set current impl type so Self resolves correctly in type lowering
        self.current_impl_type = Some(type_name.clone());

        // PASS 1: Forward-declare ALL concrete method signatures before lowering bodies.
        // Generic methods with `Fn`/`FnMut`/`FnOnce` bounds (`fn from_function<F: Fn(...)>`)
        // inside a concrete impl block are stored in `generic_functions` for on-demand
        // monomorphization rather than lowered eagerly with unbound callable params.
        let mut method_names: Vec<Option<Arc<str>>> = Vec::new();
        for impl_item in &impl_def.items {
            if let ast::ImplItemKind::Function(f) = &impl_item.kind {
                let has_bounded_type_generic = f.generics.params.iter().any(|p| {
                    matches!(&p.kind, ast::GenericParamKind::Type { bounds, .. }
                        if !bounds.is_empty())
                }) || f
                    .generics
                    .where_clause
                    .as_ref()
                    .is_some_and(|wc| wc.predicates.iter().any(|pred| !pred.bounds.is_empty()));
                let mangled = self.lookup_impl_method_name(&type_name, impl_def, f);
                if has_bounded_type_generic {
                    self.generic_functions
                        .insert(mangled.clone(), (**f).clone());
                    self.generic_impl_owner.insert(mangled, type_name.clone());
                    method_names.push(None);
                } else {
                    self.declare_impl_method(&type_name, &mangled, f)?;
                    method_names.push(Some(mangled));
                }
            }
            // An associated constant `Type::NAME` is the global `Type_NAME`,
            // the name a path to it lowers to. Skip if already registered in collect_impl.
            if let ast::ImplItemKind::Const { name, ty, value } = &impl_item.kind {
                let global_name: Arc<str> = Arc::from(format!("{}_{}", type_name, name.name));
                if self.module.find_global(&global_name).is_none() {
                    let self_ty = Self::self_mir_type(&type_name);
                    let mir_ty =
                        Self::replace_self_mir_type(self.lower_type_from_ast(ty), &self_ty);
                    let init = self.global_initializer(&global_name, value, &mir_ty)?;
                    let mut global = MirGlobal::new(global_name, mir_ty);
                    global.init = init;
                    global.is_mut = false;
                    self.module.add_global(global);
                }
            }
        }

        // PASS 2: Lower method bodies (signatures already declared). At the
        // top level a refused method is kept and the next one is lowered;
        // an impl inside a function body is part of that function's report.
        let top_level = self.current_fn.is_none();
        let mut fn_idx = 0usize;
        for impl_item in &impl_def.items {
            if let ast::ImplItemKind::Function(f) = &impl_item.kind {
                let mangled_opt = method_names[fn_idx].clone();
                fn_idx += 1;
                let Some(mangled) = mangled_opt else {
                    continue;
                };
                if top_level {
                    self.lower_keeping_rejection(|this| {
                        this.lower_impl_method(&type_name, &mangled, f)
                    });
                } else {
                    self.lower_impl_method(&type_name, &mangled, f)?;
                }
            }
        }

        self.current_impl_type = None;
        Ok(())
    }

    fn mir_type_op_suffix(ty: &MirType) -> Option<String> {
        match ty {
            MirType::Struct(n) => Some(n.to_string()),
            MirType::Float(FloatSize::F32) => Some("f32".to_string()),
            MirType::Float(FloatSize::F64) => Some("f64".to_string()),
            MirType::Int(IntSize::I32, true) => Some("i32".to_string()),
            MirType::Int(IntSize::I64, true) => Some("i64".to_string()),
            MirType::Ptr(inner) => Self::mir_type_op_suffix(inner),
            _ => None,
        }
    }

    fn self_mir_type(type_name: &Arc<str>) -> MirType {
        match type_name.as_ref() {
            "f32" => MirType::Float(FloatSize::F32),
            "f64" => MirType::Float(FloatSize::F64),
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
            "bool" => MirType::Bool,
            "char" => MirType::u32(),
            "str" | "String" => MirType::Struct(Arc::from("BuildString")),
            _ => MirType::Struct(type_name.clone()),
        }
    }

    /// Register a unique C symbol for an impl method during `collect_impl`,
    /// disambiguating multiple operator trait overloads (`impl Mul<Vec4> for Mat4`,
    /// `impl Mul<Vec3> for f32`) with a `__<Rhs>` suffix while preserving
    /// `{Type}_{method}` for the first impl on a user struct.
    fn register_impl_method_name(
        &mut self,
        type_name: &Arc<str>,
        impl_def: &ast::ImplDef,
        f: &ast::FnDef,
    ) -> Arc<str> {
        let base_name: Arc<str> = Arc::from(format!("{}_{}", type_name, f.name.name));
        let fmt_trait = impl_def
            .trait_ref
            .as_ref()
            .and_then(|tr| tr.path.last_ident())
            .and_then(|id| match id.name.as_ref() {
                "Display" if f.name.name.as_ref() == "fmt" => Some("display"),
                "Debug" if f.name.name.as_ref() == "fmt" => Some("debug"),
                _ => None,
            });
        if let Some(tag) = fmt_trait {
            let key = (type_name.clone(), Arc::from(format!("{}_fmt", tag)));
            let chosen: Arc<str> = Arc::from(format!("{}_{}_fmt", type_name, tag));
            self.impl_methods.insert(key, chosen.clone());
            if tag == "display" {
                self.impl_methods
                    .entry((type_name.clone(), f.name.name.clone()))
                    .or_insert_with(|| chosen.clone());
            }
            return chosen;
        }
        let is_op_trait = impl_def
            .trait_ref
            .as_ref()
            .and_then(|tr| tr.path.last_ident())
            .is_some_and(|id| matches!(id.name.as_ref(), "Add" | "Sub" | "Mul" | "Div" | "Rem"));
        let is_prim = matches!(type_name.as_ref(), "f32" | "f64" | "i32" | "i64" | "bool");
        if is_op_trait && f.sig.params.len() == 2 {
            let rhs_mir = self.lower_type_from_ast(&f.sig.params[1].ty);
            if let Some(rhs_suf) = Self::mir_type_op_suffix(&rhs_mir) {
                let rhs_key = (
                    type_name.clone(),
                    Arc::from(format!("{}__{}", f.name.name, rhs_suf)),
                );
                if let Some(existing) = self.impl_methods.get(&rhs_key).cloned() {
                    return existing;
                }
                let base_key = (type_name.clone(), f.name.name.clone());
                let disambig = is_prim || self.impl_methods.contains_key(&base_key);
                let chosen: Arc<str> = if disambig {
                    Arc::from(format!("{}_{}__{}", type_name, f.name.name, rhs_suf))
                } else {
                    base_name.clone()
                };
                self.impl_methods.insert(rhs_key, chosen.clone());
                if !disambig {
                    self.impl_methods.insert(base_key, chosen.clone());
                }
                return chosen;
            }
        }
        self.impl_methods
            .insert((type_name.clone(), f.name.name.clone()), base_name.clone());
        base_name
    }

    /// Look up the exact C symbol already registered by `collect_impl` for this method.
    fn lookup_impl_method_name(
        &mut self,
        type_name: &Arc<str>,
        impl_def: &ast::ImplDef,
        f: &ast::FnDef,
    ) -> Arc<str> {
        let fmt_trait = impl_def
            .trait_ref
            .as_ref()
            .and_then(|tr| tr.path.last_ident())
            .and_then(|id| match id.name.as_ref() {
                "Display" if f.name.name.as_ref() == "fmt" => Some("display"),
                "Debug" if f.name.name.as_ref() == "fmt" => Some("debug"),
                _ => None,
            });
        if let Some(tag) = fmt_trait {
            let key = (type_name.clone(), Arc::from(format!("{}_fmt", tag)));
            if let Some(chosen) = self.impl_methods.get(&key).cloned() {
                return chosen;
            }
        }
        let is_op_trait = impl_def
            .trait_ref
            .as_ref()
            .and_then(|tr| tr.path.last_ident())
            .is_some_and(|id| matches!(id.name.as_ref(), "Add" | "Sub" | "Mul" | "Div" | "Rem"));
        if is_op_trait && f.sig.params.len() == 2 {
            let rhs_mir = self.lower_type_from_ast(&f.sig.params[1].ty);
            if let Some(rhs_suf) = Self::mir_type_op_suffix(&rhs_mir) {
                let rhs_key = (
                    type_name.clone(),
                    Arc::from(format!("{}__{}", f.name.name, rhs_suf)),
                );
                if let Some(chosen) = self.impl_methods.get(&rhs_key).cloned() {
                    return chosen;
                }
            }
        }
        if let Some(chosen) = self
            .impl_methods
            .get(&(type_name.clone(), f.name.name.clone()))
            .cloned()
        {
            return chosen;
        }
        self.register_impl_method_name(type_name, impl_def, f)
    }

    /// Forward-declare an impl method's signature without lowering the body.
    /// This enables forward references within the same impl block.
    fn declare_impl_method(
        &mut self,
        type_name: &Arc<str>,
        mangled_name: &Arc<str>,
        f: &ast::FnDef,
    ) -> CodegenResult<()> {
        let self_ty = Self::self_mir_type(type_name);

        // Build parameter types
        let mut params = Vec::new();
        for param in &f.sig.params {
            let is_self = matches!(
                &param.pattern.kind,
                ast::PatternKind::Ident { name, .. } if name.name.as_ref() == "self"
            );
            if is_self {
                if matches!(param.ty.kind, ast::TypeKind::Ref { .. }) {
                    params.push(MirType::Ptr(Box::new(self_ty.clone())));
                } else {
                    params.push(self_ty.clone());
                }
            } else {
                params.push(self.lower_type_from_ast(&param.ty));
            }
        }

        let ret = f
            .sig
            .return_ty
            .as_ref()
            .map(|t| self.lower_type_from_ast(t))
            .unwrap_or(MirType::Void);

        // Resolve any remaining Self in return type (including inside Option<Self>,
        // Vec<Self>, Ptr(Self), Tuple(...)) to the concrete impl type.
        let ret = Self::replace_self_mir_type(ret, &self_ty);

        // Register tuple type defs for any tuple types in the signature
        // (mirrors lower_function; impl methods returning a tuple of named
        // structs otherwise never register the tuple's MirTypeDef).
        if let MirType::Tuple(ref elems) = ret {
            self.ensure_tuple_type_def(elems);
        }

        let sig = MirFnSig::new(params, ret);
        self.module.declare_function(mangled_name.clone(), sig);
        Ok(())
    }

    /// Replace `MirType::Struct("Self")` recursively inside `ty` with `self_ty`.
    fn replace_self_mir_type(ty: MirType, self_ty: &MirType) -> MirType {
        match ty {
            MirType::Struct(ref name) if name.as_ref() == "Self" => self_ty.clone(),
            MirType::Ptr(inner) => {
                MirType::Ptr(Box::new(Self::replace_self_mir_type(*inner, self_ty)))
            }
            MirType::Option(inner) => {
                MirType::Option(Box::new(Self::replace_self_mir_type(*inner, self_ty)))
            }
            MirType::Vec(inner) => {
                MirType::Vec(Box::new(Self::replace_self_mir_type(*inner, self_ty)))
            }
            MirType::Slice(inner) => {
                MirType::Slice(Box::new(Self::replace_self_mir_type(*inner, self_ty)))
            }
            MirType::Array(inner, n) => {
                MirType::Array(Box::new(Self::replace_self_mir_type(*inner, self_ty)), n)
            }
            MirType::Tuple(elems) => MirType::Tuple(
                elems
                    .into_iter()
                    .map(|e| Self::replace_self_mir_type(e, self_ty))
                    .collect(),
            ),
            other => other,
        }
    }

    /// Lower a single impl method as a free function.
    /// The method `fn area(self) -> f64` on type `Rectangle` becomes
    /// `fn Rectangle_area(self: Rectangle) -> f64`.
    pub(super) fn lower_impl_method(
        &mut self,
        type_name: &Arc<str>,
        mangled_name: &Arc<str>,
        f: &ast::FnDef,
    ) -> CodegenResult<()> {
        let mangled_name: Arc<str> = mangled_name.clone();
        let self_ty = Self::self_mir_type(type_name);

        // Build parameter types: `self` becomes the struct type, `&self`/`&mut self`
        // becomes a pointer to the struct type, others are lowered normally.
        let mut params = Vec::new();
        for param in &f.sig.params {
            let is_self = matches!(&param.pattern.kind,
                ast::PatternKind::Ident { name, .. } if name.name.as_ref() == "self"
            );
            if is_self {
                // Check if the type is a reference (&Self or &mut Self)
                if matches!(param.ty.kind, ast::TypeKind::Ref { .. }) {
                    params.push(MirType::Ptr(Box::new(self_ty.clone())));
                } else {
                    params.push(self_ty.clone());
                }
            } else {
                params.push(self.lower_type_from_ast(&param.ty));
            }
        }

        let ret = f
            .sig
            .return_ty
            .as_ref()
            .map(|t| self.lower_type_from_ast(t))
            .unwrap_or(MirType::Void);

        // Resolve Self in return type (including Option<Self>, Vec<Self>, etc.)
        let ret = Self::replace_self_mir_type(ret, &self_ty);

        // Register tuple type defs for any tuple types in the signature
        // (mirrors lower_function; impl methods returning a tuple of named
        // structs otherwise never register the tuple's MirTypeDef).
        if let MirType::Tuple(ref elems) = ret {
            self.ensure_tuple_type_def(elems);
        }

        let sig = MirFnSig::new(params, ret);

        if let Some(body) = &f.body {
            // Save enclosing function context for nested method definitions.
            let saved_fn = self.current_fn.take();
            let saved_vars = std::mem::take(&mut self.var_map);
            let saved_chars = std::mem::take(&mut self.char_locals);
            let saved_refs = std::mem::take(&mut self.ref_locals);
            let saved_str_refs = std::mem::take(&mut self.str_ref_locals);
            let saved_char_vecs = std::mem::take(&mut self.char_vec_locals);
            let saved_pending_vecs = std::mem::take(&mut self.pending_untyped_vecs);
            let saved_option_inner = std::mem::take(&mut self.option_inner_types);
            let saved_result_ok = std::mem::take(&mut self.result_ok_types);
            let saved_result_err = std::mem::take(&mut self.result_err_types);
            let saved_source = crate::lexer::source_text_for_id(f.name.span.source_id)
                .filter(|_| f.name.span.source_id != crate::lexer::SourceId::ANONYMOUS)
                .map(|text| self.source.replace(text));

            let mut builder = MirBuilder::with_linear_type_names(
                mangled_name.clone(),
                sig,
                Arc::new(self.linear_type_names.clone()),
            );

            // Map parameters (including self) to locals
            for (i, param) in f.sig.params.iter().enumerate() {
                if let ast::PatternKind::Ident { name, .. } = &param.pattern.kind {
                    let local_id = builder.param_local(i);
                    builder.set_param_name(i, name.name.clone());
                    self.var_map.insert(name.name.clone(), local_id);
                    self.record_result_param(local_id, &param.ty);
                    if matches!(param.ty.kind, ast::TypeKind::Ref { .. }) {
                        self.ref_locals.insert(local_id);
                    }
                    if Self::ast_type_is_str_ref(&param.ty) {
                        self.str_ref_locals.insert(local_id);
                    }
                    if Self::ast_type_is_char(&param.ty) {
                        self.char_locals.insert(local_id);
                    } else if Self::ast_type_is_char_vec(&param.ty) {
                        self.char_vec_locals.insert(local_id);
                    }
                }
            }

            self.current_fn = Some(builder);

            let body_result = self.lower_fn_body(body);
            if let Some(prev_src) = saved_source {
                self.source = prev_src;
            }
            let result = body_result?;

            let ret_mir = f
                .sig
                .return_ty
                .as_ref()
                .map(|t| self.lower_type_from_ast(t))
                .unwrap_or(MirType::Void);
            let result = match result {
                Some(v) => Some(self.coerce_return_to_slice(v, &ret_mir)?),
                None => None,
            };
            let mut builder = self.current_fn.take().unwrap();
            let returns_value = f
                .sig
                .return_ty
                .as_ref()
                .is_some_and(|t| !matches!(self.lower_type_from_ast(t), MirType::Void));
            if returns_value && matches!(result, Some(MirValue::Const(MirConst::Unit))) {
                // The body ends in a statement with no value (see `lower_function`).
                builder.abort();
            } else if f.sig.return_ty.is_some() {
                if let Some(val) = result {
                    builder.ret(Some(val));
                }
            } else {
                builder.ret_void();
            }

            let mut func = builder.build();
            func.is_public = true;
            self.module.add_function(func);

            // Restore enclosing function context.
            self.current_fn = saved_fn;
            self.var_map = saved_vars;
            self.char_locals = saved_chars;
            self.ref_locals = saved_refs;
            self.str_ref_locals = saved_str_refs;
            self.char_vec_locals = saved_char_vecs;
            self.pending_untyped_vecs = saved_pending_vecs;
            self.option_inner_types = saved_option_inner;
            self.result_ok_types = saved_result_ok;
            self.result_err_types = saved_result_err;
        }

        Ok(())
    }

    /// Lower a monomorphized generic impl method. Unlike lower_impl_method,
    /// this uses the function name directly (already mangled) and the self type
    /// is the already-mangled type name.
    fn lower_generic_impl_method(
        &mut self,
        type_name: &Arc<str>,
        f: &ast::FnDef,
    ) -> CodegenResult<()> {
        // The function name is already the final mangled name (e.g., Option_i32_unwrap_or)
        let fn_name = f.name.name.clone();

        let mut params = Vec::new();
        for param in &f.sig.params {
            let is_self = matches!(&param.pattern.kind,
                ast::PatternKind::Ident { name, .. } if name.name.as_ref() == "self"
            );
            if is_self {
                if matches!(param.ty.kind, ast::TypeKind::Ref { .. }) {
                    params.push(MirType::Ptr(Box::new(MirType::Struct(type_name.clone()))));
                } else {
                    params.push(MirType::Struct(type_name.clone()));
                }
            } else {
                params.push(self.lower_type_from_ast(&param.ty));
            }
        }

        let ret = f
            .sig
            .return_ty
            .as_ref()
            .map(|t| self.lower_type_from_ast(t))
            .unwrap_or(MirType::Void);

        let sig = MirFnSig::new(params, ret);

        if let Some(body) = &f.body {
            // Save enclosing function context for nested definitions.
            let saved_fn = self.current_fn.take();
            let saved_vars = std::mem::take(&mut self.var_map);
            let saved_chars = std::mem::take(&mut self.char_locals);
            let saved_refs = std::mem::take(&mut self.ref_locals);
            let saved_str_refs = std::mem::take(&mut self.str_ref_locals);
            let saved_char_vecs = std::mem::take(&mut self.char_vec_locals);
            let saved_pending_vecs = std::mem::take(&mut self.pending_untyped_vecs);
            let saved_option_inner = std::mem::take(&mut self.option_inner_types);
            let saved_result_ok = std::mem::take(&mut self.result_ok_types);
            let saved_result_err = std::mem::take(&mut self.result_err_types);
            let saved_source = crate::lexer::source_text_for_id(f.name.span.source_id)
                .filter(|_| f.name.span.source_id != crate::lexer::SourceId::ANONYMOUS)
                .map(|text| self.source.replace(text));

            let mut builder = MirBuilder::with_linear_type_names(
                fn_name.clone(),
                sig,
                Arc::new(self.linear_type_names.clone()),
            );

            for (i, param) in f.sig.params.iter().enumerate() {
                if let ast::PatternKind::Ident { name, .. } = &param.pattern.kind {
                    let local_id = builder.param_local(i);
                    builder.set_param_name(i, name.name.clone());
                    self.var_map.insert(name.name.clone(), local_id);
                    self.record_result_param(local_id, &param.ty);
                    if matches!(param.ty.kind, ast::TypeKind::Ref { .. }) {
                        self.ref_locals.insert(local_id);
                    }
                    if Self::ast_type_is_str_ref(&param.ty) {
                        self.str_ref_locals.insert(local_id);
                    }
                    if Self::ast_type_is_char(&param.ty) {
                        self.char_locals.insert(local_id);
                    } else if Self::ast_type_is_char_vec(&param.ty) {
                        self.char_vec_locals.insert(local_id);
                    }
                }
            }

            self.current_fn = Some(builder);
            let body_result = self.lower_fn_body(body);
            if let Some(prev_src) = saved_source {
                self.source = prev_src;
            }
            let result = body_result?;

            let ret_mir = f
                .sig
                .return_ty
                .as_ref()
                .map(|t| self.lower_type_from_ast(t))
                .unwrap_or(MirType::Void);
            let result = match result {
                Some(v) => Some(self.coerce_return_to_slice(v, &ret_mir)?),
                None => None,
            };
            let mut builder = self.current_fn.take().unwrap();
            let returns_value = f
                .sig
                .return_ty
                .as_ref()
                .is_some_and(|t| !matches!(self.lower_type_from_ast(t), MirType::Void));
            if returns_value && matches!(result, Some(MirValue::Const(MirConst::Unit))) {
                // The body ends in a statement with no value (see `lower_function`).
                builder.abort();
            } else if f.sig.return_ty.is_some() {
                if let Some(val) = result {
                    builder.ret(Some(val));
                }
            } else {
                builder.ret_void();
            }

            let mut func = builder.build();
            func.is_public = true;
            self.module.add_function(func);

            // Restore enclosing function context.
            self.current_fn = saved_fn;
            self.var_map = saved_vars;
            self.char_locals = saved_chars;
            self.ref_locals = saved_refs;
            self.str_ref_locals = saved_str_refs;
            self.char_vec_locals = saved_char_vecs;
            self.pending_untyped_vecs = saved_pending_vecs;
            self.option_inner_types = saved_option_inner;
            self.result_ok_types = saved_result_ok;
            self.result_err_types = saved_result_err;
        }

        Ok(())
    }

    /// Generate methods from #[derive(...)] attributes on a struct.
    fn generate_derive_methods(
        &mut self,
        name: &ast::Ident,
        _attrs: &[ast::Attribute],
    ) -> CodegenResult<()> {
        let type_name = name.name.clone();
        let clone_key = (type_name.clone(), Arc::from("clone"));

        // Only generate if the clone method was registered during collection
        if self.impl_methods.contains_key(&clone_key) {
            let fn_name = self.impl_methods.get(&clone_key).unwrap().clone();

            // Skip if already generated
            if self.monomorphized.contains(&fn_name) {
                return Ok(());
            }
            self.monomorphized.insert(fn_name.clone());

            // Generate: fn TypeName_clone(self: TypeName) -> TypeName { return self; }
            let struct_ty = MirType::Struct(type_name.clone());
            let sig = MirFnSig::new(vec![struct_ty.clone()], struct_ty.clone());
            let mut builder = MirBuilder::with_linear_type_names(
                fn_name,
                sig,
                Arc::new(self.linear_type_names.clone()),
            );

            let self_local = builder.param_local(0);
            builder.set_param_name(0, Arc::from("self"));
            builder.ret(Some(values::local(self_local)));

            let mut func = builder.build();
            func.is_public = true;
            self.module.add_function(func);
        }

        let default_key = (type_name.clone(), Arc::from("default"));
        if let Some(fn_name) = self.impl_methods.get(&default_key).cloned() {
            if !self.monomorphized.contains(&fn_name)
                && self.module.find_function(fn_name.as_ref()).is_none()
            {
                self.monomorphized.insert(fn_name.clone());
                let struct_ty = MirType::Struct(type_name.clone());
                let sig = MirFnSig::new(vec![], struct_ty.clone());
                let mut builder = MirBuilder::with_linear_type_names(
                    fn_name,
                    sig,
                    Arc::new(self.linear_type_names.clone()),
                );
                let zero = builder.create_local(struct_ty.clone());
                builder.assign(
                    zero,
                    MirRValue::Use(MirValue::Const(MirConst::Zeroed(struct_ty))),
                );
                builder.ret(Some(values::local(zero)));
                let mut func = builder.build();
                func.is_public = true;
                self.module.add_function(func);
            }
        }

        Ok(())
    }

    fn lower_static(&mut self, s: &ast::StaticDef) -> CodegenResult<()> {
        let ty = self.lower_type_from_ast(&s.ty);
        if Self::ast_type_is_char(&s.ty) {
            self.char_globals.insert(s.name.name.clone());
        }
        // `&str` with a literal: the global holds the string itself.
        let ty = match (
            &ty,
            s.value
                .as_ref()
                .and_then(|e| global_init::string_literal(e)),
        ) {
            (MirType::Ptr(inner), Some(_)) if matches!(inner.as_ref(), MirType::Struct(n) if n.as_ref() == "BuildString") =>
            {
                self.str_ref_globals.insert(s.name.name.clone());
                (**inner).clone()
            }
            _ => ty,
        };
        let init = match s.value.as_ref() {
            Some(e) => self.global_initializer(&s.name.name, e, &ty)?,
            None => None,
        };

        let mut global = MirGlobal::new(s.name.name.clone(), ty);
        global.init = init;
        global.is_mut = s.mutability.is_mut();

        self.module.add_global(global);
        Ok(())
    }

    fn lower_const(&mut self, c: &ast::ConstDef) -> CodegenResult<()> {
        let ty = self.lower_type_from_ast(&c.ty);
        if Self::ast_type_is_char(&c.ty) {
            self.char_globals.insert(c.name.name.clone());
        }
        // `&str` with a literal: the global holds the string itself.
        let ty = match (
            &ty,
            c.value
                .as_ref()
                .and_then(|e| global_init::string_literal(e)),
        ) {
            (MirType::Ptr(inner), Some(_)) if matches!(inner.as_ref(), MirType::Struct(n) if n.as_ref() == "BuildString") =>
            {
                self.str_ref_globals.insert(c.name.name.clone());
                (**inner).clone()
            }
            _ => ty,
        };
        let init = match c.value.as_ref() {
            Some(e) => self.global_initializer(&c.name.name, e, &ty)?,
            None => None,
        };

        let mut global = MirGlobal::new(c.name.name.clone(), ty);
        global.init = init;
        global.is_mut = false;

        self.module.add_global(global);
        Ok(())
    }

    // =========================================================================
    // TYPE INFERENCE HELPERS
    // =========================================================================

    /// Infer the MIR type of a value based on its representation.
    /// When the AST does not carry resolved type annotations into the lowering
    /// phase, we derive a best-effort type from the value itself.
    fn type_of_value(&self, val: &MirValue) -> MirType {
        match val {
            MirValue::Const(c) => match c {
                MirConst::Bool(_) => MirType::Bool,
                MirConst::Int(_, ty) => ty.clone(),
                MirConst::Uint(_, ty) => ty.clone(),
                MirConst::Float(_, ty) => ty.clone(),
                MirConst::Str(_) => MirType::Ptr(Box::new(MirType::i8())),
                MirConst::ByteStr(_) => MirType::Ptr(Box::new(MirType::u8())),
                MirConst::Null(ty) => MirType::Ptr(Box::new(ty.clone())),
                MirConst::Unit => MirType::Void,
                MirConst::Zeroed(ty) => ty.clone(),
                MirConst::Undef(ty) => ty.clone(),
                MirConst::Struct(name, _) => MirType::Struct(name.clone()),
                MirConst::Array(elem, vals) => {
                    MirType::Array(Box::new(elem.clone()), vals.len() as u64)
                }
            },
            MirValue::Local(id) => {
                // Look up the local's declared type in the current function builder
                if let Some(ref builder) = self.current_fn {
                    if let Some(local) = builder.local_type(*id) {
                        return local;
                    }
                }
                MirType::i32()
            }
            MirValue::Global(name) => {
                // Look up the global's type from the module
                if let Some(global) = self.module.find_global(name) {
                    global.ty.clone()
                } else if name.as_ref() == "None" {
                    MirType::Struct(Arc::from("Option"))
                } else if let Some(ty) = limits::c_limit_type(name) {
                    ty
                } else {
                    MirType::i32()
                }
            }
            MirValue::Function(_) => MirType::i32(),
        }
    }

    /// Determine the result type of a binary operation given its operator and
    /// left operand type.  Comparisons always produce Bool; arithmetic and
    /// bitwise ops propagate the operand type.
    fn binary_result_type(&self, op: BinOp, left_val: &MirValue, right_val: &MirValue) -> MirType {
        match op {
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => MirType::Bool,
            // A bare integer literal is lowered with a default signedness (signed
            // `i32`) that need not match a same-width variable operand. Take the
            // result-temp type from a NON-CONSTANT operand when the left side is
            // the constant, so `100 - z` (`z: u32`) produces a `u32` temp: were the
            // literal's `i32` used, storing that temp back into a `u32` destination
            // (`z = 100 - z`) would be a type mismatch the strict SPIR-V backend
            // rejects. This mirrors the SPIR-V backend's operand-type derivation so
            // the temp's declared type and the emitted op's result type agree.
            _ => {
                if matches!(left_val, MirValue::Const(_))
                    && !matches!(right_val, MirValue::Const(_))
                {
                    self.type_of_value(right_val)
                } else {
                    self.type_of_value(left_val)
                }
            }
        }
    }

    /// Look up a struct field type by struct name and field name.
    fn lookup_struct_field_type(&self, struct_name: &str, field_name: &str) -> Option<MirType> {
        if let Some(type_def) = self.module.find_type(struct_name) {
            if let TypeDefKind::Struct { fields, .. } = &type_def.kind {
                for (fname, fty) in fields {
                    if let Some(name) = fname {
                        if name.as_ref() == field_name {
                            return Some(fty.clone());
                        }
                    }
                }
            }
        }
        // A struct-like enum variant (`Has { item: Coin }`) is NOT registered as
        // a `Struct` type; its name is the synthetic variant struct name. Fall
        // back to searching every enum's variants for a variant whose name is
        // `struct_name`, returning its matching field type. This is what lets a
        // record-pattern bind through a `match` on a struct-like enum variant
        // recover the true (possibly `#[linear]`) field type instead of the
        // `i32` default; required for the MIR linear checker to see the field
        // extract as a move of a linear payload out of a shared borrow.
        self.module.find_variant_field_type(struct_name, field_name)
    }

    /// Look up a struct field's ordinal index (0-based declaration order) by
    /// name. Index-based backends (LLVM GEP, Rust positional) use this in a
    /// place projection; the C backend renders by name.
    fn lookup_struct_field_index(&self, struct_name: &str, field_name: &str) -> Option<u32> {
        if let Some(type_def) = self.module.find_type(struct_name) {
            if let TypeDefKind::Struct { fields, .. } = &type_def.kind {
                for (i, (fname, _)) in fields.iter().enumerate() {
                    if let Some(name) = fname {
                        if name.as_ref() == field_name {
                            return Some(i as u32);
                        }
                    }
                }
            }
        }
        None
    }

    /// Look up an enum variant by enum name and variant name.
    /// Returns (discriminant, variant_fields) if found.
    fn lookup_enum_variant(
        &self,
        enum_name: &str,
        variant_name: &str,
    ) -> Option<(i128, Vec<(Option<Arc<str>>, MirType)>)> {
        if let Some(type_def) = self.module.find_type(enum_name) {
            if let TypeDefKind::Enum { variants, .. } = &type_def.kind {
                for v in variants {
                    if v.name.as_ref() == variant_name {
                        return Some((v.discriminant, v.fields.clone()));
                    }
                }
            }
        }
        None
    }

    /// Check if a name refers to a known enum type.
    fn is_enum_type(&self, name: &str) -> bool {
        if let Some(type_def) = self.module.find_type(name) {
            matches!(type_def.kind, TypeDefKind::Enum { .. })
        } else {
            false
        }
    }

    /// Find the most recently monomorphized specialization of a generic enum.
    /// E.g., if "Option" has been monomorphized as "Option_T_i32", return that.
    fn find_monomorphized_enum(&self, base_name: &str) -> Option<Arc<str>> {
        let prefix = format!("{}_", base_name);
        // Search only registered enum types, not all monomorphized names
        // (which also includes functions like Option_i32_unwrap_or)
        self.monomorphized
            .iter()
            .find(|name| name.starts_with(&prefix) && self.is_enum_type(name))
            .cloned()
    }
}

/// Determine item visibility.  The AST currently does not carry a
/// visibility modifier on the Ident node, so all items are assumed
/// public.  When the parser / AST is extended with `pub` tracking,
/// this function should inspect the actual modifier.
fn item_visibility(_name: &ast::Ident) -> Option<bool> {
    Some(true)
}
